import Foundation
import WebRTC

private final class Messages: NSObject, RTCDataChannelDelegate {
  var deliver: ((Data, Bool) -> Void)?
  func dataChannelDidChangeState(_ dataChannel: RTCDataChannel) {}
  func dataChannel(_ dataChannel: RTCDataChannel, didReceiveMessageWith buffer: RTCDataBuffer) {
    let bytes = buffer.data
    guard bytes.count <= 256 else { return }
    let motion = dataChannel.channelId == 2
    DispatchQueue.main.async { [weak self] in self?.deliver?(bytes, motion) }
  }
}

@MainActor final class Peer {
  static let factory: RTCPeerConnectionFactory = {
    RTCInitializeSSL()
    return RTCPeerConnectionFactory(
      encoderFactory: DesktopEncoder(), decoderFactory: DesktopDecoder())
  }()
  let relay: Bool
  let host: Bool
  let activeMode: Mode
  let budget: (start: Int, ceiling: Int)
  private var previousBytes = 0
  private var sessionBytes = 0
  let pc: RTCPeerConnection
  let screen: Screen?
  let channel: RTCDataChannel
  let motion: RTCDataChannel
  private let messages = Messages()
  private let constraints = RTCMediaConstraints(mandatoryConstraints: nil, optionalConstraints: nil)
  var onMessage: ((Data, Bool) -> Void)? {
    get { messages.deliver }
    set { messages.deliver = newValue }
  }
  var video: RTCVideoTrack? { pc.receivers.compactMap { $0.track as? RTCVideoTrack }.first }
  var closed = false
  init(host: Bool, mode: Mode, stun: String = "", turn: TurnCredential? = nil) throws {
    relay = turn != nil
    self.host = host
    activeMode = mode
    let simulateRelay = CommandLine.arguments.contains("--smoke")
      && CommandLine.arguments.contains("--relay-budget")
    budget = mode.videoBudget(relay: turn != nil || simulateRelay)
    let config = RTCConfiguration()
    config.sdpSemantics = .unifiedPlan
    config.bundlePolicy = .maxBundle
    config.tcpCandidatePolicy = .disabled
    if let turn {
      config.iceTransportPolicy = .relay
      #if SWIFTLINK_RELAY_TEST && !SWIFTLINK_LIVE_RELAY
      let urls = ["turn:127.0.0.1:13478?transport=udp"]
      #else
      let urls: [String]
      if let endpoint = turn.endpoint {
        urls = [try endpoint.url()]
      } else if turn.provider == nil {
        urls = ["turn:turn.cloudflare.com:3478?transport=udp",
                "turn:turn.cloudflare.com:443?transport=udp",
                "turns:turn.cloudflare.com:443?transport=tcp"]
      } else {
        throw LinkError("Relay address missing")
      }
      #endif
      config.iceServers = [RTCIceServer(urlStrings: urls, username: turn.username,
                                         credential: turn.credential)]
    } else if !stun.isEmpty {
      guard
        stun.range(of: "^stun:[A-Za-z0-9.-]+(:[0-9]{1,5})?$", options: .regularExpression) != nil
      else { throw LinkError("Invalid STUN address") }
      config.iceServers = [RTCIceServer(urlStrings: [stun])]
    }
    guard
      let connection = Self.factory.peerConnection(
        with: config, constraints: constraints, delegate: nil)
    else { throw LinkError("Failed to initialize WebRTC") }
    pc = connection
    func make(_ name: String, _ id: Int32) throws -> RTCDataChannel {
      let c = RTCDataChannelConfiguration()
      c.isNegotiated = true
      c.channelId = id
      if id == 2 {
        c.isOrdered = false
        c.maxRetransmits = 0
      }
      guard let dc = connection.dataChannel(forLabel: name, configuration: c) else {
        throw LinkError("Failed to create data channel")
      }
      return dc
    }
    channel = try make("control", 0)
    motion = try make("pointer", 2)
    if host {
      let capture = Screen(Self.factory)
      screen = capture
      let track = Self.factory.videoTrack(with: capture.source, trackId: "screen")
      let options = RTCRtpTransceiverInit()
      options.direction = .sendOnly
      let encoding = RTCRtpEncodingParameters()
      encoding.minBitrateBps = NSNumber(value: 500_000)
      encoding.maxBitrateBps = NSNumber(value: budget.ceiling)
      encoding.maxFramerate = NSNumber(value: activeMode.fps)
      encoding.bitratePriority = 2.0
      encoding.networkPriority = .high
      options.sendEncodings = [encoding]
      guard let transceiver = pc.addTransceiver(with: track, init: options) else {
        throw LinkError("Failed to initialize video")
      }
      let parameters = transceiver.sender.parameters
      #if SWIFTLINK_X264
      // Keep native NV12 dimensions. Congestion control still adjusts the encoder bitrate.
      let preference = RTCDegradationPreference.maintainFramerateAndResolution
      #else
      let preference = RTCDegradationPreference.maintainFramerate
      #endif
      parameters.degradationPreference = NSNumber(value: preference.rawValue)
      transceiver.sender.parameters = parameters
      applyBitrate()
    } else {
      screen = nil
    }
    channel.delegate = messages
    motion.delegate = messages
  }
  func local(progress: (Double) -> Void = { _ in }) async throws -> String {
    let desc: RTCSessionDescription
    if host {
      desc = try await pc.offer(for: constraints)
    } else {
      desc = try await pc.answer(for: constraints)
    }
    try await pc.setLocalDescription(desc)
    let start = ProcessInfo.processInfo.systemUptime
    var mappedAt: Double?
    while true {
      try Task.checkCancellation()
      if pc.iceGatheringState == .complete { break }
      let elapsed = ProcessInfo.processInfo.systemUptime - start
      if elapsed >= (relay ? 10 : 6) { break }
      // A VPN or an unrelated interface may keep ICE running after a mapping
      // is ready. Allow a short window for additional interface candidates.
      if mappedAt == nil,
        pc.localDescription?.sdp.contains(relay ? " typ relay" : " typ srflx") == true
      {
        mappedAt = elapsed
      }
      if let mappedAt, elapsed - mappedAt >= 0.5 { break }
      progress(elapsed / (relay ? 10 : 6))
      try await Task.sleep(nanoseconds: 100_000_000)
    }
    try Task.checkCancellation()
    guard let sdp = pc.localDescription?.sdp else { throw LinkError("Failed to gather network addresses") }
    #if SWIFTLINK_RELAY_TEST
    // Simulate unreachable direct candidates only in the loopback interop binary.
    if !relay {
      return sdp.replacingOccurrences(of: "a=candidate:[^\r\n]+",
        with: "a=candidate:1 1 udp 1 127.0.0.1 9 typ host", options: .regularExpression)
    }
    #endif
    if relay && !sdp.contains(" typ relay") { throw LinkError("Failed to allocate TURN relay") }
    return sdp
  }
  func remote(_ sdp: String) async throws {
    #if SWIFTLINK_RELAY_TEST
    let sdp = relay ? sdp : sdp.replacingOccurrences(of: "a=candidate:", with: "a=x-disabled:")
    #endif
    try await pc.setRemoteDescription(
      RTCSessionDescription(type: host ? .answer : .offer, sdp: sdp))
    applyBitrate()
  }
  private func applyBitrate() {
    guard host else { return }
    _ = pc.setBweMinBitrateBps(
      NSNumber(value: 500_000),
      currentBitrateBps: NSNumber(value: budget.start),
      maxBitrateBps: NSNumber(value: budget.ceiling))
  }
  func send(_ data: Data, move: Bool = false) {
    let dc = move ? motion : channel
    guard dc.readyState == .open, !move || dc.bufferedAmount < 4096 else { return }
    _ = dc.sendData(RTCDataBuffer(data: data, isBinary: true))
  }
  func close() {
    guard !closed else { return }
    closed = true
    messages.deliver = nil
    screen?.stop()
    channel.close()
    motion.close()
    pc.close()
  }
  private struct VideoSample {
    let time, bytes, frames, encode: Double
    let submitted: Int?
    let source, sent, packets, sendDelay: Double?
  }
  private var last: VideoSample?
  private(set) var details = ""
  private(set) var summary = ""
  func verify() async throws -> Bool {
    if [.failed, .disconnected, .closed].contains(pc.connectionState)
      || pc.iceConnectionState == .failed
      || channel.readyState == .closed
    {
      throw LinkError("Connection closed")
    }
    guard channel.readyState == .open else { return false }
    let report = await pc.statistics()
    let all = report.statistics
    let transports = all.values.filter { $0.type == "transport" }
    guard !transports.isEmpty else { return false }
    var rtt = 0.0
    var available: Double?
    var total = 0
    for t in transports {
      guard let id = t.values["selectedCandidatePairId"] as? String, let pair = all[id] else {
        return false
      }
      for name in ["localCandidateId", "remoteCandidateId"] {
        guard let cid = pair.values[name] as? String, let c = all[cid],
          let kind = c.values["candidateType"] as? String,
          (relay ? kind == "relay" : ["host", "srflx", "prflx"].contains(kind)),
          c.values["protocol"] as? String == "udp"
        else { throw LinkError("Unverified media transport, disconnected") }
      }
      for key in ["bytesSent", "bytesReceived"] {
        if let count = t.values[key] as? NSNumber {
          total += count.intValue
        }
      }
      rtt = ((pair.values["currentRoundTripTime"] as? NSNumber)?.doubleValue ?? 0) * 1000
      available = (pair.values["availableOutgoingBitrate"] as? NSNumber)?.doubleValue
    }
    let increment = total >= previousBytes ? total - previousBytes : total
    sessionBytes += increment
    previousBytes = total
    summary = (relay ? "TURN Relay" : "Direct UDP") + String(format: " · %.1f MB · %.0f ms", Double(sessionBytes) / 1e6, rtt)
    if let stats = all.values.first(where: {
      $0.type == (host ? "outbound-rtp" : "inbound-rtp") && $0.values["frameWidth"] != nil
    }) {
      func value(_ key: String) -> Double? { (stats.values[key] as? NSNumber)?.doubleValue }
      func num(_ key: String) -> Double { value(key) ?? 0 }
      let bytes = num(host ? "bytesSent" : "bytesReceived")
      let frames = num(host ? "framesEncoded" : "framesDecoded")
      let source = all.values.first { $0.type == "media-source" && $0.values["frames"] != nil }
      let captured = (source?.values["frames"] as? NSNumber)?.doubleValue
      let encode = num("totalEncodeTime")
      let now = report.timestamp_us / 1e6
      let sample = VideoSample(
        time: now, bytes: bytes, frames: frames, encode: encode,
        submitted: screen?.submittedFrames, source: captured, sent: value("framesSent"),
        packets: value("packetsSent"), sendDelay: value("totalPacketSendDelay"))
      if let last, now > last.time, frames >= last.frames, bytes >= last.bytes {
        let dt = now - last.time
        summary += String(
          format: "  ·  H.264  %.0f×%.0f  ·  %.0f fps  ·  %.1f Mbps", num("frameWidth"),
          num("frameHeight"), (frames - last.frames) / dt, (bytes - last.bytes) * 8e-6 / dt)
        if host {
          var rates = [String]()
          if let submitted = sample.submitted, let previous = last.submitted {
            rates.append(String(format: "Capture %.1f fps", Double(submitted - previous) / dt))
          }
          if let captured, let previous = last.source, captured >= previous {
            rates.append(String(format: "Source %.1f fps", (captured - previous) / dt))
          }
          let count = frames - last.frames
          rates.append(String(format: "Encoded %.1f fps", count / dt))
          if let sent = sample.sent, let previous = last.sent, sent >= previous {
            rates.append(String(format: "Sent %.1f fps", (sent - previous) / dt))
          }
          var timing = [String]()
          if count > 0, encode > last.encode {
            timing.append(String(format: "Encode %.1f ms/frame", 1000 * (encode - last.encode) / count))
          }
          if let delay = sample.sendDelay, let oldDelay = last.sendDelay, delay >= oldDelay,
            let packets = sample.packets, let oldPackets = last.packets, packets > oldPackets
          {
            let ms = 1000 * (delay - oldDelay) / (packets - oldPackets)
            timing.append(String(format: "Send queue %.1f ms/packet", ms))
          }
          var parts = [String]()
          if let available, available > 0 {
            parts.append(String(format: "Bandwidth estimate %.1f Mbps", available * 1e-6))
          }
          if num("targetBitrate") > 0 {
            parts.append(String(format: "Target %.1f Mbps", num("targetBitrate") * 1e-6))
          }
          parts.append(String(format: "Cap %.1f Mbps", Double(budget.ceiling) * 1e-6))
          if let reason = stats.values["qualityLimitationReason"] as? String {
            parts.append("Limiter: " + reason)
          }
          details = [rates, timing, parts].filter { !$0.isEmpty }
            .map { $0.joined(separator: " · ") }.joined(separator: "\n")
        }
      }
      last = sample
    }
    return true
  }
}

