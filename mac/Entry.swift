import AppKit
import SwiftUI
import WebRTC

@main struct Entry {
  @MainActor static func main() {
    if CommandLine.arguments.contains("--smoke") {
      setenv("SWIFTLINK_STUN", "", 1)
      setenv("SWIFTLINK_SIGNALING", "", 1)
      let app = NSApplication.shared
      app.setActivationPolicy(.prohibited)
      Task { @MainActor in
        do {
          try await smoke(CommandLine.arguments.contains("--2k") ? .wide : .full)
          exit(0)
        } catch {
          print("FAIL", error)
          exit(1)
        }
      }
      app.run()
      return
    }
    DesktopApp.main()
  }
}

struct DesktopApp: App {
  @StateObject private var permissions = StartupPermissions()
  var body: some Scene {
    Window("SwiftLink", id: "main") {
      ZStack {
        if let session = permissions.session {
          MainView(s: session)
        } else {
          PermissionView(permissions: permissions)
        }
      }
      .frame(minWidth: 710, minHeight: 480)
      .onAppear {
        NSApp.activate(ignoringOtherApps: true)
        permissions.start()
      }
      .onReceive(
        NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)
      ) { _ in permissions.refresh() }
      .onDisappear { permissions.stop() }
      .onReceive(
        NotificationCenter.default.publisher(for: NSApplication.willTerminateNotification)
      ) { _ in permissions.stop() }
    }
    .defaultSize(width: 860, height: 560)
    .commands {
      CommandMenu("远程桌面") {
        if let session = permissions.session { DisconnectButton(session: session) }
      }
    }
  }
}

private struct DisconnectButton: View {
  @ObservedObject var session: Session
  var body: some View {
    Button("断开连接") { session.end() }.keyboardShortcut(".", modifiers: [.command, .shift])
      .disabled(session.phase == .home)
  }
}

