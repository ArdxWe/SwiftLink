# SwiftLink for Windows (x64)

[Quick Start](START.txt) · [Signaling & TURN](../cloud/README.md)

Native Windows client built with Rust, Win32, `webrtc-rs`, and FFmpeg. Supports hosting and viewing/controlling sessions with macOS and Windows peers using 6-digit pairing codes, verification PINs, direct UDP peer-to-peer, and automatic TURN relay fallback.

## Build on Windows

Requires stable Rust, Visual Studio C++ Build Tools, Windows SDK, and Python 3. Run in `windows/`:

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc
Invoke-WebRequest https://www.gyan.dev/ffmpeg/builds/packages/ffmpeg-9.1-essentials_build.zip -OutFile target/ffmpeg.zip
python package.py target/ffmpeg.zip target/x86_64-pc-windows-msvc/release/swiftlink-win.exe
```

Output: `dist/SwiftLink-Windows-x64.zip` (`SwiftLink.exe` and `ffmpeg.exe` must stay in the same folder).

## Cross-Compile on macOS

Requires `rustup target add x86_64-pc-windows-gnu`, Zig 0.14.1 in `.cache/windows/zig`, and the FFmpeg archive at `.cache/windows/ffmpeg-9.1.zip`. Run from the repository root:

```sh
bash windows/toolchain/build.sh
python3 windows/package.py .cache/windows/ffmpeg-9.1.zip windows/target/x86_64-pc-windows-gnu/release/swiftlink-win.exe
```

## Video Pipeline & Testing

- **Capture & Encode**: Desktop Duplication API + D3D11 GPU pipeline with H.264 NVENC/QSV/AMF (up to 60 fps), falling back to software readback or GDI + x264 (30 fps).
- **Decode & Render**: Hardware decode with Direct3D 11 `ID3D11VideoProcessor` (NV12→BGRA), falling back to software conversion + GDI.
- **Tests** (macOS with FFmpeg, built Mac app, and `npm ci` in `cloud/`):
  - Unit tests: `(cd windows && cargo test --locked)`
  - Interop tests (synthetic video): `bash windows/tests/interop.sh`
  - Relay fallback tests: `SWIFTLINK_TEST_RELAY=1 bash windows/tests/interop.sh`

### Windows viewer throughput

Place `ffmpeg.exe` next to the release test executable. From `windows/`, run
the following in PowerShell to measure synthetic H.264 over direct UDP and
local TURN. Use `50` for 1080p or `100` for 1440p. The default is 16 Mbps
at 1080p. This measures decoding after warmup and excludes desktop capture,
rendering and WAN conditions.

```powershell
$env:SWIFTLINK_TEST_MBPS = '50'
cargo test --release --locked throughput -- --ignored --test-threads=1 --nocapture
Remove-Item Env:SWIFTLINK_TEST_MBPS
```
