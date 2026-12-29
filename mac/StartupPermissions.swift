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
      Label("准备连接", systemImage: "lock.shield.fill").font(.title.bold()).symbolRenderingMode(
        .hierarchical
      ).foregroundStyle(.blue)
      Text("两台 Mac 都需要以下权限。检查通过后自动进入首页，每次共享仍需你确认。").foregroundStyle(.secondary)
      row("屏幕录制", "共享这台 Mac 的主屏幕", permissions.capture) {
        if !permissions.desktop.requestCapture() { openSettings("ScreenCapture") }
        permissions.refresh()
      }
      row("辅助功能", "允许对方在你确认后操作键盘和鼠标", permissions.control) {
        permissions.desktop.requestControlAccess()
      }
      if #available(macOS 15, *) {
        row(
          "本地网络",
          permissions.network
            ? "发现并直连局域网设备" : permissions.checking ? "正在检查局域网发现，请允许系统请求" : "未通过检查，请确认权限和网络连接",
          permissions.network
        ) {
          openSettings("LocalNetwork")
        }
      }
      Divider()
      Text("请在「系统设置 → 隐私与安全性」中开启当前运行的 SwiftLink。若权限未生效，请退出并重新打开应用。")
        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
      HStack {
        Button("退出") { NSApp.terminate(nil) }
        Spacer()
        Button("重新检查") { permissions.refresh() }.buttonStyle(.borderedProminent)
      }
    }.frame(maxWidth: 540).padding(30).modifier(LinkSurface())
      .frame(maxWidth: .infinity, maxHeight: .infinity).background(LinkBackground())
  }

  private func row(_ title: String, _ detail: String, _ granted: Bool, action: @escaping () -> Void)
    -> some View
  {
    HStack(spacing: 14) {
      Image(systemName: granted ? "checkmark.circle.fill" : "circle")
        .foregroundStyle(granted ? Color.green : .secondary).font(.title2)
      VStack(alignment: .leading, spacing: 4) {
        Text(title).font(.headline)
        Text(detail).foregroundStyle(.secondary)
      }
      Spacer()
      if granted {
        Text("已开启").foregroundStyle(.green)
      } else {
        Button("前往设置", action: action).buttonStyle(.borderedProminent).accessibilityLabel(
          "开启" + title)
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