struct MainView: View {
  @ObservedObject var s: Session
  @State private var copied = false
  private enum Options: String, Identifiable {
    case cloud, manual, network
    var id: String { rawValue }
  }
  @State private var options: Options?
  @AppStorage("localOnly") private var localOnly = false
  @State private var invitation = ""
  private var useCloud: Bool { !localOnly }
  private func startCode(host: Bool) {
    if !localOnly {
      s.startCloud(host: host, profile: .standard)
    } else {
      s.startNearby(host: host)
    }
  }
  private var settings: some View {
    Menu {
      Picker("共享画质", selection: $s.mode) {
        ForEach(Mode.allCases, id: \.rawValue) { mode in
          Text("\(mode.rawValue)p · \(mode.fps) fps").tag(mode)
        }
      }
      Button("跨网设置…") { options = .cloud }
      Divider()
      Button("手动邀请…") {
        invitation = ""
        options = .manual
      }
      Button("邀请设置…") { options = .network }
    } label: {
      Image(systemName: "gearshape").font(.title3)
    }.menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize().help("连接设置")
      .accessibilityLabel("连接设置")
  }
  @ViewBuilder private func sheet(_ item: Options) -> some View {
    switch item {
    case .cloud: CloudSettings()
    case .network: NetworkSettings()
    case .manual:
      VStack(alignment: .leading, spacing: 16) {
        Text("手动邀请").font(.title2.bold())
        Button("创建邀请") {
          options = nil
          s.start(host: true)
        }
        Divider()
        TextField("粘贴完整邀请 SL1.…", text: $invitation).textFieldStyle(.roundedBorder)
        HStack {
          Button("取消") { options = nil }.keyboardShortcut(.cancelAction)
          Spacer()
          Button("连接") {
            s.text = invitation
            options = nil
            s.start(host: false)
          }
          .disabled(invitation.isEmpty).keyboardShortcut(.defaultAction)
        }
      }.frame(width: 400).padding(24)
    }
  }
  var body: some View {
    Group {
      if s.phase == .home {
        Welcome(s: s, cloud: useCloud, settings: settings, start: startCode)
      } else {
        sessionView
      }
    }
    .sheet(item: $options, onDismiss: { invitation = "" }) { sheet($0) }
    .onChange(of: s.phase) { _, next in if next != .home { options = nil } }
    .onChange(of: s.exported) { _, _ in copied = false }
  }
  private var sessionView: some View {
    VStack(spacing: 0) {
      HStack(spacing: 10) {
        Image(systemName: "bolt.horizontal.circle.fill").foregroundStyle(.blue).font(.title2)
        Text("SwiftLink").font(.headline)
        Spacer()
        if !s.stats.isEmpty {
          Text(s.stats).font(.caption.monospacedDigit()).foregroundStyle(.secondary).lineLimit(1)
            .minimumScaleFactor(0.8)
        }
        if s.phase == .watching || s.phase == .sharing {
          BindAction(s: s)
        }
        if s.phase == .watching {
          Button("全屏") { NSApp.keyWindow?.toggleFullScreen(nil) }
        }
        if s.phase != .home {
          Button(s.phase == .verify && s.host ? "拒绝" : "断开", role: .destructive) { s.end() }
            .buttonStyle(.borderedProminent).tint(.red)
        }
      }.padding(.horizontal, 20).padding(.vertical, 12)
      Divider()
      if let name = s.bindFrom, !s.bindSent, s.linkedName == nil {
        Text("「" + name + "」请求绑定。双方同意后可一键重连，每次共享仍由本机确认。").font(.callout).padding(10)
      }
      if s.phase == .watching {
        Desktop(session: s).frame(maxWidth: .infinity, maxHeight: .infinity)
      } else {
        Spacer()
        content.padding(28).frame(maxWidth: 900)
        Spacer()
      }
      Divider()
      HStack {
        Circle().fill(s.phase == .sharing ? .red : s.stats.isEmpty ? Color.secondary : .green)
          .frame(width: 8, height: 8)
        Text(s.status).lineLimit(2).textSelection(.enabled)
        Spacer()
        if s.phase != .home { Text("⇧⌘. 断开").foregroundStyle(.secondary) }
      }.font(.callout).padding(.horizontal, 20).padding(.vertical, 10)
    }
    .background(LinkBackground())
  }
  func pasteField(_ name: String) -> some View {
    HStack {
      TextField(name, text: $s.text).textFieldStyle(.roundedBorder)
      Button("粘贴") { s.text = NSPasteboard.general.string(forType: .string) ?? "" }
    }
  }
  func panel<Content: View>(_ name: String, _ icon: String, @ViewBuilder _ content: () -> Content)
    -> some View
  {
    VStack(alignment: .leading, spacing: 18) {
      Image(systemName: icon).font(.system(size: 28, weight: .medium)).foregroundStyle(.blue)
      Text(name).font(.title2.bold())
      content()
    }.frame(maxWidth: .infinity, alignment: .leading).padding(24)
      .modifier(LinkSurface())
  }
  @ViewBuilder var controlSetup: some View {
    if !s.singleScreen {
      Text("键鼠控制需要单显示器。请只保留主屏，应用会自动重新检查。")
    } else if !s.hasAccess {
      Text("这台 Mac 尚未允许键鼠操作。请在「辅助功能」中开启正在运行的 SwiftLink，再返回这里。")
      Button("打开辅助功能设置") { s.requestAccess() }.buttonStyle(.borderedProminent)
    }
  }
  @ViewBuilder var content: some View {
    switch s.phase {
    case .watching: EmptyView()
    case .home: EmptyView()
    case .preparing:
      if let value = s.gathering {
        panel(s.host ? "正在创建邀请" : "正在生成应答", "network") {
          ProgressView(value: value)
          Text(
            s.linkedName == nil && s.nearbyCode == nil && s.cloud == nil
              ? "正在查找直连地址，最多等待 6 秒。完成后即可复制\(s.host ? "邀请" : "应答")。" : "正在自动交换连接信息，无需复制邀请。")
        }
      } else {
        ProgressView(s.status)
      }
    case .invitation, .answer:
      if let code = s.cloudCode {
        panel("连接码", "cloud") {
          Text(code).font(.system(size: 40, weight: .semibold, design: .monospaced)).tracking(6)
            .textSelection(.enabled)
          Text("请在另一台运行新版 SwiftLink 的电脑 上输入此码。仅限一次，3 分钟内有效。共享前请核对校验码。")
        }
      } else if let code = s.nearbyCode {
        panel("连接码", "network") {
          Text(code).font(.system(size: 40, weight: .semibold, design: .monospaced)).tracking(6)
            .textSelection(.enabled)
          Text("让对方输入此码，连接信息会自动交换。连接码在局域网内可见，请在共享前核对双方的校验码。")
        }
      } else {
        panel(s.host ? "发出邀请" : "将应答发回共享端", "paperplane") {
          if !s.exported.isEmpty {
            Text("请通过私密渠道发送。配对信息包含临时连接凭据。")
            Button(copied ? "已复制" : s.host ? "复制邀请" : "复制应答") {
              let board = NSPasteboard.general
              board.clearContents()
              copied = board.setString(s.exported, forType: .string)
            }.controlSize(.large).buttonStyle(.borderedProminent)
          }
          if s.host && !s.automatic {
            pasteField("粘贴对方的应答")
            Button("确认应答") { s.submit() }.disabled(s.text.isEmpty)
          } else {
            Text("等待对端连接…").foregroundStyle(.secondary)
          }
        }
      }
    case .verify:
      panel(
        s.linkedName.map { s.host ? "「" + $0 + "」请求连接" : "正在连接「" + $0 + "」" } ?? "请核对两端校验码",
        "lock.shield"
      ) {
        if s.linkedName == nil {
          Text(s.pin).font(.system(size: 36, weight: .semibold, design: .monospaced)).tracking(6)
          Text("请通过通话等可信渠道核对，号码不同请立即断开。")
        } else {
          Text("已验证绑定设备，本次共享仍需要确认。").foregroundStyle(.secondary)
        }
        if s.host {
          if s.canControl {
            Text("允许控制后，对方可以使用这台 Mac 的键盘和鼠标。你可随时收回控制。")
          } else {
            controlSetup
          }
          HStack {
            if s.canControl {
              Button(s.linkedName == nil ? "号码一致，允许控制并共享主屏" : "允许控制并共享主屏") {
                s.allow(control: true)
              }
              .buttonStyle(.borderedProminent).controlSize(.large)
            }
            Button(s.linkedName == nil ? "号码一致，仅共享主屏" : "仅共享主屏") { s.allow(control: false) }
              .controlSize(.large)
          }
        } else {
          Text("正在等待共享端授权。").foregroundStyle(.secondary)
        }
      }
    case .sharing:
      panel(s.status, "rectangle.inset.filled.and.person.filled") {
        if s.control {
          Text("对方可以使用这台 Mac 的键盘和鼠标。收回控制后仍会继续共享画面。")
        } else {
          controlSetup
          if s.canControl && !s.canSwitch {
            Text("若对方使用旧版，请在两端更新后重新连接，或在核对校验码时直接允许控制。")
          }
        }
        HStack {
          if s.control {
            Button("收回控制") { s.setControl(false) }.controlSize(.large)
          } else if s.canControl {
            Button("允许对方控制键盘和鼠标") { s.setControl(true) }
              .buttonStyle(.borderedProminent).controlSize(.large).disabled(!s.canSwitch)
          }
          Button("停止共享", role: .destructive) { s.end() }.buttonStyle(.borderedProminent).tint(.red)
            .controlSize(.large)
        }
      }
    }
  }
}
