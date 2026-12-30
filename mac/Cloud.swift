import CryptoKit
import Foundation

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

struct TurnCredential: Decodable {
  let username: String
  let provider: String?
  let endpoint: RelayEndpoint?
  let credential: String
}

@MainActor class CloudCall {
  struct Reply: Decodable {
    let token: String?
    let code: String?
    let body: String?
    let key: String?
    let directOnly: Bool?
    var retry: Bool? = nil
    var waiting: Bool? = nil
    var turn: TurnCredential? = nil
  }
  private static let http = URLSession(
    configuration: .ephemeral, delegate: NoRedirect(), delegateQueue: nil)
  private let profile: CloudProfile
  private let ephemeral = Curve25519.KeyAgreement.PrivateKey()
  private var token: String?
  private(set) var canRetry = false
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
      guard bytes.count < 50000 else { throw LinkError("Signaling response too large") }
      return try JSONDecoder().decode(Reply.self, from: bytes)
    case 403, 404, 410: throw LinkError("Invalid, used, or expired code")
    case 429: throw LinkError("Too many requests, try again shortly")
    default: throw LinkError("Signaling service unavailable")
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
    fields["turn"] = "3"
    if profile.endpoint == CloudProfile.standard.endpoint,
      let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first,
      let seed = try? Data(contentsOf: dir.appendingPathComponent("SwiftLink/relay-device.key")),
      let signer = try? Curve25519.Signing.PrivateKey(rawRepresentation: seed) {
      let stamp = String(Int(Date().timeIntervalSince1970))
      let message = ["SwiftLink-TURN-v3", op, code ?? "", ephemeral.publicKey.rawRepresentation.url64, stamp]
        .joined(separator: "|")
      fields["stamp"] = stamp
      fields["proof"] = try signer.signature(for: Data(message.utf8)).url64
    }
    let reply = try await request(op, fields)
    guard let value = reply.token, UUID(uuidString: value) != nil else { throw LinkError("Invalid session token") }
    canRetry = reply.retry == true
    token = value
    return reply
  }
  private func poll(_ field: KeyPath<Reply, String?>) async throws -> String {
    while true {
      let res = try await request("poll")
      if res.retry == true { canRetry = true }
      if let value = res[keyPath: field] { return value }
      try await Task.sleep(for: .milliseconds(850))
    }
  }
  func join(code: String) async throws -> String {
    guard let peer = try await begin("join", code: code).key else { throw LinkError("Invalid pairing code") }
    let key = try wrappingKey(peer, host: false)
    let body = try await poll(\.body)
    let data = try AES.GCM.open(AES.GCM.SealedBox(combined: Data(url64: body)), using: key)
    guard let text = String(data: data, encoding: .utf8), text.hasPrefix("SL1."),
      !text.hasSuffix(".auto")
    else { throw LinkError("Invalid invitation") }
    return text
  }
  func publish(_ invitation: String) async throws -> String {
    self.invitation = invitation
    guard let code = try await begin("create").code, code.utf8.count == 6,
      code.utf8.allSatisfy({ (48...57).contains($0) })
    else { throw LinkError("Failed to create pairing code") }
    return code
  }
  func answer() async throws -> String {
    let peer = try await poll(\.key)
    let key = try wrappingKey(peer, host: true)
    guard let invitation, let bytes = try AES.GCM.seal(Data(invitation.utf8), using: key).combined
    else { throw LinkError("Failed to encrypt invitation") }
    self.invitation = nil
    _ = try await request("offer", ["body": bytes.url64])
    let answer = try await poll(\.body)
    if !canRetry { token = nil }
    return answer
  }
  func relayCredentials() async throws -> TurnCredential {
    canRetry = false
    for _ in 0..<36 {
      let reply = try await request("turn")
      if let turn = reply.turn, !turn.username.isEmpty, !turn.credential.isEmpty { return turn }
      if reply.waiting != true { throw LinkError("Direct failed; relay unavailable") }
      try await Task.sleep(for: .milliseconds(650))
    }
    throw LinkError("Timed out waiting for peer to switch to relay")
  }
  func relayBody() async throws -> String { try await poll(\.body) }
  func close() {
    if token != nil { Task { _ = try? await request("close") } }
  }
}
