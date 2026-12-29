import SwiftUI

struct DeviceList: View {
  @ObservedObject var devices: DeviceDirectory
  let connect: (TrustedDevice) -> Void
  @State private var removing: TrustedDevice?
  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      if let error = devices.error {
        HStack {
          Text(error).foregroundStyle(.orange)
          Button("重试") { devices.reload() }
        }
      }
      if !devices.book.devices.isEmpty {
        HStack {
          Text("我的设备").font(.title2.bold())
          Spacer()
          Text("同一局域网 · 两端需打开 SwiftLink").font(.callout).foregroundStyle(.secondary)
        }
        VStack(spacing: 0) {
          ForEach(devices.book.devices) { device in
            let nearby = devices.online.contains(device.id)
            HStack(spacing: 12) {
              Image(systemName: "desktopcomputer").font(.title2).foregroundStyle(.blue)
              Text(device.name).bold().lineLimit(1)
              Text(String(device.id.uuidString.prefix(6))).font(.caption.monospaced())
                .foregroundStyle(.secondary)
              Spacer()
              Circle().fill(nearby ? Color.green : Color.secondary).frame(width: 7, height: 7)
              Text(nearby ? "在线" : "未发现").font(.callout)
              Button("连接") { connect(device) }.buttonStyle(.borderedProminent).disabled(!nearby)
              Menu {
                Button("解除绑定", role: .destructive) { removing = device }
              } label: {
                Image(systemName: "ellipsis.circle")
              }.menuStyle(.borderlessButton).fixedSize()
            }.padding(.horizontal, 16).padding(.vertical, 12)
            if device.id != devices.book.devices.last?.id { Divider() }
          }
        }.background(.background, in: RoundedRectangle(cornerRadius: 14))
        Text("未发现设备时，请检查两端的本地网络权限和网络连接。").font(.caption).foregroundStyle(.secondary)
      }
    }.alert(
      "解除与「\(removing?.name ?? "")」的绑定？",
      isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }),
      presenting: removing
    ) { device in
      Button("解除绑定", role: .destructive) { devices.remove(device.id) }
      Button("取消", role: .cancel) {}
    } message: { _ in
      Text("本机会删除配对凭据并拒绝此设备重连。再次绑定需要重新配对。")
    }
  }
}

struct BindAction: View {
  @ObservedObject var s: Session
  var body: some View {
    if let name = s.linkedName {
      Label(name, systemImage: "checkmark.shield.fill").foregroundStyle(.green).lineLimit(1).help(
        "已绑定 · " + name)
    } else if s.bindSent {
      Text(s.bindingNote).font(.callout).lineLimit(2).help(s.bindingNote)
    } else {
      Button(s.bindFrom == nil ? "绑定设备" : "同意绑定") {
        s.bind()
      }.buttonStyle(.borderedProminent).help("保存此 Mac，下次通过局域网直接连接。共享端仍需现场确认。")
    }
  }
}
