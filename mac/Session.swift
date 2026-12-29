import AppKit
import SwiftUI
import WebRTC

@MainActor final class Session: ObservableObject {
  enum Phase { case home, preparing, invitation, answer, verify, sharing, watching }
  @Published var phase = Phase.home
  @Published var status = "就绪 · 仅直连"
  @Published private(set) var cloudCode: String?
  private(set) var cloud: CloudCall?
  @Published var gathering: Double?
  @Published var stats = ""
  @Published var exported = ""
  @Published var text = ""
  @Published var pin = ""
  @Published var mode = Mode.wide
  @Published private(set) var control = false
  @Published private(set) var hasAccess = false
  @Published private(set) var singleScreen = true
  @Published private(set) var canSwitch = false
  var canControl: Bool { host && hasAccess && singleScreen }
  let directory: DeviceDirectory
  @Published private(set) var linkedName: String?
  @Published private(set) var bindingNote = ""
  @Published private(set) var bindSent = false
  @Published private(set) var bindFrom: String?
  private var mine: BindingOffer?
  private var theirs: BindingOffer?
  private var saved = false
  private var call: (device: TrustedDevice, id: UUID)?
  private var waiting = false
  private var awaitingAnswer = false
  private let desktop: LocalDesktop
  var host: Bool { peer?.host == true }
  private(set) var peer: Peer?
  private var pairing: Pairing?
  private var nearby: Nearby?
  @Published private(set) var nearbyCode: String?
  var validCode: Bool { text.utf8.count == 6 && text.utf8.allSatisfy { (48...57).contains($0) } }
  private var job: Task<Void, Never>?
  private var monitor: Task<Void, Never>?
  private var deadline = Date.distantFuture
  private var grant: UInt64 = 0
  private var lastBeat = Date()
  private var lastSeq = 0
  private var limit = 0
  private var remoteMode: String?
  private var display = CGDirectDisplayID()
  private var activity: NSObjectProtocol?
  private var observers: [NSObjectProtocol] = []
  init(desktop: LocalDesktop? = nil, store: DeviceStore = DeviceStore()) {
    directory = DeviceDirectory(store)
    self.desktop = desktop ?? LocalDesktop()
    directory.onSignal = { [weak self] device, signal in self?.handle(device, signal) }
    let disconnect: @Sendable (Notification) -> Void = { [weak self] _ in
      Task { @MainActor in
        guard let self, self.phase != .home else { return }
        self.end("系统状态变化，连接已结束")
      }
    }
    for name in [
      NSWorkspace.willSleepNotification, NSWorkspace.sessionDidResignActiveNotification,
      NSWorkspace.screensDidSleepNotification,
    ] {
      observers.append(
        NSWorkspace.shared.notificationCenter.addObserver(
          forName: name, object: nil, queue: .main, using: disconnect))
    }
    observers.append(
      DistributedNotificationCenter.default().addObserver(
        forName: Notification.Name("com.apple.screenIsLocked"), object: nil, queue: .main,
        using: disconnect))
  }
  func end(_ reason: String = "已断开") {
    if let call, phase != .sharing && phase != .watching {
      try? directory.send(DeviceSignal(.cancel, call.id), to: call.device)
    }
    call = nil
    linkedName = nil
    waiting = false
    awaitingAnswer = false
    mine = nil
    theirs = nil
    saved = false
    bindSent = false
    bindFrom = nil
    bindingNote = ""
    if grant != 0 {
      desktop.revoke(grant)
      grant = 0
    }
    job?.cancel()
    monitor?.cancel()
    job = nil
    monitor = nil
    if let activity { ProcessInfo.processInfo.endActivity(activity) }
    activity = nil
    peer?.close()
    peer = nil
    nearby?.stop()
    nearby = nil
    nearbyCode = nil
    pairing = nil
    cloud?.close()
    cloud = nil
    cloudCode = nil
    phase = .home
    gathering = nil
    status = reason
    stats = ""
    text = ""
    exported = ""
    pin = ""
    control = false
    canSwitch = false
    remoteMode = nil
    lastSeq = 0
    limit = 0
  }
  private func run(_ block: @escaping (Peer, Pairing) async throws -> Void) {
    guard let peer, let pairing else { return }
    job = Task {
      do { try await block(peer, pairing) } catch {
        if self.peer === peer { self.end(error.localizedDescription) }
      }
    }
  }
  func bind() {
    guard phase == .sharing || phase == .watching, call == nil, !bindSent, let peer else { return }
    let local = BindingOffer(id: directory.book.local, name: Host.current().localizedName ?? "Mac")
    mine = local
    bindSent = true
    bindingNote = "等待另一台 Mac 同意绑定"
    peer.send(local.message)
    finishBinding()
  }
  private func finishBinding() {
    guard !saved, let mine, let theirs, let peer else { return }
    do {
      let device = try mine.device(theirs)
      try directory.save(device)
      saved = true
      bindingNote = "本机已保存，等待对方确认"
      peer.send(Data("bound1".utf8))
    } catch { bindingNote = error.localizedDescription }
  }
  func connect(_ device: TrustedDevice) {
    guard phase == .home else { return }
    let id = UUID()
    do {
      try directory.send(DeviceSignal(.request, id), to: device)
      call = (device, id)
      linkedName = device.name
      waiting = true
      phase = .preparing
      status = "正在联系「" + device.name + "」"
      job = Task { [weak self] in
        do { try await Task.sleep(nanoseconds: 20_000_000_000) } catch { return }
        if self?.call?.id == id && self?.waiting == true { self?.end("设备没有响应，请检查两端网络和绑定状态") }
      }
    } catch { end(error.localizedDescription) }
  }
  private func handle(_ device: TrustedDevice, _ signal: DeviceSignal) {
    if signal.kind == .request {
      guard phase == .home else {
        try? directory.send(DeviceSignal(.busy, signal.call), to: device)
        return
      }
      call = (device, signal.call)
      linkedName = device.name
      start(host: true)
      return
    }
    guard let call, call.device.id == device.id, call.id == signal.call else { return }
    switch signal.kind {
    case .offer where waiting:
      job?.cancel()
      waiting = false
      text = signal.body
      phase = .home
      start(host: false)
    case .answer where awaitingAnswer && host:
      awaitingAnswer = false
      run { [self] p, pair in try await setAnswer(signal.body, p, pair) }
    case .busy where waiting:
      self.call = nil
      end("对方正在使用 SwiftLink，请稍后重试")
    case .cancel where phase != .sharing && phase != .watching:
      self.call = nil
      end("对方取消了连接")
    default: break
    }
  }
  func startNearby(host: Bool) {
    guard phase == .home else { return }
    if host {
      nearbyCode = String(Int.random(in: 100000...999999))
      start(host: true)
    } else {
      guard validCode else { return }
      nearbyCode = text
      phase = .preparing
      status = "正在查找共享端，请确认两台 Mac 在同一局域网"
      do { exchangeNearby(try Nearby(code: text)) } catch {
        end(error.localizedDescription)
        return
      }
      job = Task { [weak self] in
        do { try await Task.sleep(for: .seconds(20)) } catch { return }
        self?.end("未找到共享端，请检查连接码和局域网")
      }
    }
  }

