import AppKit

// System access is deliberately separate from the network session. The smoke
// test substitutes a recording implementation and never posts system events.
@MainActor class LocalDesktop {
  var hasAccess: Bool { AXIsProcessTrusted() && CGPreflightPostEventAccess() }
  var singleScreen: Bool { NSScreen.screens.count == 1 }
  func requestControlAccess() {
    let options =
      [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
    _ = AXIsProcessTrustedWithOptions(options)
    if let url = URL(
      string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
    {
      NSWorkspace.shared.open(url)
    }
  }
  func requestCapture() -> Bool {
    CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess()
  }
  func start(_ screen: Screen, mode: Mode) async throws { try await screen.start(mode) }
  func grant() -> UInt64 { sl_grant() }
  func revoke(_ id: UInt64) { sl_end(id) }
  func send(_ id: UInt64, _ data: Data, move: Bool = false) -> Bool {
    data.withUnsafeBytes {
      sl_input(id, $0.bindMemory(to: UInt8.self).baseAddress, data.count, move)
    }
  }
}
