import SwiftUI

struct LinkBackground: View {
  var body: some View {
    ZStack {
      Color(nsColor: .windowBackgroundColor)
      RadialGradient(
        colors: [Color.accentColor.opacity(0.06), .clear],
        center: .topLeading, startRadius: 20, endRadius: 520
      )
      RadialGradient(
        colors: [Color.indigo.opacity(0.05), .clear],
        center: .bottomTrailing, startRadius: 20, endRadius: 480
      )
    }
    .ignoresSafeArea()
  }
}

struct LinkSurface: ViewModifier {
  var radius: CGFloat = 20
  func body(content: Content) -> some View {
    let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
    content
      .background(.background, in: shape)
      .overlay(shape.stroke(.primary.opacity(0.08), lineWidth: 1))
      .shadow(color: .black.opacity(0.05), radius: 20, y: 10)
  }
}

struct BrandMark: View {
  var size: CGFloat = 28
  private static let markImage: NSImage? =
    Bundle.main.url(forResource: "SwiftLink-mark", withExtension: "png")
    .flatMap(NSImage.init(contentsOf:))

  var body: some View {
    if let img = Self.markImage {
      Image(nsImage: img)
        .resizable()
        .interpolation(.high)
        .antialiased(true)
        .frame(width: size, height: size)
        .shadow(color: .black.opacity(0.10), radius: 3, y: 1)
    } else {
      let radius = size * 0.24
      ZStack {
        RoundedRectangle(cornerRadius: radius, style: .continuous)
          .fill(Color.white)
          .overlay(
            RoundedRectangle(cornerRadius: radius, style: .continuous)
              .stroke(.black.opacity(0.10), lineWidth: 1)
          )
          .shadow(color: .black.opacity(0.10), radius: 3, y: 1)
        BrandGlyph()
          .stroke(
            Color(red: 0.15, green: 0.39, blue: 0.92),
            style: StrokeStyle(lineWidth: max(1.6, size * 0.075), lineCap: .round, lineJoin: .round)
          )
          .padding(size * 0.20)
      }
      .frame(width: size, height: size)
    }
  }
}

private struct BrandGlyph: Shape {
  func path(in r: CGRect) -> Path {
    var p = Path()
    let w = r.width, h = r.height
    p.addRoundedRect(
      in: CGRect(x: w * 0.04, y: h * 0.10, width: w * 0.62, height: h * 0.48),
      cornerSize: CGSize(width: w * 0.12, height: w * 0.12))
    p.addRoundedRect(
      in: CGRect(x: w * 0.34, y: h * 0.42, width: w * 0.62, height: h * 0.48),
      cornerSize: CGSize(width: w * 0.12, height: w * 0.12))
    return p
  }
}

private struct ActionMedallion: View {
  let host: Bool
  var body: some View {
    let accent =
      host ? Color(red: 0.14, green: 0.39, blue: 0.94) : Color(red: 0.42, green: 0.27, blue: 0.88)
    let secondary =
      host ? Color(red: 0.06, green: 0.62, blue: 0.88) : Color(red: 0.62, green: 0.32, blue: 0.90)
    ZStack {
      RoundedRectangle(cornerRadius: 16, style: .continuous)
        .fill(
          LinearGradient(
            colors: [accent.opacity(0.13), secondary.opacity(0.06)],
            startPoint: .topLeading, endPoint: .bottomTrailing
          )
        )
        .overlay(
          RoundedRectangle(cornerRadius: 16, style: .continuous)
            .stroke(
              LinearGradient(
                colors: [accent.opacity(0.28), accent.opacity(0.08)],
                startPoint: .topLeading, endPoint: .bottomTrailing
              ),
              lineWidth: 1
            )
        )
      MonitorActionGlyph(host: host)
        .stroke(
          LinearGradient(colors: [accent, secondary], startPoint: .topLeading, endPoint: .bottomTrailing),
          style: StrokeStyle(lineWidth: 1.9, lineCap: .round, lineJoin: .round)
        )
        .frame(width: 28, height: 28)
    }
    .frame(width: 56, height: 56)
    .accessibilityHidden(true)
  }
}

private struct MonitorActionGlyph: Shape {
  let host: Bool
  func path(in r: CGRect) -> Path {
    var p = Path()
    let w = r.width, h = r.height
    p.addRoundedRect(
      in: CGRect(x: w * 0.06, y: h * 0.10, width: w * 0.88, height: h * 0.62),
      cornerSize: CGSize(width: w * 0.14, height: w * 0.14))
    p.move(to: CGPoint(x: w * 0.34, y: h * 0.90))
    p.addLine(to: CGPoint(x: w * 0.66, y: h * 0.90))
    p.move(to: CGPoint(x: w * 0.50, y: h * 0.72))
    p.addLine(to: CGPoint(x: w * 0.50, y: h * 0.90))
    if host {
      p.move(to: CGPoint(x: w * 0.50, y: h * 0.54))
      p.addLine(to: CGPoint(x: w * 0.50, y: h * 0.27))
      p.move(to: CGPoint(x: w * 0.37, y: h * 0.39))
      p.addLine(to: CGPoint(x: w * 0.50, y: h * 0.26))
      p.addLine(to: CGPoint(x: w * 0.63, y: h * 0.39))
    } else {
      p.move(to: CGPoint(x: w * 0.33, y: h * 0.41))
      p.addLine(to: CGPoint(x: w * 0.65, y: h * 0.41))
      p.move(to: CGPoint(x: w * 0.53, y: h * 0.28))
      p.addLine(to: CGPoint(x: w * 0.66, y: h * 0.41))
      p.addLine(to: CGPoint(x: w * 0.53, y: h * 0.54))
    }
    return p
  }
}

