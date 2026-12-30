
// Appended to a disposable copy of Smoke.swift by interop.sh.
@MainActor private func cross(_ profile: CloudProfile) async throws {
  let env = ProcessInfo.processInfo.environment
  let code = env["RUST_CODE"]
  let side = Session(desktop: RecordingDesktop(), store: MemoryStore())
  defer { side.end() }
  side.text = code ?? ""
  side.startCloud(host: code == nil, profile: profile)
  var sent = false
  var previous = ""
  for _ in 0..<400 {
    if previous != side.status { previous = side.status; fputs("Swift: \(previous)\n", stderr) }
    if let value = side.cloudCode, !sent { print("CODE",value); fflush(stdout); sent = true }
    if side.phase == .home || side.phase == .verify { break }
    try await Task.sleep(for:.milliseconds(100))
  }
  guard side.phase == .verify else { throw LinkError(side.status) }
  let route = env["SWIFTLINK_TEST_RELAY"] == "1" ? "TURN Relay" : "Direct UDP"
  guard side.stats.contains(route) else { throw LinkError("unexpected route") }
  print("PIN",side.pin); fflush(stdout)
  if code == nil {
    side.allow(control:false)
    let frames = try syntheticFrames(.hd)
    for i in 0..<155 {
      side.peer?.screen?.send(frames[i % 8])
      try await Task.sleep(for:.milliseconds(30))
    }
  } else {
    let counter = Counter()
    guard let track = side.peer?.video else { throw LinkError("missing video") }
    track.add(counter)
    defer { track.remove(counter) }
    for _ in 0..<100 {
      if counter.snapshot().0 >= 10 && side.phase == .watching {return}
      try await Task.sleep(for:.milliseconds(100))
    }
    throw LinkError("Mac failed to decode: "+side.status)
  }
}
