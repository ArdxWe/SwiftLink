#!/bin/bash
# Run once on a fresh Ubuntu Lighthouse instance. Supply the shared secret on stdin.
set -euo pipefail
test "$(id -u)" = 0
public=${1:-42.192.103.110}
private=$(ip -4 route get 1.1.1.1 | awk '{for(i=1;i<NF;i++) if($i=="src") print $(i+1)}')
test -n "$private"
read -rs secret
[[ "$secret" =~ ^[a-f0-9]{64}$ ]]
if test -e /etc/turnserver.conf; then
  echo 'Existing configuration found. Inspect before replacing.' >&2
  exit 1
fi
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y coturn
systemctl stop coturn
umask 077
tmp=$(mktemp /etc/turnserver.conf.XXXXXX)
trap 'rm -f "$tmp"' EXIT
cat > "$tmp" <<CONFIG
listening-ip=$private
relay-ip=$private
external-ip=$public/$private
listening-port=3478
min-port=49160
max-port=49259
realm=swiftlink
fingerprint
use-auth-secret
static-auth-secret=$secret
no-cli
no-tcp
no-tcp-relay
no-tls
no-dtls
no-loopback-peers
no-multicast-peers
no-software-attribute
user-quota=6
total-quota=40
stale-nonce=600
# Both SwiftLink peers use relay-only ICE during fallback.
denied-peer-ip=0.0.0.0-255.255.255.255
denied-peer-ip=::-ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff
allowed-peer-ip=$public
syslog
CONFIG
install -o root -g turnserver -m 640 "$tmp" /etc/turnserver.conf
systemctl enable --now coturn
systemctl is-active coturn
ss -uln | grep -F "$private:3478"
