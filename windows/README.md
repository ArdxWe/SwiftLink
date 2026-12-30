# SwiftLink Windows x64

[便携版操作说明](START.txt) · [免配置配对服务](../cloud/README.md)

程序使用 Rust、Win32、webrtc-rs 和单独运行的 FFmpeg。Windows 可作为共享端或观看控制端，兼容 Mac 端的云连接码、SL1 邀请封装、指纹校验码和编号 0、2 的数据通道。优先 UDP 直连，Windows 0.3.1 和 Mac 0.8.2 起可使用服务端配置的 上海自建 TURN。上海中继至少需要一端为已登记的 Mac，Windows 需能访问 UDP 3478。共享端需在校验后手动授权。Windows 暂未实现 Mac 的 Bonjour 绑定、局域网独立配对及手动邀请界面。

## 在 Windows 构建

使用 Rust 稳定版、Visual Studio C++ Build Tools、Windows SDK 和 Python 3。在本目录执行下列 PowerShell 命令。下载的 FFmpeg 发行包由打包程序校验 SHA-256。

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc
Invoke-WebRequest https://www.gyan.dev/ffmpeg/builds/packages/ffmpeg-9.1-essentials_build.zip -OutFile target/ffmpeg.zip
python package.py target/ffmpeg.zip target/x86_64-pc-windows-msvc/release/swiftlink-win.exe
```

输出位于项目根目录下的 `dist/SwiftLink-Windows-x64.zip`。主程序和 ffmpeg.exe 须在同一目录。当前提供的 x64 程序由 macOS 使用 Rust windows-gnu 目标和 Zig 0.14.1 交叉编译，尚未签名。

## 在当前 Mac 上交叉编译

从项目根目录运行。首次配置时需要 `rustup target add x86_64-pc-windows-gnu`，通过 `python3 -m pip install --target .cache/windows/zig ziglang==0.14.1` 安装本地工具链，并将上方指定的 FFmpeg ZIP 保存为 `.cache/windows/ffmpeg-9.1.zip`。这些下载在当前工作区已缓存。

```sh
bash windows/toolchain/build.sh
python3 windows/package.py .cache/windows/ffmpeg-9.1.zip windows/target/x86_64-pc-windows-gnu/release/swiftlink-win.exe
```

## 数据路径与测试

- Windows 共享端依次尝试桌面复制 API 和 H.264 NVENC、QSV、AMF 硬件编码，优先走 D3D11 显存管线（含超高分辨率 GPU 缩放与 QSV 硬件映射），驱动不支持时自动回退至回读转换或 GDI + x264。硬件目标为 60 fps，软件目标为 30 fps，按直连/TURN 中继调整码率与分辨率上限，每个关键帧附带 SPS/PPS。编码启动后若采集异常则结束共享。
- 播放端自动尝试硬件解码，经 YUV4MPEG2 (`yuv420p`) 管道传递并循环复用缓冲区，由 Direct3D 11 `ID3D11VideoProcessor` 在 GPU 完成 NV12→BGRA 色彩空间转换与呈现（窗口仅呈现最新帧）。Direct3D 11 不可用时自动回退至软件色彩转换 + GDI。
- macOS 安装 FFmpeg 并在项目根目录完成 Mac 构建、在 cloud 目录执行 npm ci 后，可在 windows 目录运行 `cargo test --locked` 和 `bash tests/interop.sh`。后者启用本机临时配对服务，以合成画面分别验证两个传输方向。不会访问真实桌面。需要本机网络权限。
- 发布前仍需在 Windows 10/11 上测试实际驱动、键鼠控制、撤销、锁屏停止、跨网延迟及系统缩放，合成画面测试不代表实际帧率。

运行 `SWIFTLINK_TEST_RELAY=1 bash windows/tests/interop.sh`（项目根目录）可模拟直连失败。测试在本机回环地址启动临时 TURN 服务，使用模拟的签发和统计接口，验证双向中继、校验码、确认和 H.264 合成视频。
