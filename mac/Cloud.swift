import CryptoKit
import SwiftUI

struct CloudProfile {
  let endpoint: URL
  static let standard = CloudProfile(
    endpoint: URL(string: "https://swiftlink-private.ardxwe.workers.dev/pair")!)
}

private final class NoRedirect: NSObject, URLSessionTaskDelegate {
  func urlSession(
    _ session: URLSession, task: URLSessionTask,
    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
    completionHandler: @escaping (URLRequest?) -> Void
  ) { completionHandler(nil) }
}

@MainActor final class CloudCall {
  struct Reply: Decodable {
    let token: String?
    let code: String?
    let body: String?
    let key: String?
    let directOnly: Bool?
  }
  private static let http = URLSession(
    configuration: .ephemeral, delegate: NoRedirect(), delegateQueue: nil)
  private let profile: CloudProfile
  private let ephemeral = Curve25519.KeyAgreement.PrivateKey()
  private var token: String?
  private var invitation: String?
  init(_ profile: CloudProfile) { self.profile = profile }

  func request(_ op: String, _ fields: [String: String] = [:]) async throws -> Reply {
    var payload = fields
    payload["op"] = op
    var req = URLRequest(url: profile.endpoint, timeoutInterval: 10)
    req.httpMethod = "POST"
    req.httpShouldHandleCookies = false
    if let token { req.setValue("Bearer " + token, forHTTPHeaderField: "Authorization") }
    req.setValue("application/json", forHTTPHeaderField: "Content-Type")
    req.httpBody = try JSONSerialization.data(withJSONObject: payload)
    let (bytes, response) = try await Self.http.data(for: req)
    try Task.checkCancellation()
    switch (response as? HTTPURLResponse)?.statusCode {
    case 200:
      guard bytes.count < 50000 else { throw LinkError("配对响应过大") }
      return try JSONDecoder().decode(Reply.self, from: bytes)
    case 403, 404, 410: throw LinkError("连接码无效、已使用或已过期")
    case 429: throw LinkError("请求频繁，请稍后再试")
    default: throw LinkError("配对服务暂时不可用")
    }
  }
  private func wrappingKey(_ peer: String, host: Bool) throws -> SymmetricKey {
    let other = try Curve25519.KeyAgreement.PublicKey(rawRepresentation: Data(url64: peer))
    let own = ephemeral.publicKey.rawRepresentation
    let remote = other.rawRepresentation
    let secret = try ephemeral.sharedSecretFromKeyAgreement(with: other)
    return secret.hkdfDerivedSymmetricKey(
      using: SHA256.self, salt: Data("SwiftLink pairing".utf8),
      sharedInfo: host ? own + remote : remote + own, outputByteCount: 32)
  }
  private func begin(_ op: String, code: String? = nil) async throws -> Reply {
    var fields = ["key": ephemeral.publicKey.rawRepresentation.url64]
    fields["code"] = code
    let reply = try await request(op, fields)
    guard let value = reply.token, UUID(uuidString: value) != nil else { throw LinkError("配对凭据无效") }
    token = value
    return reply
  }
  private func poll(_ field: KeyPath<Reply, String?>) async throws -> String {
    while true {
      let res = try await request("poll")
      if let value = res[keyPath: field] { return value }
      try await Task.sleep(for: .milliseconds(850))
    }
  }
  func join(code: String) async throws -> String {
    guard let peer = try await begin("join", code: code).key else { throw LinkError("无效连接码") }
    let key = try wrappingKey(peer, host: false)
    let body = try await poll(\.body)
    let data = try AES.GCM.open(AES.GCM.SealedBox(combined: Data(url64: body)), using: key)
    guard let text = String(data: data, encoding: .utf8), text.hasPrefix("SL1."),
      !text.hasSuffix(".auto")
    else { throw LinkError("无效邀请") }
    return text
  }
  func publish(_ invitation: String) async throws -> String {
    self.invitation = invitation
    guard let code = try await begin("create").code, code.utf8.count == 6,
      code.utf8.allSatisfy({ (48...57).contains($0) })
    else { throw LinkError("创建连接码失败") }
    return code
  }
  func answer() async throws -> String {
    let peer = try await poll(\.key)
    let key = try wrappingKey(peer, host: true)
    guard let invitation, let bytes = try AES.GCM.seal(Data(invitation.utf8), using: key).combined
    else { throw LinkError("邀请加密失败") }
    self.invitation = nil
    _ = try await request("offer", ["body": bytes.url64])
    let answer = try await poll(\.body)
    token = nil
    return answer
  }
  func close() {
    if token != nil { Task { _ = try? await request("close") } }
  }
}

struct CloudSettings: View {
  @Environment(\.dismiss) private var dismiss
  @AppStorage("localOnly") private var localOnly = false
  @State private var note = "两端使用新版 SwiftLink 即可跨网配对。"
  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      Label("连接方式", systemImage: "network").font(.title3.bold())
      Toggle("仅使用局域网连接码", isOn: $localOnly)
      Text(localOnly ? "仅限同一局域网的两台 Mac。连接 Windows 时请关闭此选项。" : "配对服务交换加密的连接信息，画面和键鼠数据通过 UDP 直连。")
        .foregroundStyle(.secondary)
      if !localOnly {
        HStack {
          Text(note).font(.callout)
          Spacer()
          Button("检查服务") {
            Task {
              do {
                let reply = try await CloudCall(.standard).request("status")
                note = reply.directOnly == true ? "配对服务可用" : "配对服务不兼容"
              } catch { note = error.localizedDescription }
            }
          }
        }
      }
      HStack {
        Spacer()
        Button("完成") { dismiss() }.keyboardShortcut(.defaultAction)
      }
    }.frame(width: 430).padding(24)
  }
}
