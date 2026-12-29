import SwiftUI

struct LinkBackground: View {
  var body: some View {
    LinearGradient(
      colors: [.blue.opacity(0.08), .clear, .indigo.opacity(0.07)],
      startPoint: .topLeading, endPoint: .bottomTrailing
    )
    .background(Color(nsColor: .windowBackgroundColor))
  }
}

struct LinkSurface: ViewModifier {
  func body(content: Content) -> some View {
    let shape = RoundedRectangle(cornerRadius: 24, style: .continuous)
    content
      .background(.background, in: shape)
      .overlay(shape.stroke(.primary.opacity(0.07)))
      .shadow(color: .black.opacity(0.06), radius: 18, y: 8)
  }
}

private struct Landscape: Shape {
  let foreground: Bool
  func path(in r: CGRect) -> Path {
    var p = Path()
    func point(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
      CGPoint(x: x * r.width, y: y * r.height)
    }
    p.move(to: point(0, foreground ? 0.84 : 0.42))
    p.addCurve(
      to: point(1, foreground ? 0.36 : 0.73),
      control1: point(0.44, foreground ? 0.86 : 0.43),
      control2: point(0.58, foreground ? 0.32 : 0.99))
    p.addLine(to: point(1, 1))
    p.addLine(to: point(0, 1))
    p.closeSubpath()
    return p
  }
}

private struct DisplayArt: View {
  let host: Bool
  var body: some View {
    let accent =
      host ? Color(red: 0.13, green: 0.35, blue: 0.87) : Color(red: 0.36, green: 0.22, blue: 0.81)
    let sky = host ? Color(red: 0.35, green: 0.83, blue: 1) : Color(red: 1, green: 0.69, blue: 0.68)
    ZStack {
      Ellipse().fill(accent.opacity(0.15)).frame(width: 110, height: 9).blur(radius: 5).offset(
        y: 42)
      Capsule().fill(.gray.gradient).frame(width: 36, height: 4).offset(y: 40)
      Rectangle().fill(.gray.gradient).frame(width: 16, height: 11).offset(y: 33)
      ZStack {
        LinearGradient(colors: [sky, accent], startPoint: .topLeading, endPoint: .bottomTrailing)
        Circle().fill(.white.opacity(0.85)).frame(width: 17, height: 17).offset(x: -22, y: -8)
        Landscape(foreground: false).fill(.white.opacity(0.32))
        Landscape(foreground: true).fill(accent.gradient)
      }
      .frame(width: 106, height: 64).clipShape(RoundedRectangle(cornerRadius: 6))
      .padding(4).background(Color(white: 0.17), in: RoundedRectangle(cornerRadius: 10))
      .shadow(color: accent.opacity(0.24), radius: 8, y: 4).offset(y: -7)
      Image(systemName: host ? "arrow.up" : "cursorarrow")
        .font(.system(size: 19, weight: .bold)).foregroundStyle(.white)
        .frame(width: 36, height: 36).background(accent.gradient, in: Circle())
        .overlay(Circle().stroke(.white, lineWidth: 2.5))
        .shadow(color: accent.opacity(0.3), radius: 4, y: 3).offset(x: 49, y: 21)
    }.frame(width: 150, height: 100).accessibilityHidden(true)
  }
}

private struct LinkButton: ButtonStyle {
  @Environment(\.isEnabled) private var enabled
  func makeBody(configuration: Configuration) -> some View {
    configuration.label.font(.system(size: 14, weight: .semibold))
      .foregroundStyle(enabled ? Color.white : Color.secondary)
      .frame(maxWidth: .infinity, minHeight: 40)
      .background(
        enabled ? Color(red: 0.12, green: 0.36, blue: 0.87) : Color.secondary.opacity(0.13),
        in: RoundedRectangle(cornerRadius: 11)
      )
      .contentShape(Rectangle()).opacity(configuration.isPressed ? 0.75 : 1)
  }
}

struct Welcome<Settings: View>: View {
  @ObservedObject var s: Session
  let cloud: Bool
  let settings: Settings
  let start: (Bool) -> Void
  @FocusState private var focused: Bool

  var body: some View {
    GeometryReader { area in
      ScrollView {
        VStack(spacing: 20) {
          HStack(spacing: 10) {
            Image(systemName: "link").font(.system(size: 17, weight: .bold))
              .foregroundStyle(.white).frame(width: 32, height: 32)
              .background(.blue.gradient, in: RoundedRectangle(cornerRadius: 10))
            Text("SwiftLink").font(.system(size: 23, weight: .bold, design: .rounded))
            Spacer()
            Label(cloud ? "跨网配对" : "仅限同一局域网", systemImage: cloud ? "cloud" : "wifi")
              .foregroundStyle(.secondary)
            Divider().frame(height: 16).padding(.horizontal, 4)
            settings
          }.padding(.horizontal, 4)
          HStack(spacing: 0) {
            side(host: true)
            Divider()
            side(host: false)
          }.fixedSize(horizontal: false, vertical: true).padding(.vertical, 34)
            .modifier(LinkSurface())
          HStack(spacing: 7) {
            Circle().fill(s.status.hasPrefix("就绪") ? Color.green : Color.secondary).frame(
              width: 7, height: 7)
            Text(s.status).textSelection(.enabled)
            Spacer()
            Label("每次共享都需本机确认", systemImage: "lock")
          }.font(.callout).foregroundStyle(.secondary).padding(.horizontal, 5)
          DeviceList(devices: s.directory, connect: s.connect)
        }.frame(maxWidth: 800).padding(.horizontal, 30).padding(.vertical, 24)
          .frame(maxWidth: .infinity, minHeight: area.size.height)
      }
    }.background(LinkBackground())
  }

  private func side(host: Bool) -> some View {
    VStack(spacing: 0) {
      DisplayArt(host: host)
      Text(host ? "共享这台 Mac" : "控制另一台电脑")
        .font(.system(size: 21, weight: .semibold)).padding(.top, 18)
      Text(host ? "将连接码发给对方，核对后开始共享" : "输入对方提供的 6 位连接码")
        .foregroundStyle(.secondary).padding(.top, 8)
      HStack(spacing: 10) {
        if host {
          Button {
            start(true)
          } label: {
            Label("生成连接码", systemImage: "plus")
          }
        } else {
          TextField("6 位连接码", text: $s.text)
            .textFieldStyle(.plain).focused($focused).multilineTextAlignment(.center)
            .font(.system(size: 15, weight: .medium, design: .monospaced))
            .frame(height: 40).background(
              .secondary.opacity(0.06), in: RoundedRectangle(cornerRadius: 11)
            )
            .overlay(
              RoundedRectangle(cornerRadius: 11).stroke(
                focused ? Color.blue : Color.secondary.opacity(0.25))
            )
            .contentShape(Rectangle()).onTapGesture { focused = true }
            .onSubmit { if s.validCode { start(false) } }
          Button {
            start(false)
          } label: {
            Label("连接", systemImage: "arrow.right")
          }
          .frame(width: 92).disabled(!s.validCode)
        }
      }.buttonStyle(LinkButton()).padding(.top, 26)
    }.frame(minWidth: 0, maxWidth: .infinity).padding(.horizontal, 32)
  }
}
