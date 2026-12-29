import CryptoKit
import Foundation
import Network

// The public code selects a Bonjour service. HPKE protects the invitation in
// transit. Both users still compare the WebRTC fingerprint PIN before sharing.
@MainActor final class Nearby {
  private var listener: NWListener?
  private var browser: NWBrowser?
  private var connection: NWConnection?
  private let info: Data
  private let suite = HPKE.Ciphersuite.Curve25519_SHA256_ChachaPoly
  var onMessage: ((String) -> Void)?
  var onFailure: (() -> Void)?

  init(code: String, offer: String? = nil) throws {
    let name = "SwiftLink-" + code
    let type = "_swiftlink._tcp"
    info = Data(name.utf8)
    if let offer {
      let parameters = NWParameters.tcp
      parameters.acceptLocalOnly = true
      let server = try NWListener(using: parameters)
      listener = server
      server.service = NWListener.Service(name: name, type: type)
      server.newConnectionHandler = { [weak self] conn in
        Task { @MainActor in
          guard let self, self.listener != nil else {
            conn.cancel()
            return
          }
          self.listener?.cancel()
          self.listener = nil
          self.connect(conn, offer: offer)
        }
      }
      server.stateUpdateHandler = { [weak self] state in
        if case .failed = state { Task { @MainActor in self?.onFailure?() } }
      }
      server.start(queue: .main)
    } else {
      let search = NWBrowser(for: .bonjour(type: type, domain: "local."), using: .tcp)
      browser = search
      search.browseResultsChangedHandler = { [weak self] results, _ in
        for result in results {
          guard case .service(let found, _, _, _) = result.endpoint, found == name else { continue }
          Task { @MainActor in
            guard let self, self.browser != nil else { return }
            self.browser?.cancel()
            self.browser = nil
            self.connect(NWConnection(to: result.endpoint, using: .tcp), offer: nil)
          }
          break
        }
      }
      search.start(queue: .main)
    }
  }

  private func connect(_ conn: NWConnection, offer: String?) {
    connection = conn
    conn.start(queue: .main)
    if let offer {
      read(32) { [weak self] bytes in
        guard let self else { return }
        let key = try Curve25519.KeyAgreement.PublicKey(rawRepresentation: bytes)
        var sender = try HPKE.Sender(recipientKey: key, ciphersuite: self.suite, info: self.info)
        let encrypted = try sender.seal(Data(offer.utf8))
        self.writeFrame(sender.encapsulatedKey + encrypted)
        self.readFrame { $0 }
      }
    } else {
      let key = Curve25519.KeyAgreement.PrivateKey()
      write(key.publicKey.rawRepresentation)
      readFrame { [suite, info] bytes in
        var recipient = try HPKE.Recipient(
          privateKey: key, ciphersuite: suite, info: info, encapsulatedKey: bytes.prefix(32))
        return try recipient.open(bytes.dropFirst(32))
      }
    }
  }

  // Pairing.seal already encrypts and authenticates the answer.
  func send(_ answer: String) throws {
    guard connection != nil, answer.utf8.count <= 33000 else { throw LinkError("应答无效") }
    writeFrame(Data(answer.utf8))
  }

  private func writeFrame(_ data: Data) {
    write(Data([UInt8(data.count >> 8), UInt8(data.count & 255)]) + data)
  }

  private func write(_ data: Data) {
    connection?.send(
      content: data,
      completion: .contentProcessed { [weak self] error in
        if error != nil { Task { @MainActor in self?.onFailure?() } }
      })
  }

  private func readFrame(_ decode: @escaping (Data) throws -> Data) {
    read(2) { [weak self] prefix in
      let count = prefix.reduce(0) { $0 * 256 + Int($1) }
      guard (48...33100).contains(count) else { throw LinkError("配对消息长度无效") }
      self?.read(count) { [weak self] data in
        let message = try decode(data)
        self?.onMessage?(String(decoding: message, as: UTF8.self))
      }
    }
  }

  private func read(_ count: Int, _ handle: @escaping (Data) throws -> Void) {
    connection?.receive(minimumIncompleteLength: count, maximumLength: count) {
      [weak self] data, _, _, _ in
      Task { @MainActor in
        guard let self, self.connection != nil else { return }
        guard let data, data.count == count else {
          self.onFailure?()
          return
        }
        do { try handle(data) } catch { self.onFailure?() }
      }
    }
  }

  func stop() {
    onMessage = nil
    onFailure = nil
    listener?.cancel()
    listener = nil
    browser?.cancel()
    browser = nil
    connection?.cancel()
    connection = nil
  }
}
