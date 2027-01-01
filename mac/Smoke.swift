import CoreVideo
import Foundation
import SwiftUI
import WebRTC

private final class Counter: NSObject, RTCVideoRenderer {
  let lock = NSLock()
  var count = 0
  private var latest: RTCVideoFrame?
  var probe = false
  func sample() -> [UInt8] {
    let frame = lock.withLock { latest }
    return frame.map(TextProbe.luma) ?? []
  }
  var size = CGSize.zero
  func setSize(_ size: CGSize) {}
  func renderFrame(_ frame: RTCVideoFrame?) {
    guard let frame else { return }
    lock.withLock {
      if probe { latest = frame }
      count += 1
      size = CGSize(width: Int(frame.width), height: Int(frame.height))
    }
  }
  func snapshot() -> (Int, CGSize) { lock.withLock { (count, size) } }
}

// Exercise real ICE/DTLS, H.264 and data channels without capture or input privileges.
@MainActor func smoke(_ mode: Mode) async throws {
  if let port = ProcessInfo.processInfo.environment["SWIFTLINK_TEST_PORT"].flatMap(UInt16.init) {
    let profile =
      port == 0
      ? CloudProfile.standard
      : CloudProfile(endpoint: URL(string: "http://127.0.0.1:\(port)/pair")!)
    try await checkCloud(profile)
  }
  try await checkSession(initialControl: true)
  try await checkSession(initialControl: false)
  RTCSetMinDebugLogLevel(.error)
  let host = try Peer(host: true, mode: mode, stun: "")
  let viewer = try Peer(host: false, mode: mode, stun: "")
  defer {
    host.close()
    viewer.close()
  }
  let relayBudget = CommandLine.arguments.contains("--relay-budget")
  let expectedBudget = mode.videoBudget(relay: relayBudget)
  for (quality, cap) in [(Mode.hd, 6_000_000), (Mode.full, 50_000_000), (Mode.wide, 100_000_000)] {
    for relay in [false, true] {
      let limits = quality.videoBudget(relay: relay)
      guard limits.ceiling == cap, limits.start > 0, limits.start < cap
      else { throw LinkError("Unexpected bitrate limits for \(quality.rawValue)p") }
    }
  }
  guard host.activeMode == mode, host.budget == expectedBudget,
    host.budget.start <= host.budget.ceiling,
    host.pc.senders.first?.parameters.encodings.first?.maxBitrateBps?.intValue == host.budget.ceiling
  else { throw LinkError("Unexpected video sender budget") }
  print("Video budget (bps)", host.budget)
  let a = try Pairing()
  let invite = try a.invitation(a.seal(await host.local(), type: "offer"))
  let b = try Pairing(invite: invite)
  guard let body = b.offerBody else { throw LinkError("invitation") }
  let offer = try b.open(body, type: "offer")
  guard
    (try? Pairing().validate(
      offer + "a=candidate:1 1 UDP 123 127.0.0.1 9000 typ relay\r\n", type: "offer"))
      == nil,
    (try? a.open(body, type: "answer")) == nil
  else { throw LinkError("Validation failed to reject invalid SDP") }
  try await viewer.remote(offer)
  let answer = try b.seal(await viewer.local(), type: "answer")
  let sdp = try a.open(answer, type: "answer")
  try await host.remote(sdp)
  guard host.pc.senders.first?.parameters.encodings.first?.maxBitrateBps?.intValue == expectedBudget.ceiling
  else { throw LinkError("Video bitrate cap changed during negotiation") }
  guard try a.pin([offer, sdp]) == b.pin([sdp, offer]) else { throw LinkError("pin") }
  let counter = Counter()
  counter.probe = CommandLine.arguments.contains("--text-probe")
  guard let track = viewer.video else { throw LinkError("no video receiver") }
  let surface = RTCMTLNSVideoView(frame: CGRect(x: 0, y: 0, width: 960, height: 540))
  track.add(surface)
  defer { track.remove(surface) }
  track.add(counter)
  defer { track.remove(counter) }
  var ready = false
  for _ in 0..<100 {
    try await Task.sleep(nanoseconds: 100_000_000)
    if try await host.verify(), try await viewer.verify() {
      ready = true
      break
    }
  }
  guard ready, counter.snapshot().0 == 0 else { throw LinkError("ICE or pre-approval frames") }
  var received = Set<Bool>()
  host.onMessage = { data, move in if data == Data("probe".utf8) { received.insert(move) } }
  for move in [true, false] { viewer.send(Data("probe".utf8), move: move) }
  let frames = try syntheticFrames(mode)
  let references = counter.probe ? try TextProbe.draw(frames) : []
  var motion = [Double]()
  var start = 0.0
  var baseline = 0
  let t = ProcessInfo.processInfo.systemUptime
  for i in 0..<(mode.fps * 12) {
    let delay = t + Double(i) / Double(mode.fps) - ProcessInfo.processInfo.systemUptime
    if delay > 0 { try await Task.sleep(nanoseconds: UInt64(delay * 1e9)) }
    host.screen?.send(frames[i % 8])
    if i % mode.fps == 0 {
      guard try await host.verify(), try await viewer.verify() else { throw LinkError("path lost") }
      if i == mode.fps * 2 {
        start = ProcessInfo.processInfo.systemUptime
        baseline = counter.snapshot().0
      }
      if i == mode.fps * 3 {
        print("probe", received, host.pc.senders.map { $0.track?.isEnabled }, track.isEnabled)
        for peer in [host, viewer] {
          for r in await peer.pc.statistics().statistics.values
          where ["outbound-rtp", "inbound-rtp", "media-source", "codec"].contains(r.type) {
            print(
              r.type,
              r.values.filter {
                [
                  "mimeType", "frames", "framesEncoded", "framesDecoded", "packetsSent",
                  "encoderImplementation", "decoderImplementation", "frameWidth", "bytesSent",
                  "bytesReceived", "framesPerSecond", "qualityLimitationReason",
                  "totalEncodeTime", "targetBitrate", "framesSent", "totalPacketSendDelay",
                ].contains($0.key)
              })
          }
        }
      }
      if counter.probe, i >= mode.fps * 2 {
        let sample = counter.sample()
        motion.append(references.map { TextProbe.psnr(sample, $0) }.max() ?? 0)
      }
      print(host.summary, host.details, viewer.summary, counter.snapshot().0)
    }
  }
  guard host.screen?.submittedFrames == mode.fps * 12, host.details.contains("Capture ")
  else { throw LinkError("Missing capture statistics") }
  let (count, size) = counter.snapshot()
  guard count > baseline, received.count == 2,
    size == CGSize(width: mode.width, height: mode.rawValue)
  else {
    throw LinkError("no decoded frames or input channel")
  }
  let fps = Double(count - baseline) / (ProcessInfo.processInfo.systemUptime - start)
  if let last = references.last {
    try await Task.sleep(for: .seconds(1))
    let still = TextProbe.psnr(counter.sample(), last)
    let moving = motion.reduce(0, +) / Double(max(1, motion.count))
    print("Text PSNR (dB) moving", moving, "stopped", still)
    guard moving >= 32, still >= 32 else { throw LinkError("Text fidelity regression") }
  }
  print(host.details)
  if CommandLine.arguments.contains("--require-60"), fps < 58 {
    throw LinkError("Decoded only \(fps) fps, expected at least 58")
  }
  print("PASS", size, "decoded fps", fps)
}

