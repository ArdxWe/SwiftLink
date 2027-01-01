# SwiftLink

Native remote desktop for **macOS (14+, Universal)** and **Windows (x64)** built on WebRTC—no browser, account, or manual config required. Prefers direct UDP peer-to-peer and automatically falls back to TURN relay when direct connections fail. Every session requires local user confirmation.

[Architecture & Design](docs/design.md) · [Architecture Diagram](docs/architecture.png) · [Windows Guide](windows/README.md) · [Signaling & TURN Setup](cloud/README.md)

## Quick Start

1. **Share**: Open SwiftLink and click **Generate Code** to get a one-time 6-digit code (valid for 3 minutes).
2. **Connect**: On the controller, enter the 6-digit code and click **Connect**.
3. **Verify & Approve**: Compare the 6-digit verification PIN on both screens over a trusted channel, then approve **View Only** or **Allow Control** on the host.
4. **Control**: Click the remote view to send input, press `Esc` to release focus, and click **Disconnect** (or `⇧⌘.` on macOS) to end.

> **macOS permissions**: Grant **Screen Recording**, **Accessibility** (required for remote input; single display only), and **Local Network** (macOS 15+) when prompted.

## Automatic TURN Relay

- Requires **macOS 0.8.4+** and **Windows 0.3.3+** on both ends.
- Sessions try direct UDP for ~12 seconds, then automatically switch to a relay-only WebRTC connection with one-hour ephemeral credentials.
- Supports self-hosted **coturn** nodes (managed in [`cloud/wrangler.toml`](cloud/wrangler.toml) under `TURN_NODES`, gated by an Ed25519 device key on a registered Mac) or **Cloudflare TURN**. See [cloud/README.md](cloud/README.md#turn) for deployment details.
- **LAN Trusted Devices** (macOS 0.3.0+): Bind two Macs once during a session to reconnect directly over LAN via Bonjour without a code or cloud signaling.

## Repository Layout

| Path | Description |
| --- | --- |
| `mac/` | SwiftUI macOS app and native WebRTC client |
| `windows/` | Rust Win32 client, packaging scripts, and cross-platform interop tests |
| `src/` | Rust in-process keyboard/mouse input library |
| `cloud/` | Cloudflare Worker signaling service, TURN issuance, and coturn setup |
| `assets/` | 4K master app icon and generated macOS/Windows icon assets |
| `scripts/`, `docs/` | Build/packaging scripts and architecture docs |

## Build & Test

Requires macOS with Swift 6.1 / macOS 15 SDK and Rust (2024 edition):

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
sh scripts/package-mac.sh

# Signaling & Worker tests
(cd cloud && npm ci && node test.mjs ../target/release/SwiftLink.app/Contents/MacOS/SwiftLink)

# Rust checks & macOS smoke test
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
./target/release/SwiftLink.app/Contents/MacOS/SwiftLink --smoke
```

Use `sh scripts/clean.sh` to remove build artifacts while keeping caches and release archives.

### Apple Silicon 60 fps build (macOS 15+)

For local testing on Apple Silicon, install Homebrew x264 and build the dedicated
H.264 sender with the commands below. Set `X264_PREFIX` to override the Homebrew
prefix. The app links libx264 statically and includes its license in Resources.
This build uses the x264 superfast preset with zerolatency tuning and four slice
threads. Expect higher CPU use and potentially higher bandwidth than VideoToolbox.

```sh
SWIFTLINK_X264=1 sh scripts/package-mac.sh
target/performance/SwiftLink.app/Contents/MacOS/SwiftLink --smoke --require-60
```

The package is `dist/SwiftLink-macOS-60fps-arm64.zip`. The test sends synthetic
1080p motion over local WebRTC and fails below 58 decoded fps after warmup. It
does not test screen capture, TURN or the remote display. During a real sharing
session hover over the stats to compare video source and encoded frame rates,
average encode time and WebRTC's reported limiter. Static screens can produce
fewer frames.

### Text clarity

On Windows, press **F11** for full screen and **F10** to switch between fit
and 1:1. Ctrl + wheel zooms at the pointer. Ctrl + drag pans the zoomed view.
Click the video to forward keystrokes directly to the remote input method.
Esc or switching windows restores the Windows input method. With an updated
Mac host, the viewer draws one arrow at the input position once the host
confirms its cursor is excluded from capture. **F8** switches between that
arrow and the captured cursor, which follows the host's cursor shape.
Older hosts continue to use the captured cursor.
Choose the capture resolution on the Mac before generating the code.
Both Mac builds now honor the 1440p capture setting over TURN. The encoder
and WebRTC can still reduce the actual rate as conditions change.

| Mac capture | Direct start / ceiling | TURN start / ceiling |
| --- | --- | --- |
| 720p | 3 / 6 Mbps | 3 / 6 Mbps |
| 1080p | 12 / 50 Mbps | 10 / 50 Mbps |
| 1440p | 18 / 100 Mbps | 14 / 100 Mbps |

During continuous motion, hover over the Mac stats. Compare complete desktop
frames submitted to WebRTC (Capture), WebRTC source frames (Source), encoded
frames and sent frames with the Windows viewer's incoming and decoded fps.
The tooltip also shows encode time, average packet queue time, encoder target,
bandwidth estimate and limitation reason when available. A low capture rate
limits the entire pipeline. If capture stays high, check where fps drops and
whether WebRTC reports a CPU or bandwidth limit.
The Windows toolbar measures RTP payload rate, including resends,
and counts missing sequence numbers remaining after the reorder deadline.
Static screens can use much less bandwidth. A larger zoom cannot restore
source detail lost during capture or encoding.

Run the performance build with `--smoke --2k --text-probe --relay-budget --require-60`
to compare a scrolling and stopped text region against its decoded luma plane.
The test uses local UDP with the relay bitrate settings. It cannot measure OS
scaling, screen capture or a live relay.
