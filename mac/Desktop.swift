import SwiftUI
import WebRTC

struct Desktop: NSViewRepresentable {
  let session: Session
  func makeNSView(context: Context) -> RemoteView { RemoteView(session) }
  func updateNSView(_ view: RemoteView, context: Context) {}
  static func dismantleNSView(_ view: RemoteView, coordinator: ()) { view.detach() }
}

final class RemoteView: NSView, RTCVideoViewDelegate {
  let renderer = RTCMTLNSVideoView(frame: .zero)
  weak var session: Session?
  var track: RTCVideoTrack?
  var size = CGSize.zero
  var seq = 0
  var lastMoveTime: CFTimeInterval = 0
  var pendingMove: (x: Double, y: Double)?
  var moveFlush: DispatchWorkItem?
  var area: NSTrackingArea?
  var keys = Set<UInt16>()
  var observer: NSObjectProtocol?
  override var acceptsFirstResponder: Bool { true }
  override var isFlipped: Bool { true }
  init(_ session: Session) {
    self.session = session
    super.init(frame: .zero)
    wantsLayer = true
    layer?.backgroundColor = NSColor.black.cgColor
    renderer.delegate = self
    addSubview(renderer)
    track = session.peer?.video
    track?.add(renderer)
    observer = NotificationCenter.default.addObserver(
      forName: NSWindow.didResignKeyNotification, object: nil, queue: .main
    ) { [weak self] _ in
      DispatchQueue.main.async { self?.reset() }
    }
  }
  required init?(coder: NSCoder) { nil }
  func detach() {
    cancelPendingMove()
    if let observer { NotificationCenter.default.removeObserver(observer) }
    track?.remove(renderer)
    track = nil
  }
  private func cancelPendingMove() {
    moveFlush?.cancel()
    moveFlush = nil
    pendingMove = nil
  }
  private func flushMove(_ x: Double, _ y: Double, at now: CFTimeInterval) {
    lastMoveTime = now
    seq += 1
    session?.input(["kind": "move", "seq": seq, "x": x, "y": y])
  }
  private func flushPendingMove() {
    guard let pos = pendingMove else { return }
    cancelPendingMove()
    flushMove(pos.x, pos.y, at: CACurrentMediaTime())
  }
  nonisolated func videoView(_ videoView: RTCVideoRenderer, didChangeVideoSize size: CGSize) {
    DispatchQueue.main.async { [weak self] in
      self?.size = size
      self?.needsLayout = true
    }
  }
  override func layout() {
    super.layout()
    guard size.width > 0, size.height > 0 else {
      renderer.frame = bounds
      return
    }
    let scale = min(bounds.width / size.width, bounds.height / size.height)
    let w = size.width * scale
    let h = size.height * scale
    renderer.frame = CGRect(
      x: (bounds.width - w) / 2, y: (bounds.height - h) / 2, width: w, height: h)
  }
  override func hitTest(_ point: NSPoint) -> NSView? { super.hitTest(point) == nil ? nil : self }
  override func updateTrackingAreas() {
    super.updateTrackingAreas()
    if let area { removeTrackingArea(area) }
    let tracking = NSTrackingArea(
      rect: .zero, options: [.inVisibleRect, .mouseMoved, .activeInKeyWindow], owner: self)
    addTrackingArea(tracking)
    area = tracking
  }
  private func pointer(_ e: NSEvent, _ down: Bool? = nil) {
    let p = convert(e.locationInWindow, from: nil)
    let r = renderer.frame
    guard r.contains(p), size.width > 0 else {
      if down == false { reset() }
      return
    }
    let x = Double((p.x - r.minX) / r.width)
    let y = Double((p.y - r.minY) / r.height)
    if let down {
      cancelPendingMove()
      if down { window?.makeFirstResponder(self) }
      seq += 1
      let btn = e.buttonNumber == 1 ? 2 : e.buttonNumber == 2 ? 1 : 0
      session?.input(["kind": "button", "seq": seq, "x": x, "y": y, "button": btn, "down": down])
      return
    }
    // Coalesce high-polling-rate pointer moves to ~120 Hz while guaranteeing final position delivery.
    let now = CACurrentMediaTime()
    let minInterval = 0.008
    if now - lastMoveTime >= minInterval {
      cancelPendingMove()
      flushMove(x, y, at: now)
    } else {
      pendingMove = (x, y)
      if moveFlush == nil {
        let delay = max(0.001, minInterval - (now - lastMoveTime))
        let item = DispatchWorkItem { [weak self] in
          guard let self, let pos = self.pendingMove else { return }
          self.pendingMove = nil
          self.moveFlush = nil
          self.flushMove(pos.x, pos.y, at: CACurrentMediaTime())
        }
        moveFlush = item
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: item)
      }
    }
  }
  override func mouseDown(with e: NSEvent) { pointer(e, true) }
  override func mouseUp(with e: NSEvent) { pointer(e, false) }
  override func rightMouseDown(with e: NSEvent) { pointer(e, true) }
  override func rightMouseUp(with e: NSEvent) { pointer(e, false) }
  override func otherMouseDown(with e: NSEvent) { if e.buttonNumber == 2 { pointer(e, true) } }
  override func otherMouseUp(with e: NSEvent) { if e.buttonNumber == 2 { pointer(e, false) } }
  override func mouseMoved(with e: NSEvent) { if window?.firstResponder === self { pointer(e) } }
  override func mouseDragged(with e: NSEvent) { pointer(e) }
  override func rightMouseDragged(with e: NSEvent) { pointer(e) }
  override func otherMouseDragged(with e: NSEvent) { pointer(e) }
  override func scrollWheel(with e: NSEvent) {
    guard renderer.frame.contains(convert(e.locationInWindow, from: nil)), e.scrollingDeltaY != 0
    else { return }
    flushPendingMove()
    session?.input(["kind": "scroll", "delta": e.scrollingDeltaY > 0 ? 1 : -1])
  }
  private static let codes: [UInt16: String] = {
    var table: [UInt16: String] = [
      36: "Enter", 49: "Space", 48: "Tab", 51: "Backspace", 117: "Delete", 123: "ArrowLeft",
      124: "ArrowRight", 125: "ArrowDown", 126: "ArrowUp", 56: "ShiftLeft", 60: "ShiftRight",
      59: "ControlLeft", 62: "ControlRight", 58: "AltLeft", 61: "AltRight", 55: "MetaLeft",
      54: "MetaRight", 27: "Minus", 24: "Equal", 43: "Comma", 47: "Period", 44: "Slash",
      41: "Semicolon", 39: "Quote", 33: "BracketLeft", 30: "BracketRight", 42: "Backslash",
      50: "Backquote",
    ]
    for (k, c) in zip(
      [
        0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16,
        6,
      ], "ABCDEFGHIJKLMNOPQRSTUVWXYZ")
    { table[UInt16(k)] = "Key" + String(c) }
    for (k, c) in zip([29, 18, 19, 20, 21, 23, 22, 26, 28, 25], "0123456789") {
      table[UInt16(k)] = "Digit" + String(c)
    }
    return table
  }()
  private func key(_ e: NSEvent, _ down: Bool) {
    guard let name = Self.codes[e.keyCode] else { return }
    flushPendingMove()
    if down { keys.insert(e.keyCode) } else { keys.remove(e.keyCode) }
    session?.input(["kind": "key", "code": name, "down": down])
  }
  override func keyDown(with e: NSEvent) {
    if e.keyCode == 53 {
      window?.makeFirstResponder(nil)
      return
    }
    if !e.isARepeat { key(e, true) }
  }
  override func keyUp(with e: NSEvent) { key(e, false) }
  override func flagsChanged(with e: NSEvent) { key(e, !keys.contains(e.keyCode)) }
  func reset() {
    cancelPendingMove()
    keys.removeAll()
    session?.input(["kind": "reset"])
  }
  override func resignFirstResponder() -> Bool {
    reset()
    return super.resignFirstResponder()
  }
}