@MainActor private final class RecordingDesktop: LocalDesktop {
  var trusted = true
  var active = false
  var events: [String] = []
  override var hasAccess: Bool { trusted }
  override var singleScreen: Bool { true }
  override func requestCapture() -> Bool { true }
  override func start(_ screen: Screen, mode: Mode) async throws {}
  override func grant() -> UInt64 {
    active = trusted
    return trusted ? 1 : 0
  }
  override func revoke(_ id: UInt64) { active = false }
  override func send(_ id: UInt64, _ data: Data, move: Bool = false) -> Bool {
    guard active, id == 1 else { return false }
    if data.isEmpty { return true }
    guard let msg = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
      let kind = msg["kind"] as? String
    else { return false }
    if move && kind != "move" { return false }
    events.append(kind)
    return true
  }
}

private final class MemoryStore: DeviceStore {
  var bytes: Data?
  override func read() throws -> Book {
    if let bytes { return try JSONDecoder().decode(Book.self, from: bytes) }
    return Book()
  }
  override func write(_ book: Book) throws { bytes = try JSONEncoder().encode(book) }
}
@MainActor private final class MemoryHub {
  var code = ""
  var host = ""
  var guest = ""
  var hostKey = ""
  var guestKey = ""
  var offer: String?
  var answer: String?
  var phase = 0
}
@MainActor private final class MemoryCloud: CloudCall {
  let hub: MemoryHub
  var myToken = ""
  init(_ hub: MemoryHub) {
    self.hub = hub
    super.init(.standard)
  }
  override func request(_ op: String, _ fields: [String: String] = [:]) async throws -> Reply {
    let empty = Reply(token: nil, code: nil, body: nil, key: nil, directOnly: nil)
    switch op {
    case "create":
      hub.code = String(Int.random(in: 100000...999999))
      hub.host = UUID().uuidString
      hub.hostKey = fields["key"] ?? ""
      hub.phase = 0
      myToken = hub.host
      return Reply(token: hub.host, code: hub.code, body: nil, key: nil, directOnly: nil)
    case "join":
      guard fields["code"] == hub.code, hub.phase == 0 else { throw LinkError("Invalid code") }
      hub.guest = UUID().uuidString
      hub.guestKey = fields["key"] ?? ""
      hub.phase = 1
      myToken = hub.guest
      return Reply(token: hub.guest, code: nil, body: nil, key: hub.hostKey, directOnly: nil)
    case "offer":
      hub.offer = fields["body"]
      hub.phase = 2
      return empty
    case "answer":
      hub.answer = fields["body"]
      hub.phase = 3
      return empty
    case "poll":
      if myToken == hub.host && hub.phase == 1 {
        return Reply(token: nil, code: nil, body: nil, key: hub.guestKey, directOnly: nil)
      }
      if myToken == hub.guest && hub.phase == 2 {
        return Reply(token: nil, code: nil, body: hub.offer, key: nil, directOnly: nil)
      }
      if myToken == hub.host && hub.phase == 3 {
        let ans = hub.answer
        hub.phase = 0
        return Reply(token: nil, code: nil, body: ans, key: nil, directOnly: nil)
      }
      return empty
    default:
      return empty
    }
  }
}
@MainActor private func checkSession(initialControl: Bool) async throws {
  let desktop = RecordingDesktop()
  desktop.trusted = initialControl
  let first = MemoryStore()
  let second = MemoryStore()
  let host = Session(desktop: desktop, store: first)
  let viewer = Session(store: second)
  defer {
    host.end()
    viewer.end()
  }
  let ui = NSHostingView(rootView: MainView(s: host))
  ui.frame = CGRect(x: 0, y: 0, width: 860, height: 560)
  ui.layoutSubtreeIfNeeded()
  func waitFor(_ target: Session, _ phase: Session.Phase) async throws {
    for _ in 0..<150 {
      if target.phase == phase { return }
      if target.phase == .home { throw LinkError(target.status) }
      try await Task.sleep(nanoseconds: 100_000_000)
    }
    throw LinkError("Session state timeout")
  }
  let hub = MemoryHub()
  host.startCloud(host: true, service: MemoryCloud(hub))
  try await waitFor(host, .invitation)
  viewer.text = host.cloudCode ?? ""
  guard viewer.validCode else { throw LinkError("Invalid code") }
  viewer.startCloud(host: false, service: MemoryCloud(hub))
  try await waitFor(host, .verify)
  try await waitFor(viewer, .verify)
  if initialControl { print("PASS six-digit code and automatic offer/answer") }
  guard host.pin == viewer.pin, host.pin.count == 6, host.peer?.screen?.stream == nil, !host.control
  else { throw LinkError("Unexpected pre-approval state") }
  guard RTCMTLNSVideoView.isMetalAvailable() else { throw LinkError("Metal unavailable") }
  func expect(_ label: String, _ condition: () -> Bool) async throws {
    for _ in 0..<100 {
      if condition() { return }
      try await Task.sleep(nanoseconds: 30_000_000)
    }
    throw LinkError("FAIL " + label + " " + host.status + " " + viewer.status)
  }
  if !initialControl {
    host.allow(control: true)
    guard host.phase == .verify && !desktop.active else {
      throw LinkError("missing permission gate")
    }
  }
  host.allow(control: initialControl)
  try await waitFor(viewer, .watching)
  try await expect("initial mode") {
    host.canSwitch && viewer.control == initialControl && desktop.active == initialControl
  }
  if !initialControl {
    viewer.peer?.send(Data("control".utf8))
    viewer.peer?.send(Data(#"{"kind":"key","down":true,"code":"KeyA"}"#.utf8))
    desktop.trusted = true
    try await expect("permission refresh") { host.canControl }
    guard !desktop.active, desktop.events.isEmpty else { throw LinkError("unexpected grant") }
    host.setControl(true)
    try await expect("enable") { viewer.control && desktop.active }
  }
  let surface = RemoteView(viewer)
  surface.frame = ui.bounds
  surface.layoutSubtreeIfNeeded()
  defer { surface.detach() }
  var pixel: CVPixelBuffer?
  CVPixelBufferCreate(
    nil, 640, 360, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    [kCVPixelBufferIOSurfacePropertiesKey: [:] as [String: String]] as CFDictionary, &pixel)
  guard let pixel else { throw LinkError("missing synthetic frame") }
  for _ in 0..<30 {
    host.peer?.screen?.send(pixel)
    try await Task.sleep(nanoseconds: 40_000_000)
    if surface.size.width > 0 { break }
  }
  guard surface.size.width > 0 else { throw LinkError("missing Metal frame dimensions") }
  surface.layoutSubtreeIfNeeded()
  let center = NSPoint(x: surface.bounds.midX, y: surface.bounds.midY)
  guard
    let down = NSEvent.mouseEvent(
      with: .leftMouseDown, location: center, modifierFlags: [], timestamp: 0, windowNumber: 0,
      context: nil, eventNumber: 1, clickCount: 1, pressure: 1),
    let up = NSEvent.mouseEvent(
      with: .leftMouseUp, location: center, modifierFlags: [], timestamp: 0, windowNumber: 0,
      context: nil, eventNumber: 2, clickCount: 1, pressure: 0)
  else { throw LinkError("synthetic mouse") }
  surface.mouseDown(with: down)
  surface.mouseUp(with: up)
  viewer.input(["kind": "key", "code": "KeyA", "down": true])
  viewer.input(["kind": "key", "code": "KeyA", "down": false])
  try await expect("keyboard and mouse") {
    desktop.events.filter { $0 == "button" }.count == 2
      && desktop.events.filter { $0 == "key" }.count == 2
  }
  host.setControl(false)
  try await expect("revoke") { !desktop.active && !viewer.control && viewer.phase == .watching }
  let count = desktop.events.count
  viewer.peer?.send(Data(#"{"kind":"key","down":true,"code":"KeyA"}"#.utf8))
  try await Task.sleep(nanoseconds: 100_000_000)
  guard desktop.events.count == count else { throw LinkError("input after revoke") }
  host.setControl(true)
  try await expect("re-enable") { desktop.active && viewer.control }
  desktop.trusted = false
  try await expect("permission revoked") {
    !desktop.active && !viewer.control && viewer.phase == .watching
  }
  print("PASS initial control", initialControl, "input, revoke, restore and permission loss")
  if initialControl {
    host.bind()
    try await expect("binding request") { viewer.bindFrom != nil }
    guard first.bytes == nil, second.bytes == nil else { throw LinkError("one-sided binding") }
    viewer.bind()
    try await expect("mutual binding") { host.linkedName != nil && viewer.linkedName != nil }
  }
  viewer.end()
  try await waitFor(host, .home)
  if initialControl {
    host.directory.stop()
    viewer.directory.stop()
    let a = Session(desktop: desktop, store: first)
    let b = Session(store: second)
    defer {
      a.end()
      b.end()
      a.directory.stop()
      b.directory.stop()
    }
    guard let device = b.directory.book.devices.first, let paired = a.directory.book.devices.first
    else { throw LinkError("binding not restored") }
    let packet = try device.seal(DeviceSignal(.request, UUID()), from: b.directory.book.local)
    var bad = packet
    bad[bad.count - 1] ^= 1
    let expired = try device.seal(
      DeviceSignal(.request, UUID(), sent: Date.distantPast), from: b.directory.book.local)
    guard (try? paired.open(bad, to: a.directory.book.local)) == nil,
      (try? paired.open(expired, to: a.directory.book.local)) == nil
    else { throw LinkError("untrusted message accepted") }
    for _ in 0..<120 {
      if a.directory.online.contains(paired.id) && b.directory.online.contains(device.id) { break }
      try await Task.sleep(nanoseconds: 100_000_000)
    }
    guard a.directory.online.contains(paired.id), b.directory.online.contains(device.id) else {
      throw LinkError("Bonjour discovery failed")
    }
    b.connect(device)
    try await waitFor(b, .verify)
    try await expect("connection awaits approval") { a.phase == .verify && a.pin == b.pin }
    guard !desktop.active, a.peer?.screen?.stream == nil else {
      throw LinkError("approval skipped")
    }
    desktop.trusted = true
    a.allow(control: true)
    try await waitFor(b, .watching)
    guard b.control else { throw LinkError("trusted control") }
    b.end()
    try await waitFor(a, .home)
    a.directory.remove(paired.id)
    guard try first.read().devices.isEmpty else { throw LinkError("revocation failed") }
    print(
      "PASS mutual binding, reload, tamper/expiry, Bonjour, one-click UDP, consent, control and revocation"
    )
  }
  print("PASS native UI, consent gate, PIN, Metal view and disconnect")
}

@MainActor private func checkCloud(_ profile: CloudProfile) async throws {
  let first = Session(desktop: RecordingDesktop(), store: MemoryStore())
  let second = Session(desktop: RecordingDesktop(), store: MemoryStore())
  defer {
    first.end()
    second.end()
  }
  first.startCloud(host: true, profile: profile)
  for _ in 0..<160 {
    if first.cloudCode != nil || first.phase == .home { break }
    try await Task.sleep(for: .milliseconds(100))
  }
  guard let code = first.cloudCode, code.count == 6 else {
    throw LinkError("cloud create " + first.status)
  }
  second.text = code
  second.startCloud(host: false, profile: profile)
  for _ in 0..<200 {
    if first.phase == .verify && second.phase == .verify { break }
    if first.phase == .home || second.phase == .home { break }
    try await Task.sleep(for: .milliseconds(100))
  }
  guard first.phase == .verify, second.phase == .verify, first.pin == second.pin, !first.control,
    let sender = first.peer, let receiver = second.peer, let track = receiver.video,
    let screen = sender.screen
  else {
    throw LinkError(
      "automatic ICE verification: " + first.status + " / " + second.status + " " + first.stats
        + " " + second.stats)
  }
  let counter = Counter()
  track.add(counter)
  defer { track.remove(counter) }
  first.allow(control: false)
  for _ in 0..<40 {
    if second.phase == .watching { break }
    try await Task.sleep(for: .milliseconds(100))
  }
  guard first.phase == .sharing, second.phase == .watching else {
    throw LinkError("cloud consent")
  }
  let frames = try syntheticFrames(.full)
  for i in 0..<180 {
    screen.send(frames[i % 8])
    try await Task.sleep(for: .milliseconds(17))
  }
  guard counter.snapshot().0 > 0, first.stats.contains("Direct UDP"), second.stats.contains("Direct UDP")
  else { throw LinkError("cloud direct video") }
  print("PASS private Worker pairing, direct UDP video and consent")
}

private func syntheticFrames(_ mode: Mode) throws -> [CVPixelBuffer] {
  return try (0..<8).map { i -> CVPixelBuffer in
    var pixel: CVPixelBuffer?
    let attrs = [kCVPixelBufferIOSurfacePropertiesKey: [:] as [String: String]] as CFDictionary
    CVPixelBufferCreate(
      nil, mode.width, mode.rawValue, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, attrs, &pixel)
    guard let pixel else { throw LinkError("pixel allocation") }
    CVPixelBufferLockBaseAddress(pixel, [])
    for plane in 0...1 {
      let stride = CVPixelBufferGetBytesPerRowOfPlane(pixel, plane)
      let base = CVPixelBufferGetBaseAddressOfPlane(pixel, plane)!
      memset(base, plane == 0 ? 210 : 128, stride * CVPixelBufferGetHeightOfPlane(pixel, plane))
      if plane == 0 {
        for y in 0..<mode.rawValue where (y + i * 3) % 32 < 12 {
          for x in Swift.stride(from: 0, to: mode.width - 20, by: 22) {
            let row = (y + i * 3) / 32
            let code = (x / 22 * 53 + row * 73) % 97
            if code % 5 != 0 {
              memset(base.advanced(by: y * stride + x), Int32(20 + code), 6 + code % 14)
            }
          }
        }
      }
    }
    CVPixelBufferUnlockBaseAddress(pixel, [])
    return pixel
  }
}
