import CryptoKit
import Foundation
import Security

struct BindingOffer {
  let id: UUID
  let name: String
  let contribution: Data
  init(id: UUID, name: String) {
    self.id = id
    self.name = String(name.prefix(24))
    contribution = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
  }
  init?(message: String) {
    let fields = message.split(separator: ":", omittingEmptySubsequences: false)
    guard fields.count == 4, fields[0] == "bind1", let id = UUID(uuidString: String(fields[1])),
      let bytes = Data(base64Encoded: String(fields[2])), bytes.count == 32,
      let label = Data(base64Encoded: String(fields[3])),
      let name = String(data: label, encoding: .utf8)
    else { return nil }
    self.id = id
    self.contribution = bytes
    let cleaned = name.unicodeScalars.filter { !CharacterSet.controlCharacters.contains($0) }
    self.name = cleaned.isEmpty ? "Mac" : String(String.UnicodeScalarView(cleaned).prefix(24))
  }
  var message: Data {
    let label = Data(name.utf8.prefix(78))
    let safe = String(data: label, encoding: .utf8) == nil ? Data("Mac".utf8) : label
    return Data(
      "bind1:\(id.uuidString):\(contribution.base64EncodedString()):\(safe.base64EncodedString())"
        .utf8)
  }
  func device(_ other: BindingOffer) throws -> TrustedDevice {
    guard id != other.id, contribution != other.contribution else { throw LinkError("Cannot pair with this Mac") }
    let sorted = [self, other].sorted { $0.id.uuidString < $1.id.uuidString }
    let material = sorted[0].contribution + sorted[1].contribution
    let key = HKDF<SHA256>.deriveKey(
      inputKeyMaterial: SymmetricKey(data: material),
      salt: Data("SwiftLink.binding.v1".utf8),
      info: Data(sorted.map { $0.id.uuidString }.joined().utf8), outputByteCount: 32)
    return TrustedDevice(id: other.id, name: other.name, secret: key.withUnsafeBytes { Data($0) })
  }
}

struct DeviceSignal: Codable {
  enum Kind: String, Codable { case request, offer, answer, busy, cancel }
  let kind: Kind
  let call: UUID
  let body: String
  let sent: Date
  init(_ kind: Kind, _ call: UUID, body: String = "", sent: Date = Date()) {
    self.kind = kind
    self.call = call
    self.body = body
    self.sent = sent
  }
}

struct TrustedDevice: Identifiable, Codable {
  let id: UUID
  let name: String
  let secret: Data
  private var key: SymmetricKey { SymmetricKey(data: secret) }
  private func context(_ source: UUID, _ destination: UUID) -> Data {
    Data("SwiftLink.signal.v1/\(source.uuidString)/\(destination.uuidString)".utf8)
  }
  func seal(_ signal: DeviceSignal, from local: UUID) throws -> Data {
    let box = try AES.GCM.seal(
      JSONEncoder().encode(signal), using: key, authenticating: context(local, id))
    guard let data = box.combined else { throw LinkError("Failed to encrypt request") }
    return Data(local.uuidString.utf8) + data
  }
  func open(_ packet: Data, to local: UUID) throws -> DeviceSignal {
    guard packet.count > 36, packet.count <= 49152, packet.prefix(36) == Data(id.uuidString.utf8)
    else { throw LinkError("Invalid device") }
    let box = try AES.GCM.SealedBox(combined: packet.dropFirst(36))
    let value = try AES.GCM.open(box, using: key, authenticating: context(id, local))
    let signal = try JSONDecoder().decode(DeviceSignal.self, from: value)
    guard abs(signal.sent.timeIntervalSinceNow) < 45 else { throw LinkError("Connection request expired") }
    return signal
  }
}

// Store the list and its credentials in the login keychain. No keys in preferences or logs.
class DeviceStore {
  struct Book: Codable {
    var local = UUID()
    var devices: [TrustedDevice] = []
  }
  private let query: [String: Any] = [
    kSecClass as String: kSecClassGenericPassword,
    kSecAttrService as String: "local.swiftlink.desktop.devices.v1",
    kSecAttrAccount as String: "devices",
  ]
  func read() throws -> Book {
    var q = query
    q[kSecReturnData as String] = true
    var result: CFTypeRef?
    let status = SecItemCopyMatching(q as CFDictionary, &result)
    if status == errSecItemNotFound { return Book() }
    guard status == errSecSuccess, let data = result as? Data else {
      throw LinkError("Unable to read login keychain")
    }
    return try JSONDecoder().decode(Book.self, from: data)
  }
  func write(_ book: Book) throws {
    if book.devices.isEmpty {
      let result = SecItemDelete(query as CFDictionary)
      guard result == errSecSuccess || result == errSecItemNotFound else {
        throw LinkError("Unable to remove device from keychain")
      }
      return
    }
    let value = [kSecValueData as String: try JSONEncoder().encode(book)]
    var status = SecItemUpdate(query as CFDictionary, value as CFDictionary)
    if status == errSecItemNotFound {
      var item = query
      item[kSecValueData as String] = value[kSecValueData as String]
      item[kSecAttrLabel as String] = "SwiftLink Paired Devices"
      status = SecItemAdd(item as CFDictionary, nil)
    }
    guard status == errSecSuccess else { throw LinkError("Unable to save to login keychain") }
  }
}

@MainActor final class DeviceDirectory: ObservableObject {
  private let store: DeviceStore
  private let discovery = Discovery()
  @Published private(set) var book = DeviceStore.Book()
  @Published private(set) var online = Set<UUID>()
  @Published private(set) var error: String?
  private var loaded = false
  private var recent: [UUID: Date] = [:]
  var onSignal: ((TrustedDevice, DeviceSignal) -> Void)?
  init(_ store: DeviceStore) {
    self.store = store
    discovery.changed = { [weak self] ids in self?.online = ids }
    discovery.received = { [weak self] packet in self?.accept(packet) }
    discovery.failed = { [weak self] message in self?.error = message }
    reload()
  }
  func reload() {
    do {
      discovery.stop()
      book = try store.read()
      loaded = true
      error = nil
      discovery.update(book)
    } catch {
      loaded = false
      self.error = error.localizedDescription
    }
  }
  func save(_ device: TrustedDevice) throws {
    guard loaded else { throw LinkError("Unlock keychain and relaunch SwiftLink") }
    var next = book
    next.devices.removeAll { $0.id == device.id }
    next.devices.append(device)
    try store.write(next)
    book = next
    discovery.update(book)
  }
  func remove(_ id: UUID) {
    guard loaded else { return }
    do {
      var next = book
      next.devices.removeAll { $0.id == id }
      try store.write(next)
      book = next
      online.remove(id)
      discovery.update(book)
    } catch { self.error = error.localizedDescription }
  }
  func send(_ value: DeviceSignal, to device: TrustedDevice) throws {
    guard loaded, book.devices.contains(where: { $0.id == device.id && $0.secret == device.secret })
    else { throw LinkError("Device unpaired") }
    try discovery.send(device.seal(value, from: book.local), to: device.id)
  }
  private func accept(_ data: Data) {
    guard loaded, let source = UUID(uuidString: String(decoding: data.prefix(36), as: UTF8.self)),
      let peer = book.devices.first(where: { $0.id == source }),
      let signal = try? peer.open(data, to: book.local)
    else { return }
    if signal.kind == .request {
      recent = recent.filter { $0.value.timeIntervalSinceNow > -100 }
      guard recent.count < 256, recent[signal.call] == nil else { return }
      recent[signal.call] = Date()
    }
    onSignal?(peer, signal)
  }
  func stop() { discovery.stop() }
}
