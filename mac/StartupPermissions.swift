import Network
import SwiftUI

@MainActor final class StartupPermissions: ObservableObject {
  @Published private(set) var session: Session?
  @Published private(set) var capture = false
  @Published private(set) var control = false
  @Published private(set) var network = false
  @Published private(set) var checking = false
  let desktop = LocalDesktop()
  private var timer: Timer?
  private var listener: NWListener?
  private var browser: NWBrowser?

  func start() {
    guard timer == nil else { return }
    timer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
      Task { @MainActor in self?.refresh(retryNetwork: false) }
    }
    refresh()
  }

  func refresh(retryNetwork: Bool = true) {
    guard timer != nil else { return }
    let screen = CGPreflightScreenCaptureAccess()
    let input = desktop.hasAccess
    if capture != screen { capture = screen }
    if control != input { control = input }
    if #available(macOS 15, *) {
      if retryNetwork && !network && !checking { checkNetwork() }
    } else if !network {
      network = true
    }
    reconcile()
  }

  private func reconcile() {
    if capture && control && network {
      if session == nil { session = Session(desktop: desktop) }
    } else if let session {
      session.end()
      session.directory.stop()
      self.session = nil
    }
  }

  func stop() {
    timer?.invalidate()
    timer = nil
    finishProbe(false)
  }

  // Verify Bonjour without requiring a paired device or accepting connections.
  private func checkNetwork() {
    let name = "check-" + UUID().uuidString
    let type = "_swiftlink._tcp"
    guard let server = try? NWListener(using: .tcp) else { return }
    let search = NWBrowser(for: .bonjour(type: type, domain: "local."), using: .tcp)
    listener = server
    browser = search
    checking = true
    server.service = NWListener.Service(name: name, type: type)
    server.newConnectionHandler = { $0.cancel() }
    search.stateUpdateHandler = { [weak self, weak search] state in
      switch state {
      case .waiting, .failed:
        Task { @MainActor in
          guard let search, self?.browser === search else { return }
          self?.finishProbe(false)
        }
      default: break
      }
    }
    search.browseResultsChangedHandler = { [weak self, weak search] results, _ in
      guard
        results.contains(where: {
          if case .service(let found, _, _, _) = $0.endpoint { return found == name }
          return false
        })
      else { return }
      Task { @MainActor in
        guard let search, self?.browser === search else { return }
        self?.finishProbe(true)
      }
    }
    server.start(queue: .main)
    search.start(queue: .main)
    DispatchQueue.main.asyncAfter(deadline: .now() + 6) { [weak self, weak search] in
      guard let search, self?.browser === search, self?.checking == true else { return }
      self?.finishProbe(false)
    }
  }

  private func finishProbe(_ granted: Bool) {
    listener?.cancel()
    listener = nil
    if !granted {
      browser?.cancel()
      browser = nil
    }
    checking = false
    network = granted
    reconcile()
  }
}

struct PermissionView: View {
  @ObservedObject var permissions: StartupPermissions
  var body: some View {
    VStack(alignment: .leading, spacing: 18) {
      HStack(spacing: 12) {
        BrandMark(size: 30)
        VStack(alignment: .leading, spacing: 2) {
          Text("Permissions").font(.system(size: 19, weight: .semibold))
          Text("Required to share and control your Mac.").font(.callout).foregroundStyle(.secondary)
        }
      }
      VStack(spacing: 14) {
        row("Screen Recording", "Capture display", "display", permissions.capture) {
          if !permissions.desktop.requestCapture() { openSettings("ScreenCapture") }
          permissions.refresh()
        }
        row("Accessibility", "Remote keyboard & mouse", "cursorarrow.click", permissions.control) {
          permissions.desktop.requestControlAccess()
        }
        if #available(macOS 15, *) {
          row(
            "Local Network",
            permissions.network ? "LAN discovery" : permissions.checking ? "Checking…" : "Allow in System Settings",
            "wifi",
            permissions.network
          ) {
            openSettings("LocalNetwork")
          }
        }
      }
      Divider()
      HStack {
        Button("Quit") { NSApp.terminate(nil) }
        Spacer()
        Button("Recheck") { permissions.refresh() }.buttonStyle(.borderedProminent)
      }
    }
    .frame(maxWidth: 460)
    .padding(26)
    .modifier(LinkSurface())
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .background(LinkBackground())
  }

  private func row(
    _ title: String, _ detail: String, _ icon: String, _ granted: Bool,
    action: @escaping () -> Void
  ) -> some View {
    HStack(spacing: 12) {
      ZStack {
        RoundedRectangle(cornerRadius: 9, style: .continuous)
          .fill((granted ? Color.green : Color.secondary).opacity(0.12))
        Image(systemName: granted ? "checkmark" : icon)
          .font(.system(size: 14, weight: .semibold))
          .foregroundStyle(granted ? Color.green : .secondary)
      }
      .frame(width: 34, height: 34)
      VStack(alignment: .leading, spacing: 2) {
        Text(title).font(.system(size: 14, weight: .medium))
        Text(detail).font(.caption).foregroundStyle(.secondary)
      }
      Spacer()
      if granted {
        Text("Allowed").font(.caption.weight(.medium)).foregroundStyle(.green)
      } else {
        Button("Allow", action: action).buttonStyle(.borderedProminent).controlSize(.small)
      }
    }
  }

  private func openSettings(_ pane: String) {
    if let url = URL(
      string: "x-apple.systempreferences:com.apple.preference.security?Privacy_" + pane)
    {
      NSWorkspace.shared.open(url)
    }
  }
}
