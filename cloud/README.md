# SwiftLink Signaling & TURN

Built-in HTTPS pairing service running on Cloudflare Workers + Durable Objects. Clients (macOS 0.7.0+, Windows 0.2.0+) use it automatically—no account or manual setup required.

## Pairing Flow

1. The host submits an ephemeral public key and receives a one-time 6-digit code (3-minute TTL) plus a session token.
2. The controller submits the code and its ephemeral public key; the Worker atomically binds the pair and issues a token.
3. Both peers derive a session key via X25519 + HKDF-SHA256 and exchange AES-GCM encrypted SDP payloads. Payloads are deleted on delivery (relay-capable sessions keep retry state for up to 90 seconds).
4. Both users verify the 6-digit PIN over a trusted channel before the host approves sharing. The Worker never sees desktop video or input.

## Operations

- **Test**: `cd cloud && npm ci && node test.mjs`
- **Deploy**: `bash cloud/setup.sh` (from repo root; requires a Cloudflare account with Durable Objects enabled).
- **Client endpoints**: configured in `mac/Cloud.swift` and `windows/src/pair.rs`.
- **Limits**: `POST /pair` only, 48 KB max body; per-IP 8 creates/joins and 360 total requests/min; global 60 creates/joins and 2,400 total requests/min (in-memory per Durable Object).

## TURN

Disabled by default. When enabled and supported by both peers (macOS 0.8.4+, Windows 0.3.3+), sessions try direct UDP for ~12 seconds before requesting ephemeral relay credentials (1-hour TTL) and re-verifying a fresh PIN.

### Self-Hosted coturn

At least one peer must be a registered Mac.

1. **Install coturn** on an Ubuntu host with `cloud/install-coturn.sh` (pass a 64-char lowercase hex secret on stdin). Allow UDP `3478` and `49160–49259` in the firewall.
2. **Configure nodes** in `cloud/wrangler.toml` under `TURN_NODES` (`id`, IPv4 `host`, UDP `port`, `enabled`, and Wrangler secret name `secret`, e.g. `COTURN_SECRET_SH02`). Never put secret values in `wrangler.toml`.
3. **Register a Mac**: run `node cloud/device.mjs` on the trusted Mac to generate an Ed25519 key in `~/Library/Application Support/SwiftLink`. Store the printed public key as Worker secret `TURN_DEVICE_KEY` (keep the private key local).
4. **Enable & deploy**: set each node's `COTURN_SECRET_*` secret, set `TURN_ENABLED=1`, and run `node test.mjs && node deploy.mjs` in `cloud/`.
5. **Verify**: `SWIFTLINK_LIVE_RELAY=1 bash windows/tests/interop.sh`.

### Cloudflare TURN

1. Create a [Cloudflare TURN key](https://developers.cloudflare.com/realtime/turn/generate-credentials/) and a read-only [Account Analytics API token](https://developers.cloudflare.com/realtime/turn/analytics/).
2. Deploy the Worker (`node test.mjs && node deploy.mjs`), then set secrets via `npx wrangler secret put <NAME>`:

| Secret | Value |
| --- | --- |
| `TURN_ACCOUNT_ID` | 32-char hex Cloudflare account ID |
| `TURN_ANALYTICS_TOKEN` | Read-only analytics token |
| `TURN_KEY_ID` | TURN key UID |
| `TURN_KEY_API_TOKEN` | TURN key secret |
| `TURN_ALLOWED_IPS` | Comma-separated egress IPs allowed to request relay |
| `TURN_ENABLED` | Set to `1` last (`0` disables new issuance) |

### Quota & Billing Guard

Before issuing Cloudflare TURN credentials, the Worker checks monthly (UTC) TURN egress and stops issuing at 800 GB (or on query error). Issuance is additionally rate-limited (6/min per IP, 20/min global). Revoke the TURN key in Cloudflare for immediate shutdown; monitor [Cloudflare Realtime pricing](https://developers.cloudflare.com/realtime/pricing/) directly as analytics may lag.
