import Darwin
import Foundation

struct RelayEndpoint: Decodable {
  let host: String
  let port: UInt16

  func url() throws -> String {
    var address = in_addr()
    guard port > 0, !host.utf8.contains(0), inet_pton(AF_INET, host, &address) == 1
    else { throw LinkError("Invalid relay endpoint") }
    return "turn:\(host):\(port)?transport=udp"
  }
}
