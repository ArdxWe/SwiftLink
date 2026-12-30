import AppKit
import SwiftUI
import WebRTC

@MainActor final class Session: ObservableObject {
  enum Phase { case home, preparing, invitation, verify, sharing, watching }
  @Published var phase = Phase.home
  @Published var status = "Ready"
  @Published private(set) var cloudCode: String?
  private(set) var cloud: CloudCall?
  @Published var gathering: Double?
  @Published var stats = ""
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
  var validCode: Bool { text.utf8.count == 6 && text.utf8.allSatisfy { (48...57).contains($0) } }
  private var job: Task<Void, Never>?
  private var monitor: Task<Void, Never>?
  private var testingDirect = false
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
        self.end("Session ended due to system state change")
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
  func end(_ reason: String = "Disconnected") {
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
    testingDirect = false
    job?.cancel()
    monitor?.cancel()
    job = nil
    monitor = nil
    if let activity { ProcessInfo.processInfo.endActivity(activity) }
    activity = nil
    peer?.close()
    peer = nil
    pairing = nil
    cloud?.close()
    cloud = nil
    cloudCode = nil
    phase = .home
    gathering = nil
    status = reason
    stats = ""
    text = ""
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
    bindingNote = "Waiting for peer to accept…"
    peer.send(local.message)
    finishBinding()
  }
  private func finishBinding() {
    guard !saved, let mine, let theirs, let peer else { return }
    do {
      let device = try mine.device(theirs)
      try directory.save(device)
      saved = true
      bindingNote = "Saved locally, waiting for peer…"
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
      status = "Connecting to \(device.name)…"
      job = Task { [weak self] in
        do { try await Task.sleep(nanoseconds: 20_000_000_000) } catch { return }
        if self?.call?.id == id && self?.waiting == true { self?.end("Device did not respond") }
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
      end("Remote device is busy")
    case .cancel where phase != .sharing && phase != .watching:
      self.call = nil
      end("Connection cancelled by peer")
    default: break
    }
  }
  func startCloud(host: Bool, profile: CloudProfile = .standard, service: CloudCall? = nil) {
    guard phase == .home, host || validCode else { return }
    let service = service ?? CloudCall(profile)
    cloud = service
    if host {
      text = ""
      start(host: true)
      return
    }
    phase = .preparing
    status = "Connecting to signaling…"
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

  private func start(host: Bool, retry: (Pairing, TurnCredential)? = nil) {
    guard phase == .home, cloud != nil || call != nil else { return }
    do {
      let pair = try retry?.0 ?? Pairing(invite: host ? nil : text)
      let stun =
        cloud != nil && !CommandLine.arguments.contains("--smoke")
        ? "stun:stun.cloudflare.com:3478" : ""
      let p = try Peer(host: host, mode: mode, stun: stun, turn: retry?.1)
      peer = p
      pairing = pair
      p.onMessage = { [weak self] data, move in self?.receive(data, move: move) }
      phase = .preparing
      status = p.relay ? "Connecting via TURN relay…" : "Gathering network addresses…"
      text = ""
      deadline = Date().addingTimeInterval(p.relay ? 55 : (call == nil ? 180 : 25))
      activity = ProcessInfo.processInfo.beginActivity(
        options: [.userInitiated, .latencyCritical], reason: "SwiftLink session")
      monitor = Task { [weak self] in
        do {
          while !Task.isCancelled {
            try await Task.sleep(nanoseconds: 500_000_000)
            try await self?.tick(p)
          }
        } catch { if self?.peer === p { self?.end(error.localizedDescription) } }
      }
      run { [self] p, pair in
        if p.relay, let cloud {
          if !host {
            let remote = try await cloud.relayBody()
            try await p.remote(pair.open(remote, type: "offer"))
          }
          let type = host ? "offer" : "answer"
          let local = try await p.local { _ in }
          let body = try pair.seal(local, type: type)
          _ = try await cloud.request(host ? "relayOffer" : "relayAnswer", ["body": body])
          if host {
            let remote = try await cloud.relayBody()
            try await p.remote(pair.open(remote, type: "answer"))
          }
          return
        }
        if !host {
          guard let body = pair.offerBody else { throw LinkError("Invalid invitation") }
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
            status = "Waiting for peer…"
            let response = try await cloud.answer()
            try Task.checkCancellation()
            try await setAnswer(response, p, pair)
          } else {
            _ = try await cloud.request("answer", ["body": encrypted])
            guard peer === p, phase == .preparing else { return }
            testingDirect = cloud.canRetry
            deadline = Date().addingTimeInterval(testingDirect ? 12 : 35)
            status = "Establishing connection…"
          }
          return
        }
        if let call {
          if phase != .preparing { return }
          let response = DeviceSignal(
            host ? .offer : .answer, call.id, body: host ? pair.invitation(encrypted) : encrypted)
          awaitingAnswer = host
          try directory.send(response, to: call.device)
          status = "Connecting to \(call.device.name)…"
        }
      }
    } catch { end(error.localizedDescription) }
  }
  private func setAnswer(_ reply: String, _ p: Peer, _ pair: Pairing) async throws {
    let sdp = try pair.open(reply, type: "answer")
    phase = .preparing
    status = "Testing direct UDP…"
    text = ""
    try await p.remote(sdp)
    guard peer === p, pin.isEmpty else { return }
    testingDirect = cloud?.canRetry == true
    deadline = Date().addingTimeInterval(cloud == nil ? 20 : (testingDirect ? 12 : 35))
  }
  private func retryRelay(_ p: Peer) {
    guard peer === p, let pair = pairing, let cloud else { return }
    testingDirect = false
    monitor?.cancel()
    job?.cancel()
    p.close()
    if let activity { ProcessInfo.processInfo.endActivity(activity) }
    activity = nil
    cloudCode = nil
    phase = .preparing
    status = "Direct failed, requesting TURN relay…"
    run { [self] _, _ in
      let credential = try await cloud.relayCredentials()
      try Task.checkCancellation()
      guard peer === p else { return }
      pair.relay = true
      phase = .home
      start(host: p.host, retry: (pair, credential))
    }
  }
  private func tick(_ p: Peer) async throws {
    guard peer === p else { return }
    if testingDirect && deadline < Date() { retryRelay(p); return }
    if deadline < Date() { throw LinkError("Connection timed out") }
    let connected: Bool
    do { connected = try await p.verify() }
    catch {
      if testingDirect && pin.isEmpty { retryRelay(p); return }
      throw error
    }
    try Task.checkCancellation()
    guard peer === p else { return }
    guard connected else {
      if !pin.isEmpty { throw LinkError("Connection lost") }
      return
    }
    if host { refreshAccess() }
    stats = p.summary
    limit = 0
    if pin.isEmpty, let local = p.pc.localDescription, let remote = p.pc.remoteDescription,
      let pairing
    {
      if testingDirect { cloud?.close() }
      testingDirect = false
      cloud = nil
      pin = try pairing.pin([local.sdp, remote.sdp])
      phase = .verify
      status = p.relay ? "TURN Relay · Awaiting approval" : "Connected · Awaiting approval"
      text = ""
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
        throw LinkError("Connection or display changed")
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
      end("Allow Screen Recording in System Settings and relaunch")
      return
    }
    guard peer === p, phase == .verify else { return }
    phase = .preparing
    status = "Starting screen share…"
    display = CGMainDisplayID()
    screen.onStop = { [weak self, weak p] in
      DispatchQueue.main.async { if let p, self?.peer === p { self?.end("Screen capture stopped") } }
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
      status = "Peer client does not support live control switching"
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
    status = control ? "Sharing · Control enabled" : "Sharing · View only"
    if enabled && !control { status = "View only · Check Accessibility permission" }
    peer?.send(Data((control ? "control" : "view").utf8))
  }
  private func watch(_ value: String) {
    guard !host, phase == .verify || phase == .watching, peer?.video != nil else { return }
    deadline = .distantFuture
    control = value == "control"
    phase = .watching
    status = control ? "Click to control · Esc to release" : "View only"
  }
  private func receive(_ data: Data, move: Bool) {
    guard let p = peer else { return }
    limit += 1
    if limit > 600 {
      end("Input rate limit exceeded")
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
        bindingNote = "Paired"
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
    if !accepted { end("Input authorization invalid") }
  }
  func input(_ object: [String: Any]) {
    guard phase == .watching, control,
      let bytes = try? JSONSerialization.data(withJSONObject: object)
    else { return }
    peer?.send(bytes, move: object["kind"] as? String == "move")
  }
}
