import AppKit
import ScreenCaptureKit
import WebRTC

enum Mode: Int, CaseIterable {
  case hd = 720
  case full = 1080
  case wide = 1440
  var fps: Int { self == .hd ? 30 : 60 }
  var bitrate: Int { self == .hd ? 5_000_000 : self == .full ? 12_000_000 : 22_000_000 }
  var startBitrate: Int { self == .hd ? 2_500_000 : self == .full ? 6_000_000 : 10_000_000 }
  var width: Int { rawValue * 16 / 9 }
}
final class Screen: NSObject, SCStreamOutput, SCStreamDelegate {
  let source: RTCVideoSource
  let capturer: RTCVideoCapturer
  var stream: SCStream?
  var onStop: (() -> Void)?
  let queue = DispatchQueue(label: "SwiftLink.screen", qos: .userInteractive)
  init(_ factory: RTCPeerConnectionFactory) {
    source = factory.videoSource(forScreenCast: true)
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
    try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
    try await stream.startCapture()
    if Task.isCancelled {
      try? await stream.stopCapture()
      throw CancellationError()
    }
  }
  @MainActor func stop() {
    stream?.stopCapture(completionHandler: nil)
    stream = nil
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
    send(image)
  }
  func send(_ image: CVPixelBuffer) {
    let frame = RTCVideoFrame(
      buffer: RTCCVPixelBuffer(pixelBuffer: image), rotation: ._0,
      timeStampNs: Int64(DispatchTime.now().uptimeNanoseconds))
    source.capturer(capturer, didCapture: frame)
  }
}
