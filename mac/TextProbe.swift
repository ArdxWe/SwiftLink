import AppKit
import WebRTC

// Render real glyphs into the same NV12 luma plane used by the capture pipeline.
enum TextProbe {
  static let width = 512, height = 240

  static func draw(_ frames: [CVPixelBuffer]) throws -> [[UInt8]] {
    try frames.enumerated().map { index, pixel in
      CVPixelBufferLockBaseAddress(pixel, [])
      defer { CVPixelBufferUnlockBaseAddress(pixel, []) }
      let stride = CVPixelBufferGetBytesPerRowOfPlane(pixel, 0)
      guard let base = CVPixelBufferGetBaseAddressOfPlane(pixel, 0),
        let ctx = CGContext(
          data: base, width: width, height: height, bitsPerComponent: 8,
          bytesPerRow: stride, space: CGColorSpaceCreateDeviceGray(), bitmapInfo: 0)
      else { throw LinkError("Text probe allocation") }
      ctx.setFillColor(gray: 0.96, alpha: 1)
      ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
      let font = CTFontCreateWithName("Menlo" as CFString, 12, nil)
      ctx.setFillColor(gray: 0.1, alpha: 1)
      for row in -1...16 {
        let text = NSAttributedString(
          string: "let value = pixels[\(row + 20)]  // SwiftLink 0123456789 远程桌面 文字清晰度",
          attributes: [
            .font: font,
            NSAttributedString.Key(kCTForegroundColorFromContextAttributeName as String): true,
          ])
        ctx.textPosition = CGPoint(x: 4, y: row * 16 + index * 2)
        CTLineDraw(CTLineCreateWithAttributedString(text), ctx)
      }
      ctx.flush()
      return (0..<height).flatMap { y in
        Array(
          UnsafeBufferPointer(
            start: base.advanced(by: y * stride).assumingMemoryBound(to: UInt8.self), count: width))
      }
    }
  }

  static func luma(_ frame: RTCVideoFrame) -> [UInt8] {
    let buffer = frame.buffer.toI420()
    guard buffer.width >= width, buffer.height >= height else { return [] }
    return (0..<height).flatMap { y in
      Array(
        UnsafeBufferPointer(start: buffer.dataY.advanced(by: y * Int(buffer.strideY)), count: width)
      )
    }
  }

  static func psnr(_ sample: [UInt8], _ reference: [UInt8]) -> Double {
    guard sample.count == width * height, reference.count == sample.count else { return 0 }
    var error = 0
    for i in sample.indices {
      let d = Int(sample[i]) - Int(reference[i])
      error += d * d
    }
    return 10 * log10(255 * 255 * Double(sample.count) / Double(max(error, 1)))
  }
}