// Apple's default WebRTC factory advertises level 3.1, insufficient for 1080p60.
// Level 5.1 covers up to 2560x1440 at 60 fps.
private func desktopCodecs(_ list: [RTCVideoCodecInfo]) -> [RTCVideoCodecInfo] {
  list.map { codec in
    var parameters = codec.parameters
    if let profile = parameters["profile-level-id"] {
      parameters["profile-level-id"] = String(profile.prefix(4)) + "33"
    }
    return RTCVideoCodecInfo(name: codec.name, parameters: parameters)
  }
}
private final class DesktopEncoder: RTCVideoEncoderFactoryH264 {
  #if SWIFTLINK_X264
  override func createEncoder(_ info: RTCVideoCodecInfo) -> RTCVideoEncoder? { MotionEncoder() }
  override func supportedCodecs() -> [RTCVideoCodecInfo] {
    desktopCodecs(super.supportedCodecs()).filter {
      $0.parameters["packetization-mode"] == "1" && $0.parameters["profile-level-id"]?.prefix(2) == "42"
    }
  }
  #else
  override func supportedCodecs() -> [RTCVideoCodecInfo] { desktopCodecs(super.supportedCodecs()) }
  #endif
}
private final class DesktopDecoder: RTCVideoDecoderFactoryH264 {
  override func supportedCodecs() -> [RTCVideoCodecInfo] { desktopCodecs(super.supportedCodecs()) }
}
