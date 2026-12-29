import CryptoKit
import Foundation

struct LinkError: LocalizedError {
  let message: String
  init(_ message: String) { self.message = message }
  var errorDescription: String? { message }
}

extension Data {
  var url64: String {
    base64EncodedString().replacingOccurrences(of: "+", with: "-").replacingOccurrences(
      of: "/", with: "_"
    ).replacingOccurrences(of: "=", with: "")
  }
  init(url64 s: String) throws {
    let str = s.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
    guard str.count <= 46000,
      let data = Data(base64Encoded: str + String(repeating: "=", count: (4 - str.count % 4) % 4))
    else { throw LinkError("配对内容有误") }
    self = data
  }
}

enum ServerSettings {
  static var signaling: String? {
    if let fixed = ProcessInfo.processInfo.environment["SWIFTLINK_SIGNALING"] { return fixed }
    return UserDefaults.standard.string(forKey: "signalingURL")
  }
  static var stun: String {
    ProcessInfo.processInfo.environment["SWIFTLINK_STUN"] ?? UserDefaults.standard.string(
      forKey: "stunURL") ?? "stun:stun.l.google.com:19302"
  }
  static func validStun(_ address: String) -> Bool {
    address.isEmpty
      || address.range(of: "^stun:[A-Za-z0-9.-]+(:[0-9]{1,5})?$", options: .regularExpression)
        != nil
  }
}
final class Pairing {
  private struct Envelope: Codable {
    let deadline: Int64
    let sdp: String
  }
  private let key: SymmetricKey
  private let secret: String
  private let mailbox: URL?
  private var expiry = Int64(Date().timeIntervalSince1970 * 1000) + 180000
  let offerBody: String?
  init(
    invite: String? = nil,
    server: String? = ServerSettings.signaling
  ) throws {
    var url: URL?
    if let server, !server.isEmpty {
      guard let u = URL(string: server), u.scheme == "https", u.host != nil else {
        throw LinkError("配对服务需要 HTTPS")
      }
      url = u
    }
    if let invite {
      let parts = invite.filter { !$0.isWhitespace }.components(separatedBy: ".")
      guard parts.count == 3, parts[0] == "SL1", parts[1].count == 43 else {
        throw LinkError("请粘贴完整邀请")
      }
      secret = parts[1]
      let data = try Data(url64: secret)
      guard data.count == 32 else { throw LinkError("邀请密钥无效") }
      key = SymmetricKey(data: data)
      if parts[2] == "auto" {
        guard url != nil else { throw LinkError("请配置相同的配对服务") }
        offerBody = nil
      } else {
        url = nil
        offerBody = parts[2]
      }
    } else {
      key = SymmetricKey(size: .bits256)
      secret = key.withUnsafeBytes { Data($0).url64 }
      offerBody = nil
    }
    mailbox = url
  }
  var automatic: Bool { mailbox != nil }
  func exchange(_ type: String, body: String? = nil) async throws -> String {
    guard let mailbox else { throw LinkError("未配置配对服务") }
    let id = SHA256.hash(data: Data((type + secret).utf8)).map { String(format: "%02x", $0) }
      .joined()
    var req = URLRequest(
      url: mailbox.appendingPathComponent("pair/" + id), cachePolicy: .reloadIgnoringLocalCacheData,
      timeoutInterval: 10)
    req.httpShouldHandleCookies = false
    if let body {
      req.httpMethod = "POST"
      req.httpBody = Data(body.utf8)
    }
    while Int64(Date().timeIntervalSince1970 * 1000) < expiry {
      try Task.checkCancellation()
      let (data, response) = try await URLSession.shared.data(for: req)
      let code = (response as? HTTPURLResponse)?.statusCode
      if code == 200, data.count <= 32768 { return String(decoding: data, as: UTF8.self) }
      guard code == 404, body == nil, type == "answer" else { throw LinkError("配对失败或邀请已使用") }
      try await Task.sleep(nanoseconds: 900_000_000)
    }
    throw LinkError("邀请已过期")
  }
  func validate(_ sdp: String, type: String) throws {
    let lines = sdp.lowercased().components(separatedBy: .newlines)
    let candidates = lines.filter { $0.hasPrefix("a=candidate:") }
    guard sdp.utf8.count <= 24000, lines.filter({ $0.hasPrefix("m=") }).count == 2,
      lines.contains(where: { $0.hasPrefix("m=video ") }),
      lines.contains(where: { $0.hasPrefix("m=application ") }),
      lines.contains(type == "offer" ? "a=sendonly" : "a=recvonly"),
      lines.contains(where: { $0.hasPrefix("a=fingerprint:sha-256 ") }),
      !candidates.isEmpty,
      candidates.allSatisfy({ line in
        let fields = line.split(whereSeparator: { $0.isWhitespace })
        return fields.count >= 8 && fields[2] == "udp" && fields[6] == "typ"
          && ["host", "srflx", "prflx"].contains(fields[7])
      })
    else { throw LinkError("无法验证 UDP 连接信息") }
  }
  func seal(_ sdp: String, type: String) throws -> String {
    try validate(sdp, type: type)
    let data = try JSONEncoder().encode(Envelope(deadline: expiry, sdp: sdp))
    let encrypted = try AES.GCM.seal(data, using: key, authenticating: Data(type.utf8))
    guard let combined = encrypted.combined else { throw LinkError("配对失败") }
    return combined.url64
  }
  func invitation(_ encrypted: String) -> String {
    "SL1." + secret + "." + (automatic ? "auto" : encrypted)
  }
  func open(_ text: String, type: String) throws -> String {
    let box = try AES.GCM.SealedBox(combined: Data(url64: text.filter { !$0.isWhitespace }))
    let data = try AES.GCM.open(box, using: key, authenticating: Data(type.utf8))
    let value = try JSONDecoder().decode(Envelope.self, from: data)
    let now = Int64(Date().timeIntervalSince1970 * 1000)
    guard value.deadline > now, value.deadline <= now + 210000 else {
      throw LinkError("邀请已过期，请重新生成")
    }
    expiry = min(expiry, value.deadline)
    try validate(value.sdp, type: type)
    return value.sdp
  }
  func pin(_ sdps: [String]) throws -> String {
    let prefix = "a=fingerprint:sha-256 "
    let prints = try sdps.map { s -> String in
      guard let line = s.components(separatedBy: .newlines).first(where: { $0.hasPrefix(prefix) })
      else { throw LinkError("无法确认对端身份") }
      return String(line.dropFirst(prefix.count))
    }.sorted()
    let digest = SHA256.hash(data: Data(([secret] + prints).joined(separator: "|").utf8))
    return String(format: "%06d", digest.prefix(4).reduce(0) { $0 * 256 + Int($1) } % 1_000_000)
  }
}
