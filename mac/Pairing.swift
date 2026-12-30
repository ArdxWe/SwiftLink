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
    else { throw LinkError("Invalid pairing payload") }
    self = data
  }
}

final class Pairing {
  private struct Envelope: Codable {
    let deadline: Int64
    let sdp: String
  }
  private let key: SymmetricKey
  private let secret: String
  private var expiry = Int64(Date().timeIntervalSince1970 * 1000) + 180000
  var relay = false
  let offerBody: String?
  init(invite: String? = nil) throws {
    if let invite {
      let parts = invite.filter { !$0.isWhitespace }.components(separatedBy: ".")
      guard parts.count == 3, parts[0] == "SL1", parts[1].count == 43,
        !parts[2].isEmpty, parts[2] != "auto"
      else {
        throw LinkError("Invalid invitation")
      }
      secret = parts[1]
      let data = try Data(url64: secret)
      guard data.count == 32 else { throw LinkError("Invalid invitation key") }
      key = SymmetricKey(data: data)
      offerBody = parts[2]
    } else {
      key = SymmetricKey(size: .bits256)
      secret = key.withUnsafeBytes { Data($0).url64 }
      offerBody = nil
    }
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
          && (relay ? fields[7] == "relay" : ["host", "srflx", "prflx"].contains(fields[7]))
      })
    else { throw LinkError("Invalid UDP candidates") }
  }
  func seal(_ sdp: String, type: String) throws -> String {
    try validate(sdp, type: type)
    let now = Int64(Date().timeIntervalSince1970 * 1000)
    let deadline = relay ? max(expiry, now + 90000) : expiry
    let data = try JSONEncoder().encode(Envelope(deadline: deadline, sdp: sdp))
    let encrypted = try AES.GCM.seal(data, using: key, authenticating: Data((relay ? "relay-" + type : type).utf8))
    guard let combined = encrypted.combined else { throw LinkError("Pairing encryption failed") }
    return combined.url64
  }
  func invitation(_ encrypted: String) -> String {
    "SL1." + secret + "." + encrypted
  }
  func open(_ text: String, type: String) throws -> String {
    let box = try AES.GCM.SealedBox(combined: Data(url64: text.filter { !$0.isWhitespace }))
    let data = try AES.GCM.open(box, using: key, authenticating: Data((relay ? "relay-" + type : type).utf8))
    let value = try JSONDecoder().decode(Envelope.self, from: data)
    let now = Int64(Date().timeIntervalSince1970 * 1000)
    guard value.deadline > now, value.deadline <= now + 210000 else {
      throw LinkError("Invitation expired, generate a new code")
    }
    expiry = min(expiry, value.deadline)
    try validate(value.sdp, type: type)
    return value.sdp
  }
  func pin(_ sdps: [String]) throws -> String {
    let prefix = "a=fingerprint:sha-256 "
    let prints = try sdps.map { s -> String in
      guard let line = s.components(separatedBy: .newlines).first(where: { $0.hasPrefix(prefix) })
      else { throw LinkError("Missing peer fingerprint") }
      return String(line.dropFirst(prefix.count))
    }.sorted()
    let digest = SHA256.hash(data: Data(([secret] + prints).joined(separator: "|").utf8))
    return String(format: "%06d", digest.prefix(4).reduce(0) { $0 * 256 + Int($1) } % 1_000_000)
  }
}
