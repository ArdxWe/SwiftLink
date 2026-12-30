import AppKit
import SwiftUI
import WebRTC

@main struct Entry {
  @MainActor static func main() {
    if CommandLine.arguments.contains("--smoke") {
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
      .frame(minWidth: 700, minHeight: 460)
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
    .defaultSize(width: 820, height: 520)
    .commands {
      CommandMenu("Session") {
        if let session = permissions.session { DisconnectButton(session: session) }
      }
    }
  }
}

private struct DisconnectButton: View {
  @ObservedObject var session: Session
  var body: some View {
    Button("Disconnect") { session.end() }
      .keyboardShortcut(".", modifiers: [.command, .shift])
      .disabled(session.phase == .home)
  }
}

struct MainView: View {
  @ObservedObject var s: Session
  @State private var copied = false

  private func startCode(host: Bool) {
    s.startCloud(host: host, profile: .standard)
  }

  var body: some View {
    Group {
      if s.phase == .home {
        Welcome(s: s, start: startCode)
      } else {
        sessionView
      }
    }
  }

  private var sessionView: some View {
    VStack(spacing: 0) {
      HStack(spacing: 10) {
        BrandMark(size: 24)
        Text("SwiftLink").font(.system(size: 15, weight: .semibold, design: .rounded))
        Spacer()
        if !s.stats.isEmpty {
          Text(s.stats)
            .help(s.peer?.details.isEmpty == false ? s.peer?.details ?? s.stats : s.stats)
            .font(.caption.monospacedDigit())
            .foregroundStyle(.secondary)
            .lineLimit(1)
            .minimumScaleFactor(0.8)
        }
        if s.phase == .watching || s.phase == .sharing {
          BindAction(s: s)
        }
        if s.phase == .watching {
          Button {
            NSApp.keyWindow?.toggleFullScreen(nil)
          } label: {
            Image(systemName: "arrow.up.left.and.arrow.down.right")
          }
          .help("Fullscreen")
        }
        if s.phase != .home {
          Button(s.phase == .verify && s.host ? "Decline" : "Disconnect", role: .destructive) {
            s.end()
          }
          .buttonStyle(.borderedProminent)
          .tint(.red)
        }
      }
      .padding(.horizontal, 20)
      .padding(.vertical, 11)
      Divider()

      if let name = s.bindFrom, !s.bindSent, s.linkedName == nil {
        HStack(spacing: 8) {
          Image(systemName: "link.badge.plus").foregroundStyle(.blue)
          Text("\(name) wants to pair for LAN reconnect.")
        }
        .font(.callout)
        .padding(.vertical, 8)
      }

      if s.phase == .watching {
        Desktop(session: s).frame(maxWidth: .infinity, maxHeight: .infinity)
      } else {
        Spacer()
        content.padding(28).frame(maxWidth: 540)
        Spacer()
      }

      Divider()
      HStack(spacing: 8) {
        Circle()
          .fill(s.phase == .sharing ? Color.red : s.stats.isEmpty ? Color.secondary : Color.green)
          .frame(width: 7, height: 7)
        Text(s.status)
          .font(.system(size: 12.5))
          .lineLimit(1)
          .textSelection(.enabled)
        Spacer()
        if s.phase != .home {
          Text("⇧⌘.")
            .font(.caption.monospaced())
            .foregroundStyle(.tertiary)
        }
      }
      .padding(.horizontal, 20)
      .padding(.vertical, 9)
    }
    .background(LinkBackground())
  }

  private func panel<Content: View>(
    _ title: String, _ icon: String, tint: Color = .blue,
    @ViewBuilder _ content: () -> Content
  ) -> some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack(spacing: 12) {
        ZStack {
          RoundedRectangle(cornerRadius: 11, style: .continuous)
            .fill(tint.opacity(0.12))
          Image(systemName: icon)
            .font(.system(size: 18, weight: .medium))
            .foregroundStyle(tint)
        }
        .frame(width: 38, height: 38)
        Text(title).font(.system(size: 19, weight: .semibold))
      }
      content()
    }
    .frame(maxWidth: .infinity, alignment: .leading)
    .padding(24)
    .modifier(LinkSurface())
  }

  @ViewBuilder var controlSetup: some View {
    if !s.singleScreen {
      Text("Remote control requires a single display.")
        .font(.callout).foregroundStyle(.secondary)
    } else if !s.hasAccess {
      HStack {
        Text("Accessibility permission required for input.")
          .font(.callout).foregroundStyle(.secondary)
        Spacer()
        Button("Open Settings") { s.requestAccess() }
          .buttonStyle(.borderedProminent)
      }
    }
  }

  @ViewBuilder var content: some View {
    switch s.phase {
    case .watching, .home: EmptyView()
    case .preparing:
      if let value = s.gathering {
        panel(s.host ? "Preparing Session" : "Connecting", "network") {
          ProgressView(value: value)
        }
      } else {
        panel(s.status, "arrow.triangle.2.circlepath") {
          ProgressView().controlSize(.small)
        }
      }
    case .invitation:
      if let code = s.cloudCode {
        panel("Pairing Code", "number") {
          HStack(spacing: 16) {
            Text(code)
              .font(.system(size: 38, weight: .semibold, design: .monospaced))
              .tracking(6)
              .textSelection(.enabled)
            Spacer()
            Button {
              NSPasteboard.general.clearContents()
              NSPasteboard.general.setString(code, forType: .string)
              copied = true
              DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { copied = false }
            } label: {
              Label(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc")
            }
            .controlSize(.regular)
          }
          Text("One-time · Expires in 3 min")
            .font(.callout)
            .foregroundStyle(.secondary)
        }
      }
    case .verify:
      panel(
        s.linkedName ?? "Verify PIN",
        "checkmark.shield",
        tint: .indigo
      ) {
        if s.linkedName == nil {
          Text(s.pin)
            .font(.system(size: 36, weight: .semibold, design: .monospaced))
            .tracking(6)
          Text("Confirm both screens show the same PIN.")
            .font(.callout).foregroundStyle(.secondary)
        } else {
          Text("Trusted LAN device.")
            .font(.callout).foregroundStyle(.secondary)
        }
        if s.host {
          if !s.canControl { controlSetup }
          HStack(spacing: 10) {
            if s.canControl {
              Button("Allow Control") { s.allow(control: true) }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
            }
            Button("View Only") { s.allow(control: false) }
              .controlSize(.large)
          }
        } else {
          Text("Waiting for host approval…")
            .font(.callout).foregroundStyle(.secondary)
        }
      }
    case .sharing:
      panel(
        s.control ? "Sharing · Control Active" : "Sharing · View Only",
        "display",
        tint: .red
      ) {
        if !s.control { controlSetup }
        HStack(spacing: 10) {
          if s.control {
            Button("Revoke Control") { s.setControl(false) }
              .controlSize(.large)
          } else if s.canControl {
            Button("Allow Control") { s.setControl(true) }
              .buttonStyle(.borderedProminent)
              .controlSize(.large)
              .disabled(!s.canSwitch)
          }
          Button("Stop Sharing", role: .destructive) { s.end() }
            .buttonStyle(.borderedProminent)
            .tint(.red)
            .controlSize(.large)
        }
      }
    }
  }
}
