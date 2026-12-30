# SwiftLink Architecture & Design

Overview of SwiftLink's native remote desktop architecture for **macOS (14+, Universal)** and **Windows (x64)**. For signaling and TURN deployment details, see [cloud/README.md](../cloud/README.md).

![SwiftLink Architecture](architecture.png)

[View scalable SVG](architecture.svg)

## Session Flow

1. **Pair**: Host generates a one-time 6-digit code (3-minute TTL) via the HTTPS signaling Worker. Controller joins with the code and both exchange AES-GCM encrypted WebRTC offers/answers.
2. **Connect**: Peers attempt direct UDP via ICE/STUN first. If direct connectivity fails after ~12 seconds and TURN relay is enabled, both renegotiate a relay-only WebRTC connection with ephemeral credentials.
3. **Verify & Approve**: Both screens show a 6-digit verification PIN bound to the session key and DTLS fingerprints. Capture and input stay off until the host explicitly approves **View Only** or **Allow Control**.
4. **Control & Teardown**: The host can grant/revoke control or disconnect at any time. Lock screen, disconnect, or heartbeat timeout releases all held keys/buttons and stops capture immediately.

- **LAN Trusted Devices (macOS)**: Paired Macs can bind over an active session (per-pair HKDF key stored in Keychain) and reconnect directly on the same LAN via Bonjour without cloud signaling.

```mermaid
sequenceDiagram
    participant H as Host
    participant S as Signaling / STUN
    participant C as Controller
    H->>S: Request 6-digit code & encrypted offer
    C->>S: Join code & send encrypted answer
    H->>C: ICE connectivity check (Direct UDP, fallback to TURN)
    H->>C: DTLS established · verify 6-digit PIN
    alt Host approves session
        H->>C: H.264 desktop video (WebRTC / SRTP)
        C->>H: Keyboard & mouse events (DataChannel)
    else Declined, canceled, or expired
        Note over H,C: Close session · no capture or input
    end
```

## Platform Architecture

| Layer | macOS | Windows |
| --- | --- | --- |
| **UI** | SwiftUI + AppKit | Native Win32 (`windows/src/ui.rs`) |
| **Capture & Encode** | ScreenCaptureKit (main display, NV12) + VideoToolbox H.264 | Desktop Duplication + D3D11 NVENC/QSV/AMF (GDI + x264 fallback) |
| **Transport** | Native WebRTC M159 (SRTP + DataChannel) | `webrtc-rs` (SRTP + DataChannel) |
| **Decode & Render** | VideoToolbox + Metal (`RTCMTLNSVideoView`) | FFmpeg HW decode + D3D11 `ID3D11VideoProcessor` (GDI fallback) |
| **Input** | In-process Rust static library (`CGEvent`) | Win32 `SendInput` (standard user privileges, no UAC bypass) |

- **Input channels**: Keys, clicks, and scroll use a reliable ordered DataChannel; mouse moves use an unordered, zero-retransmit channel with sequence numbers so stale packets never jump the cursor.
- **Quality tiers**: `720p30` (5 Mbps), `1080p60` (12 Mbps), and `1440p60` (22 Mbps, default on macOS), scaled to display aspect ratio.

## Security Model

- End-to-end encrypted signaling (X25519 + HKDF-SHA256 + AES-GCM); the signaling Worker never receives plaintext SDP, video, or input.
- Media and input encrypted with WebRTC DTLS-SRTP / DTLS DataChannels.
- Verification PIN binds both peers' DTLS fingerprints and session key; codes are single-use and expire after 3 minutes.
- Local user approval is required on every session; input is restricted to validated keyboard/mouse events on a single display with no remote command execution interface.
