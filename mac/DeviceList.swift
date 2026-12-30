import SwiftUI

struct DeviceList: View {
  @ObservedObject var devices: DeviceDirectory
  let connect: (TrustedDevice) -> Void
  @State private var removing: TrustedDevice?
  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      if let error = devices.error {
        HStack {
          Text(error).font(.callout).foregroundStyle(.orange)
          Spacer()
          Button("Retry") { devices.reload() }
        }
      }
      if !devices.book.devices.isEmpty {
        Text("My Devices")
          .font(.system(size: 14, weight: .semibold))
          .foregroundStyle(.secondary)
          .padding(.horizontal, 4)
        VStack(spacing: 0) {
          ForEach(devices.book.devices) { device in
            let nearby = devices.online.contains(device.id)
            HStack(spacing: 12) {
              ZStack {
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                  .fill(Color.accentColor.opacity(0.1))
                Image(systemName: "laptopcomputer")
                  .font(.system(size: 14, weight: .medium))
                  .foregroundStyle(Color.accentColor)
              }
              .frame(width: 30, height: 30)
              Text(device.name).font(.system(size: 14, weight: .medium)).lineLimit(1)
              Text(String(device.id.uuidString.prefix(6)))
                .font(.caption.monospaced())
                .foregroundStyle(.tertiary)
              Spacer()
              Circle().fill(nearby ? Color.green : Color.secondary.opacity(0.4)).frame(width: 6, height: 6)
              Text(nearby ? "Online" : "Offline")
                .font(.caption)
                .foregroundStyle(.secondary)
              Button("Connect") { connect(device) }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .disabled(!nearby)
              Menu {
                Button("Unpair", role: .destructive) { removing = device }
              } label: {
                Image(systemName: "ellipsis")
                  .foregroundStyle(.secondary)
              }
              .menuStyle(.borderlessButton)
              .fixedSize()
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            if device.id != devices.book.devices.last?.id { Divider().padding(.leading, 56) }
          }
        }
        .modifier(LinkSurface(radius: 14))
      }
    }
    .alert(
      "Unpair \(removing?.name ?? "")?",
      isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }),
      presenting: removing
    ) { device in
      Button("Unpair", role: .destructive) { devices.remove(device.id) }
      Button("Cancel", role: .cancel) {}
    } message: { _ in
      Text("Removes saved LAN credentials for this Mac.")
    }
  }
}

struct BindAction: View {
  @ObservedObject var s: Session
  var body: some View {
    if let name = s.linkedName {
      Label(name, systemImage: "checkmark.shield.fill")
        .font(.callout)
        .foregroundStyle(.green)
        .lineLimit(1)
    } else if s.bindSent {
      Text(s.bindingNote).font(.caption).foregroundStyle(.secondary).lineLimit(1)
    } else {
      Button(s.bindFrom == nil ? "Pair Device" : "Accept Pair") {
        s.bind()
      }
      .buttonStyle(.bordered)
      .help("Save this Mac for direct LAN reconnect")
    }
  }
}