struct QualityPicker: View {
  @Binding var mode: Mode
  var body: some View {
    HStack(spacing: 2) {
      ForEach(Mode.allCases, id: \.rawValue) { item in
        let selected = mode == item
        Button {
          withAnimation(.snappy(duration: 0.18)) { mode = item }
        } label: {
          HStack(spacing: 3) {
            Text("\(item.rawValue)p")
              .font(.system(size: 12, weight: selected ? .semibold : .medium))
            Text("\(item.fps)")
              .font(.system(size: 10, weight: .medium).monospacedDigit())
              .foregroundStyle(selected ? .secondary : .tertiary)
          }
          .padding(.horizontal, 10)
          .padding(.vertical, 5)
          .foregroundStyle(selected ? .primary : .secondary)
          .background(
            selected
              ? AnyShapeStyle(.background)
              : AnyShapeStyle(.clear),
            in: Capsule()
          )
          .shadow(color: selected ? .black.opacity(0.08) : .clear, radius: 3, y: 1)
          .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .help("\(item.width)×\(item.rawValue) · \(item.fps) fps")
      }
    }
    .padding(3)
    .background(.primary.opacity(0.055), in: Capsule())
    .overlay(Capsule().stroke(.primary.opacity(0.07), lineWidth: 1))
    .accessibilityLabel("Stream Quality")
  }
}

private struct LinkButton: ButtonStyle {
  @Environment(\.isEnabled) private var enabled
  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .font(.system(size: 13.5, weight: .semibold))
      .foregroundStyle(enabled ? Color.white : Color.secondary)
      .frame(maxWidth: .infinity, minHeight: 38)
      .background(
        enabled
          ? AnyShapeStyle(
            LinearGradient(
              colors: [Color(red: 0.15, green: 0.38, blue: 0.92), Color(red: 0.12, green: 0.33, blue: 0.85)],
              startPoint: .top, endPoint: .bottom
            ))
          : AnyShapeStyle(Color.secondary.opacity(0.12)),
        in: RoundedRectangle(cornerRadius: 10, style: .continuous)
      )
      .contentShape(Rectangle())
      .opacity(configuration.isPressed ? 0.8 : 1)
  }
}

struct Welcome: View {
  @ObservedObject var s: Session
  let start: (Bool) -> Void
  @FocusState private var focused: Bool

  var body: some View {
    GeometryReader { area in
      ScrollView {
        VStack(spacing: 22) {
          HStack(spacing: 10) {
            BrandMark(size: 30)
            Text("SwiftLink")
              .font(.system(size: 19, weight: .semibold, design: .rounded))
            Spacer()
            QualityPicker(mode: $s.mode)
          }
          .padding(.horizontal, 2)

          HStack(spacing: 0) {
            side(host: true)
            Divider().padding(.vertical, 24)
            side(host: false)
          }
          .fixedSize(horizontal: false, vertical: true)
          .padding(.vertical, 36)
          .modifier(LinkSurface())

          HStack(spacing: 7) {
            Circle()
              .fill(s.status == "Ready" ? Color.green : Color.secondary)
              .frame(width: 6, height: 6)
            Text(s.status)
              .font(.system(size: 12.5))
              .foregroundStyle(.secondary)
              .textSelection(.enabled)
            Spacer()
          }
          .padding(.horizontal, 6)

          DeviceList(devices: s.directory, connect: s.connect)
        }
        .frame(maxWidth: 740)
        .padding(.horizontal, 32)
        .padding(.vertical, 26)
        .frame(maxWidth: .infinity, minHeight: area.size.height)
      }
    }
    .background(LinkBackground())
  }

  private func side(host: Bool) -> some View {
    VStack(spacing: 0) {
      ActionMedallion(host: host)
      Text(host ? "Share" : "Connect")
        .font(.system(size: 19, weight: .semibold))
        .padding(.top, 16)
      Text(host ? "Host this Mac" : "Enter a 6-digit code")
        .font(.system(size: 13))
        .foregroundStyle(.secondary)
        .padding(.top, 4)
      HStack(spacing: 8) {
        if host {
          Button {
            start(true)
          } label: {
            Text("Generate Code")
          }
        } else {
          TextField("000000", text: $s.text)
            .textFieldStyle(.plain)
            .focused($focused)
            .multilineTextAlignment(.center)
            .font(.system(size: 15, weight: .medium, design: .monospaced))
            .frame(height: 38)
            .background(.primary.opacity(0.045), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .overlay(
              RoundedRectangle(cornerRadius: 10, style: .continuous)
                .stroke(focused ? Color.accentColor : Color.primary.opacity(0.14), lineWidth: focused ? 1.5 : 1)
            )
            .contentShape(Rectangle())
            .onTapGesture { focused = true }
            .onSubmit { if s.validCode { start(false) } }
          Button {
            start(false)
          } label: {
            Text("Join")
          }
          .frame(width: 78)
          .disabled(!s.validCode)
        }
      }
      .buttonStyle(LinkButton())
      .padding(.top, 24)
    }
    .frame(minWidth: 0, maxWidth: .infinity)
    .padding(.horizontal, 34)
  }
}
