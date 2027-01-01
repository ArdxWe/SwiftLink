import AppKit
import ScreenCaptureKit
import WebRTC

enum Mode: Int, CaseIterable {
  case hd = 720
  case full = 1080
  case wide = 1440
  var fps: Int { 60 }
  // Allow headroom for text and motion without forcing the network to carry
  // the peak bitrate when the desktop is still or the link is congested.
  func videoBudget(relay: Bool) -> (start: Int, ceiling: Int) {
    switch self {
    case .hd: return (3_000_000, 6_000_000)
    case .full: return (relay ? 10_000_000 : 12_000_000, 50_000_000)
    case .wide: return (relay ? 14_000_000 : 18_000_000, 100_000_000)
    }
  }
  var width: Int { rawValue * 16 / 9 }
}
final class Screen: NSObject, SCStreamOutput, SCStreamDelegate {
  let source: RTCVideoSource
  let capturer: RTCVideoCapturer
  private let frameLock = NSLock()
  private var submitted = 0
  var submittedFrames: Int { frameLock.withLock { submitted } }
  var stream: SCStream?
  private var configuration: SCStreamConfiguration?
  @MainActor private var wantsCursor = true
  @MainActor private var updatingCursor = false
  var onStop: (() -> Void)?
  let queue = DispatchQueue(label: "SwiftLink.screen", qos: .userInteractive)
  init(_ factory: RTCPeerConnectionFactory) {
    // Use the realtime video pipeline for continuous motion, while still capturing the display.
    source = factory.videoSource(forScreenCast: false)
    capturer = RTCVideoCapturer(delegate: source)
  }
  @MainActor func start(_ mode: Mode) async throws {
    let content = try await SCShareableContent.excludingDesktopWindows(
      false, onScreenWindowsOnly: true)
    try Task.checkCancellation()
    let id = CGMainDisplayID()
    guard let display = content.displays.first(where: { $0.displayID == id }) else {
      throw LinkError("Main display not found")
    }
    let filter = SCContentFilter(display: display, excludingWindows: [])
    let cfg = SCStreamConfiguration()
    let w = Double(display.width)
    let h = Double(display.height)
    let ratio = min(
      Double(mode.width) / w, Double(mode.rawValue) / h, Double(filter.pointPixelScale))
    cfg.width = Int(w * ratio) / 2 * 2
    cfg.height = Int(h * ratio) / 2 * 2
    cfg.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(mode.fps))
    cfg.queueDepth = 3
    cfg.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
    cfg.showsCursor = true
    cfg.capturesAudio = false
    let stream = SCStream(filter: filter, configuration: cfg, delegate: self)
    self.stream = stream
    configuration = cfg
    try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
    try await stream.startCapture()
    if Task.isCancelled {
      try? await stream.stopCapture()
      throw CancellationError()
    }
  }
  // Serialize configuration changes when the viewer rapidly gains/loses focus.
  // Only acknowledge a cursor-free stream after ScreenCaptureKit accepts it.
  @MainActor func setCursorVisible(_ visible: Bool, applied: @escaping (Bool) -> Void) {
    wantsCursor = visible
    guard let stream, let cfg = configuration, !updatingCursor else { return }
    updatingCursor = true
    Task { @MainActor in
      defer { updatingCursor = false }
      while self.stream === stream, cfg.showsCursor != wantsCursor {
        let previous = cfg.showsCursor
        cfg.showsCursor = wantsCursor
        do {
          try await stream.updateConfiguration(cfg)
        } catch {
          cfg.showsCursor = previous
          break
        }
      }
      if self.stream === stream { applied(cfg.showsCursor) }
    }
  }
  @MainActor func stop() {
    stream?.stopCapture(completionHandler: nil)
    stream = nil
    configuration = nil
  }
  func stream(_ stream: SCStream, didStopWithError error: Error) { onStop?() }
  func stream(
    _ stream: SCStream, didOutputSampleBuffer buffer: CMSampleBuffer, of type: SCStreamOutputType
  ) {
    guard type == .screen, buffer.isValid, let image = buffer.imageBuffer,
      let items = CMSampleBufferGetSampleAttachmentsArray(buffer, createIfNecessary: false)
        as? [[SCStreamFrameInfo: Any]],
      let status = items.first?[.status] as? Int, status == SCFrameStatus.complete.rawValue
    else { return }
    let pts = buffer.presentationTimeStamp
    guard pts.isNumeric else { return }
    send(image, timestamp: pts.convertScale(1_000_000_000, method: .default).value)
  }
  func send(_ image: CVPixelBuffer, timestamp: Int64 = Int64(DispatchTime.now().uptimeNanoseconds)) {
    let frame = RTCVideoFrame(
      buffer: RTCCVPixelBuffer(pixelBuffer: image), rotation: ._0,
      timeStampNs: timestamp)
    frameLock.withLock { submitted += 1 }
    source.capturer(capturer, didCapture: frame)
  }
}