  private func exchangeNearby(_ link: Nearby) {
    nearby = link
    link.onFailure = { [weak self] in
      self?.end("局域网配对失败，请重新生成连接码")
    }
    link.onMessage = { [weak self] message in
      guard let self else { return }
      if self.host {
        guard self.phase == .invitation else { return }
        self.run { [self] p, pair in try await self.setAnswer(message, p, pair) }
      } else {
        self.job?.cancel()
        self.text = message
        self.phase = .home
        self.start(host: false)
      }
    }
  }

  func startCloud(host: Bool, profile: CloudProfile) {
    guard phase == .home, host || validCode else { return }
    let service = CloudCall(profile)
    cloud = service
    if host {
      text = ""
      start(host: true)
      return
    }
    phase = .preparing
    status = "正在连接配对服务"
    let code = text
    job = Task { [weak self] in
      do {
        let invite = try await service.join(code: code)
        guard let self, self.cloud === service, !Task.isCancelled else { return }
        self.text = invite
        self.phase = .home
        self.start(host: false)
      } catch { if self?.cloud === service { self?.end(error.localizedDescription) } }
    }

  }

  func start(host: Bool) {
    guard phase == .home else { return }
    do {
      let pair: Pairing
      if cloud != nil || call != nil || nearbyCode != nil {
        pair = try Pairing(invite: host ? nil : text, server: nil)
      } else {
        pair = try Pairing(invite: host ? nil : text)
      }
      let p: Peer
      if cloud != nil {
        p = try Peer(
          host: host, mode: mode,
          stun: CommandLine.arguments.contains("--smoke") ? "" : "stun:stun.cloudflare.com:3478")
      } else if call != nil || nearbyCode != nil {
        p = try Peer(host: host, mode: mode, stun: "")
      } else {
        p = try Peer(host: host, mode: mode)
      }
      peer = p
      pairing = pair
      p.onMessage = { [weak self] data, move in self?.receive(data, move: move) }
      phase = .preparing
      status = "正在收集 UDP 地址"
      text = ""
      deadline = Date().addingTimeInterval(call == nil ? 180 : 25)
      activity = ProcessInfo.processInfo.beginActivity(
        options: [.userInitiated, .latencyCritical], reason: "SwiftLink 直连")
      monitor = Task { [weak self] in
        do {
          while !Task.isCancelled {
            try await Task.sleep(nanoseconds: 500_000_000)
            try await self?.tick(p)
          }
        } catch { if self?.peer === p { self?.end(error.localizedDescription) } }
      }
      run { [self] p, pair in
        if !host {
          let body: String
          if let offer = pair.offerBody {
            body = offer
          } else {
            body = try await pair.exchange("offer")
          }
          try Task.checkCancellation()
          try await p.remote(pair.open(body, type: "offer"))
        }
        let type = host ? "offer" : "answer"
        let sdp = try await p.local { value in
          if peer === p && phase == .preparing { gathering = value }
        }
        try Task.checkCancellation()
        gathering = nil
        let encrypted = try pair.seal(sdp, type: type)
        if let cloud {
          if host {
            let code = try await cloud.publish(pair.invitation(encrypted))
            guard self.peer === p, phase == .preparing else { return }
            cloudCode = code
            phase = .invitation
            status = "等待连接 · 仅直连"
            let response = try await cloud.answer()
            try Task.checkCancellation()
            try await setAnswer(response, p, pair)
          } else {
            _ = try await cloud.request("answer", ["body": encrypted])
            guard peer === p, phase == .preparing else { return }
            deadline = Date().addingTimeInterval(35)
            status = "正在建立加密连接"
          }
          return
        }
        if let nearbyCode {
          guard phase == .preparing else { return }
          if host {
            phase = .invitation
            status = "等待对方输入连接码 · 3 分钟内有效"
            exchangeNearby(
              try Nearby(
                code: nearbyCode, offer: pair.invitation(encrypted)))
          } else {
            guard let nearby else { throw LinkError("局域网配对已取消") }
            try nearby.send(encrypted)
            deadline = Date().addingTimeInterval(20)
            status = "正在测试 UDP 连接"
          }
          return
        }
        if let call {
          if phase != .preparing { return }
          let response = DeviceSignal(
            host ? .offer : .answer, call.id, body: host ? pair.invitation(encrypted) : encrypted)
          awaitingAnswer = host
          try directory.send(response, to: call.device)
          status = "正在与「" + call.device.name + "」建立直连"
          return
        }
        if pair.automatic && phase == .preparing { status = "正在提交加密配对信息" }
        if pair.automatic { _ = try await pair.exchange(type, body: encrypted) }
        try Task.checkCancellation()
        if phase != .preparing { return }
        if host {
          exported = pair.invitation(encrypted)
          status = "邀请已生成 · 3 分钟内有效"
          phase = .invitation
          if pair.automatic {
            let response = try await pair.exchange("answer")
            try Task.checkCancellation()
            try await setAnswer(response, p, pair)
          }
        } else {
          exported = pair.automatic ? "" : encrypted
          phase = .answer
          status = "等待共享端确认"
        }
      }
    } catch { end(error.localizedDescription) }
  }
  var automatic: Bool { cloud != nil || pairing?.automatic == true }
  func submit() {
    guard phase == .invitation, !automatic else { return }
    run { [self] p, pair in try await setAnswer(text, p, pair) }
  }
  private func setAnswer(_ reply: String, _ p: Peer, _ pair: Pairing) async throws {
    let sdp = try pair.open(reply, type: "answer")
    phase = .preparing
    status = "正在测试 UDP 连接"
    text = ""
    exported = ""
    deadline = Date().addingTimeInterval(cloud == nil ? 20 : 35)
    try await p.remote(sdp)
  }
  private func tick(_ p: Peer) async throws {
    if deadline < Date() { throw LinkError("连接或确认超时，请检查网络后重新邀请") }
    let connected = try await p.verify()
    try Task.checkCancellation()
    guard peer === p else { return }
    guard connected else {
      if !pin.isEmpty { throw LinkError("连接已断开") }
      return
    }
    if host { refreshAccess() }
    stats = p.summary
    limit = 0
    if pin.isEmpty, let local = p.pc.localDescription, let remote = p.pc.remoteDescription,
      let pairing
    {
      pin = try pairing.pin([local.sdp, remote.sdp])
      nearby?.stop()
      nearby = nil
      nearbyCode = nil
      phase = .verify
      status = "已连接 · 等待共享端授权"
      text = ""
      exported = ""
      if !host { p.send(Data("switch-v1".utf8)) }
      if host && call != nil && NSApp.activationPolicy() == .regular {
        NSApp.requestUserAttention(.informationalRequest)
      }
      deadline = Date().addingTimeInterval(180)
      if let remoteMode { watch(remoteMode) }
    }
    if phase == .watching { p.send(Data("alive".utf8)) }
    if phase == .sharing {
      if Date().timeIntervalSince(lastBeat) > 4 || display != CGMainDisplayID() {
        throw LinkError("连接或主屏变化，已停止共享")
      }
      if control && !canControl { setControl(false) }
    }
  }
  func refreshAccess() {
    let granted = desktop.hasAccess
    let single = desktop.singleScreen
    if hasAccess != granted { hasAccess = granted }
    if singleScreen != single { singleScreen = single }
  }
  func requestAccess() {
    desktop.requestControlAccess()
    refreshAccess()
  }
  func allow(control requested: Bool) {
    guard host, phase == .verify, let p = peer, let screen = p.screen else { return }
    refreshAccess()
    if requested && !canControl { return }
    guard desktop.requestCapture() else {
      end("请在系统设置中允许 SwiftLink 录制屏幕，然后重新启动应用")
      return
    }
    guard peer === p, phase == .verify else { return }
    phase = .preparing
    status = "正在启动主屏共享"
    display = CGMainDisplayID()
    screen.onStop = { [weak self, weak p] in
      DispatchQueue.main.async { if let p, self?.peer === p { self?.end("屏幕采集已停止") } }
    }
    run { [self] p, _ in
      try await desktop.start(screen, mode: mode)
      try Task.checkCancellation()
      lastBeat = Date()
      deadline = .distantFuture
      phase = .sharing
      publishMode(requested)
    }
  }
  // Only called by the local sharing UI or to revoke access on permission loss.
  func setControl(_ enabled: Bool) {
    guard host, phase == .sharing, enabled != control else { return }
    if enabled && !canSwitch {
      status = "请让控制端升级到 0.2.3 或更高版本，或重新连接并在共享时允许控制"
      return
    }
    publishMode(enabled)
  }
  private func publishMode(_ enabled: Bool) {
    if grant != 0 {
      desktop.revoke(grant)
      grant = 0
    }
    refreshAccess()
    if enabled && canControl { grant = desktop.grant() }
    control = grant != 0
    status = control ? "正在共享 · 对方可控制" : "正在共享 · 仅观看"
    if enabled && !control { status = "仅观看 · 键鼠授权未生效，请检查辅助功能权限" }
    peer?.send(Data((control ? "control" : "view").utf8))
  }
  private func watch(_ value: String) {
    guard !host, phase == .verify || phase == .watching, peer?.video != nil else { return }
    deadline = .distantFuture
    control = value == "control"
    phase = .watching
    status = control ? "点击画面控制 · Esc 释放" : "仅观看"
  }
  private func receive(_ data: Data, move: Bool) {
    guard let p = peer else { return }
    limit += 1
    if limit > 600 {
      end("输入频率过高")
      return
    }
    let command = String(decoding: data, as: UTF8.self)
    if !move, call == nil, phase == .sharing || phase == .watching {
      if command.hasPrefix("bind1:") {
        guard theirs == nil, let request = BindingOffer(message: command) else { return }
        theirs = request
        bindFrom = request.name
        finishBinding()
        return
      }
      if command == "bound1", saved {
        linkedName = theirs?.name
        bindingNote = "已绑定"
        return
      }
    }
    if !p.host {
      if command == "control" || command == "view" {
        remoteMode = command
        watch(command)
      }
      return
    }
    if command == "switch-v1" && !move {
      canSwitch = true
      return
    }
    guard phase == .sharing else { return }
    if command == "alive" && !move {
      lastBeat = Date()
      if grant != 0 && !desktop.send(grant, Data()) { setControl(false) }
      return
    }
    guard grant != 0, let e = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
      let kind = e["kind"] as? String
    else { return }
    if move && kind != "move" { return }
    if kind == "move" || kind == "button" {
      guard let seq = e["seq"] as? Int, let x = e["x"] as? Double, let y = e["y"] as? Double,
        (0...1).contains(x), (0...1).contains(y)
      else { return }
      if seq > lastSeq {
        lastSeq = seq
        if kind == "button",
          let point = try? JSONSerialization.data(withJSONObject: ["kind": "move", "x": x, "y": y])
        {
          inject(point)
        }
      } else if kind == "move" {
        return
      }
    }
    inject(data)
  }
  private func inject(_ data: Data) {
    let accepted = desktop.send(grant, data)
    if !accepted { end("输入事件或授权无效") }
  }
  func input(_ object: [String: Any]) {
    guard phase == .watching, control,
      let bytes = try? JSONSerialization.data(withJSONObject: object)
    else { return }
    peer?.send(bytes, move: object["kind"] as? String == "move")
  }
}
