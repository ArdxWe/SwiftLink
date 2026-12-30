import Foundation
import Network

// Bonjour only locates previously paired peers. An advertised service name is
// never a credential. One bounded, authenticated signaling packet per TCP connection.
@MainActor final class Discovery {
  private let type = "_swiftlink._tcp"
  private var listener: NWListener?
  private var browser: NWBrowser?
  private var routes: [UUID: NWEndpoint] = [:]
  private var connections: [UUID: NWConnection] = [:]
  private var allowed = Set<UUID>()
  var changed: ((Set<UUID>) -> Void)?
  var received: ((Data) -> Void)?
  var failed: ((String) -> Void)?

  func update(_ book: DeviceStore.Book) {
    allowed = Set(book.devices.map(\.id))
    if allowed.isEmpty {
      stop()
      return
    }
    if let browser {
      refresh(browser.browseResults)
      return
    }
    do {
      let params = NWParameters.tcp
      params.acceptLocalOnly = true
      let server = try NWListener(using: params)
      listener = server
      server.service = NWListener.Service(name: book.local.uuidString, type: type)
      server.newConnectionHandler = { [weak self] conn in
        Task { @MainActor in
          guard let self, self.listener != nil else {
            conn.cancel()
            return
          }
          self.handle(conn, send: nil)
        }
      }
      server.stateUpdateHandler = { [weak self] state in
        if case .failed = state { Task { @MainActor in self?.reportFailure() } }
      }
      let search = NWBrowser(for: .bonjour(type: type, domain: "local."), using: .tcp)
      browser = search
      search.browseResultsChangedHandler = { [weak self] results, _ in
        Task { @MainActor in self?.refresh(results) }
      }
      search.stateUpdateHandler = { [weak self] state in
        if case .failed = state { Task { @MainActor in self?.reportFailure() } }
      }
      server.start(queue: .main)
      search.start(queue: .main)
    } catch { reportFailure() }
  }
  private func reportFailure() {
    stop()
    failed?("LAN discovery failed; check Local Network permission")
  }
  private func refresh(_ results: Set<NWBrowser.Result>) {
    guard browser != nil else { return }
    routes.removeAll()
    for item in results {
      if case .service(let name, _, _, _) = item.endpoint, let id = UUID(uuidString: name),
        allowed.contains(id)
      {
        routes[id] = item.endpoint
      }
    }
    changed?(Set(routes.keys))
  }
  func send(_ bytes: Data, to device: UUID) throws {
    guard allowed.contains(device), let endpoint = routes[device] else {
      throw LinkError("Device not found on LAN")
    }
    guard bytes.count <= 49152 else { throw LinkError("Signaling packet too large") }
    handle(NWConnection(to: endpoint, using: .tcp), send: bytes)
  }
  private func finish(_ id: UUID) {
    connections.removeValue(forKey: id)?.cancel()
  }
  private func handle(_ conn: NWConnection, send data: Data?) {
    guard connections.count < 24 else {
      conn.cancel()
      return
    }
    let id = UUID()
    connections[id] = conn
    DispatchQueue.main.asyncAfter(deadline: .now() + 8) { [weak self] in self?.finish(id) }
    conn.start(queue: .main)
    if let data {
      let prefix = Data([UInt8(data.count >> 8), UInt8(truncatingIfNeeded: data.count)])
      conn.send(
        content: prefix + data,
        completion: .contentProcessed { [weak self] _ in
          Task { @MainActor in self?.finish(id) }
        })
    } else {
      conn.receive(minimumIncompleteLength: 2, maximumLength: 2) {
        [weak self, weak conn] header, _, _, _ in
        guard let header, header.count == 2, let conn else { return }
        let count = header.reduce(0) { $0 * 256 + Int($1) }
        guard (64...49152).contains(count) else {
          conn.cancel()
          return
        }
        conn.receive(minimumIncompleteLength: count, maximumLength: count) {
          [weak self] bytes, _, _, _ in
          Task { @MainActor in
            guard let self, self.connections[id] != nil else { return }
            self.finish(id)
            if let bytes, bytes.count == count { self.received?(bytes) }
          }
        }
      }
    }
  }
  func stop() {
    listener?.cancel()
    listener = nil
    browser?.cancel()
    browser = nil
    connections.values.forEach { $0.cancel() }
    connections.removeAll()
    routes.removeAll()
    changed?([])
  }
}
