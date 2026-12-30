#if SWIFTLINK_X264
  import CoreVideo
  import WebRTC

  final class MotionEncoder: NSObject, RTCVideoEncoder {
    private var output: RTCVideoEncoderCallback?
    private var encoder: OpaquePointer?
    private var index: Int64 = 0
    private var width: Int32 = 0
    private var height: Int32 = 0
    private var scaled: CVPixelBuffer?
    private var scratch = [UInt8]()
    let resolutionAlignment = 2
    let applyAlignmentToAllSimulcastLayers = false
    let supportsNativeHandle = true
    func implementationName() -> String { "x264 zerolatency" }
    func scalingSettings() -> RTCVideoEncoderQpThresholds? { nil }
    func setCallback(_ callback: RTCVideoEncoderCallback?) { output = callback }
    func startEncode(with settings: RTCVideoEncoderSettings, numberOfCores: Int32) -> Int {
      _ = release()
      var p = x264_param_t()
      guard x264_param_default_preset(&p, "superfast", "zerolatency") == 0 else { return -1 }
      p.i_width = Int32(settings.width)
      p.i_height = Int32(settings.height)
      p.i_csp = X264_CSP_NV12
      p.i_fps_num = max(1, settings.maxFramerate)
      p.i_fps_den = 1
      p.i_threads = 4
      p.i_keyint_max = 240
      p.b_repeat_headers = 1
      p.b_annexb = 1
      p.vui.b_fullrange = 1
      p.i_log_level = X264_LOG_ERROR
      p.rc.i_rc_method = X264_RC_ABR
      p.rc.i_bitrate = Int32(max(500, settings.startBitrate))
      p.rc.i_vbv_max_bitrate = p.rc.i_bitrate
      p.rc.i_vbv_buffer_size = p.rc.i_bitrate / 4
      guard x264_param_apply_profile(&p, "baseline") == 0 else { return -1 }
      width = p.i_width
      height = p.i_height
      encoder = sl_encoder(&p)
      index = 0
      return encoder == nil ? -1 : 0
    }
    deinit { if let encoder { x264_encoder_close(encoder) } }
    func release() -> Int {
      if let encoder { x264_encoder_close(encoder) }
      encoder = nil
      scaled = nil
      return 0
    }
    func setBitrate(_ bitrate: UInt32, framerate: UInt32) -> Int32 {
      guard let encoder, bitrate > 0 else { return 0 }
      var p = x264_param_t()
      x264_encoder_parameters(encoder, &p)
      p.rc.i_bitrate = Int32(bitrate)
      p.rc.i_vbv_max_bitrate = Int32(bitrate)
      p.rc.i_vbv_buffer_size = max(1, Int32(bitrate) / 4)
      return x264_encoder_reconfig(encoder, &p)
    }
    func encode(
      _ frame: RTCVideoFrame, codecSpecificInfo: RTCCodecSpecificInfo?,
      frameTypes: [NSNumber]
    ) -> Int {
      guard let encoder, let output, let cv = frame.buffer as? RTCCVPixelBuffer,
        let buffer = prepared(cv)
      else { return -1 }
      // x264 reads both planes synchronously using the dimensions supplied at open.
      guard CVPixelBufferGetPixelFormatType(buffer) == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
        CVPixelBufferGetPlaneCount(buffer) == 2,
        CVPixelBufferLockBaseAddress(buffer, .readOnly) == kCVReturnSuccess
      else { return -1 }
      defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }
      var pic = x264_picture_t()
      x264_picture_init(&pic)
      pic.i_pts = index
      index += 1
      pic.i_type =
        frameTypes.contains { $0.uintValue == RTCFrameType.videoFrameKey.rawValue }
        ? X264_TYPE_IDR : X264_TYPE_AUTO
      pic.img.i_csp = X264_CSP_NV12
      pic.img.i_plane = 2
      pic.img.plane.0 = CVPixelBufferGetBaseAddressOfPlane(buffer, 0)?.assumingMemoryBound(
        to: UInt8.self)
      pic.img.plane.1 = CVPixelBufferGetBaseAddressOfPlane(buffer, 1)?.assumingMemoryBound(
        to: UInt8.self)
      guard pic.img.plane.0 != nil, pic.img.plane.1 != nil else { return -1 }
      pic.img.i_stride.0 = Int32(CVPixelBufferGetBytesPerRowOfPlane(buffer, 0))
      pic.img.i_stride.1 = Int32(CVPixelBufferGetBytesPerRowOfPlane(buffer, 1))
      var result = x264_picture_t()
      var nals: UnsafeMutablePointer<x264_nal_t>?
      var count: Int32 = 0
      let bytes = x264_encoder_encode(encoder, &nals, &count, &pic, &result)
      guard bytes > 0, let nals else { return -1 }
      let image = RTCEncodedImage()
      // x264 owns the contiguous Annex B payload until the next encode call.
      image.buffer = Data(bytes: nals.pointee.p_payload, count: Int(bytes))
      image.encodedWidth = width
      image.encodedHeight = height
      image.timeStamp = UInt32(bitPattern: frame.timeStamp)
      image.captureTimeMs = frame.timeStampNs / 1_000_000
      image.frameType = result.b_keyframe != 0 ? .videoFrameKey : .videoFrameDelta
      image.qp = NSNumber(value: result.i_qpplus1 - 1)
      let info = RTCCodecSpecificInfoH264()
      info.packetizationMode = .nonInterleaved
      return output(image, info) ? 0 : -1
    }
    // Native-handle frames keep the source texture; crop and scale to the opened size.
    private func prepared(_ cv: RTCCVPixelBuffer) -> CVPixelBuffer? {
      let src = cv.pixelBuffer
      if !cv.requiresCropping(),
        CVPixelBufferGetWidth(src) == Int(width), CVPixelBufferGetHeight(src) == Int(height)
      {
        return src
      }
      if scaled == nil || CVPixelBufferGetWidth(scaled!) != Int(width)
        || CVPixelBufferGetHeight(scaled!) != Int(height)
      {
        var pixel: CVPixelBuffer?
        let attrs = [kCVPixelBufferIOSurfacePropertiesKey: [:] as [String: String]] as CFDictionary
        guard
          CVPixelBufferCreate(
            nil, Int(width), Int(height), kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, attrs,
            &pixel) == kCVReturnSuccess
        else { return nil }
        scaled = pixel
      }
      guard let scaled else { return nil }
      let needed = Int(cv.bufferSizeForCroppingAndScaling(toWidth: width, height: height))
      if scratch.count < needed { scratch = [UInt8](repeating: 0, count: needed) }
      let ok = scratch.withUnsafeMutableBufferPointer { tmp in
        cv.cropAndScale(to: scaled, withTempBuffer: needed == 0 ? nil : tmp.baseAddress)
      }
      return ok ? scaled : nil
    }
  }
#endif
