use crate::Event;
use anyhow::{Context, Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use std::{
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::mpsc,
};
use webrtc::{
    media::Sample,
    rtp::{codecs::h264::H264Packet, packet::Packet, packetizer::Depacketizer},
    track::{
        track_local::track_local_static_sample::TrackLocalStaticSample, track_remote::TrackRemote,
    },
};

/// Planar YUV 4:2:0 (`yuv420p`) video frame: Y (`w*h`), U (`w*h/4`), V (`w*h/4`).
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub full_range: bool,
    pub bt709: bool,
    pub pixels: Vec<u8>,
}

impl Frame {
    /// Convert planar YUV 4:2:0 to top-down BGRA for the software GDI fallback.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn to_bgra(&self, out: &mut Vec<u8>) {
        let (w, h) = (self.w as usize, self.h as usize);
        let y_len = w * h;
        let uv_w = w / 2;
        let uv_len = uv_w * (h / 2);
        if self.pixels.len() < y_len + uv_len * 2 {
            return;
        }
        let y_plane = &self.pixels[..y_len];
        let u_plane = &self.pixels[y_len..y_len + uv_len];
        let v_plane = &self.pixels[y_len + uv_len..y_len + uv_len * 2];
        out.resize(y_len * 4, 0);
        let clamp = |v: i32| v.clamp(0, 255) as u8;
        for row in 0..h {
            let y_row = &y_plane[row * w..(row + 1) * w];
            let uv_row = row / 2 * uv_w;
            let dst_row = &mut out[row * w * 4..(row + 1) * w * 4];
            for col in 0..w {
                let y = y_row[col] as i32;
                let u = u_plane[uv_row + col / 2] as i32 - 128;
                let v = v_plane[uv_row + col / 2] as i32 - 128;
                let (r, g, b) = match (self.bt709, self.full_range) {
                    (true, true) => {
                        // BT.709 full-range coefficients scaled by 256.
                        let y256 = y << 8;
                        (
                            (y256 + 403 * v + 128) >> 8,
                            (y256 - 48 * u - 120 * v + 128) >> 8,
                            (y256 + 475 * u + 128) >> 8,
                        )
                    }
                    (true, false) => {
                        // BT.709 studio-range coefficients scaled by 256.
                        let c = (y - 16).max(0) * 298;
                        (
                            (c + 459 * v + 128) >> 8,
                            (c - 55 * u - 136 * v + 128) >> 8,
                            (c + 541 * u + 128) >> 8,
                        )
                    }
                    (false, true) => {
                        // BT.601 full-range coefficients scaled by 256.
                        let y256 = y << 8;
                        (
                            (y256 + 359 * v + 128) >> 8,
                            (y256 - 88 * u - 183 * v + 128) >> 8,
                            (y256 + 454 * u + 128) >> 8,
                        )
                    }
                    (false, false) => {
                        // BT.601 studio-range coefficients scaled by 256.
                        let c = (y - 16).max(0) * 298;
                        (
                            (c + 409 * v + 128) >> 8,
                            (c - 100 * u - 208 * v + 128) >> 8,
                            (c + 516 * u + 128) >> 8,
                        )
                    }
                };
                let o = col * 4;
                dst_row[o] = clamp(b);
                dst_row[o + 1] = clamp(g);
                dst_row[o + 2] = clamp(r);
                dst_row[o + 3] = 255;
            }
        }
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl BitReader<'_> {
    fn u(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let byte = *self.data.get(self.bit / 8)?;
            v = (v << 1) | u32::from((byte >> (7 - (self.bit % 8))) & 1);
            self.bit += 1;
        }
        Some(v)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.u(1)? == 0 {
            zeros += 1;
            if zeros > 30 {
                return None;
            }
        }
        Some((1 << zeros) - 1 + if zeros == 0 { 0 } else { self.u(zeros)? })
    }

    fn se(&mut self) -> Option<i32> {
        let k = self.ue()?;
        Some(if k & 1 == 1 {
            ((k >> 1) + 1) as i32
        } else {
            -((k >> 1) as i32)
        })
    }
}

fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut i = 0;
    while i < nal.len() {
        if i + 2 < nal.len() && nal[i] == 0 && nal[i + 1] == 0 && nal[i + 2] == 3 {
            out.extend_from_slice(&nal[i..i + 2]);
            i += 3;
        } else {
            out.push(nal[i]);
            i += 1;
        }
    }
    out
}

fn skip_scaling_list(bits: &mut BitReader, size: usize) -> Option<()> {
    let (mut last, mut next) = (8i32, 8i32);
    for _ in 0..size {
        if next != 0 {
            next = (last + bits.se()? + 256) % 256;
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// Read `matrix_coefficients` from an H.264 SPS. `None` means the NAL could not be parsed.
fn sps_bt709(nal: &[u8]) -> Option<bool> {
    if nal.first().map(|b| b & 31) != Some(7) {
        return None;
    }
    let data = rbsp(nal.get(1..)?);
    let mut bits = BitReader {
        data: &data,
        bit: 0,
    };
    let profile = bits.u(8)?;
    bits.u(8)?;
    bits.u(8)?;
    bits.ue()?;
    if matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        let chroma = bits.ue()?;
        if chroma == 3 {
            bits.u(1)?;
        }
        bits.ue()?;
        bits.ue()?;
        bits.u(1)?;
        if bits.u(1)? == 1 {
            let n = if chroma != 3 { 8 } else { 12 };
            for i in 0..n {
                if bits.u(1)? == 1 {
                    skip_scaling_list(&mut bits, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    bits.ue()?;
    match bits.ue()? {
        0 => {
            bits.ue()?;
        }
        1 => {
            bits.u(1)?;
            bits.se()?;
            bits.se()?;
            for _ in 0..bits.ue()? {
                bits.se()?;
            }
        }
        _ => {}
    }
    bits.ue()?;
    bits.u(1)?;
    bits.ue()?;
    bits.ue()?;
    if bits.u(1)? == 0 {
        bits.u(1)?;
    }
    bits.u(1)?;
    if bits.u(1)? == 1 {
        bits.ue()?;
        bits.ue()?;
        bits.ue()?;
        bits.ue()?;
    }
    if bits.u(1)? == 0 {
        return Some(false);
    }
    if bits.u(1)? == 1 && bits.u(8)? == 255 {
        bits.u(16)?;
        bits.u(16)?;
    }
    if bits.u(1)? == 1 {
        bits.u(1)?;
    }
    if bits.u(1)? == 0 {
        return Some(false);
    }
    bits.u(3)?;
    bits.u(1)?;
    if bits.u(1)? == 0 {
        return Some(false);
    }
    bits.u(8)?;
    bits.u(8)?;
    Some(bits.u(8)? == 1)
}

fn annexb_bt709(data: &[u8]) -> Option<bool> {
    let mut i = 0;
    let mut found = None;
    while i + 3 <= data.len() {
        let start = if data[i..].starts_with(&[0, 0, 1]) {
            i + 3
        } else if i + 4 <= data.len() && data[i..].starts_with(&[0, 0, 0, 1]) {
            i + 4
        } else {
            i += 1;
            continue;
        };
        let mut end = start;
        while end + 3 <= data.len() && !data[end..].starts_with(&[0, 0, 1]) {
            end += 1;
        }
        if end + 3 > data.len() {
            end = data.len();
        } else if end > start && data[end - 1] == 0 {
            end -= 1;
        }
        if let Some(bt709) = data.get(start..end).and_then(sps_bt709) {
            found = Some(bt709);
        }
        i = end;
    }
    found
}

fn ffmpeg() -> Result<Command> {
    #[cfg(windows)]
    let mut c = Command::new(std::env::current_exe()?.with_file_name("ffmpeg.exe"));
    #[cfg(not(windows))]
    let mut c = Command::new("ffmpeg");
    #[cfg(windows)]
    c.creation_flags(0x08000000);
    c.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    Ok(c)
}

// FFmpeg inserts access-unit delimiters. Wait only until the next delimiter, not a full GOP.
#[derive(Default)]
struct Units {
    buf: BytesMut,
    scan: usize,
    started: bool,
}
impl Units {
    fn pop(&mut self) -> Option<bytes::Bytes> {
        while self.scan + 4 <= self.buf.len() {
            let i = self.scan;
            self.scan += 1;
            if self.buf[i..i + 3] == [0, 0, 1] && self.buf[i + 3] & 31 == 9 {
                if !self.started {
                    self.started = true;
                    continue;
                }
                let cut = if i > 0 && self.buf[i - 1] == 0 {
                    i - 1
                } else {
                    i
                };
                self.scan -= cut;
                return Some(self.buf.split_to(cut).freeze());
            }
        }
        None
    }
}

#[cfg(test)]
pub async fn synthetic_motion(
    track: Arc<TrackLocalStaticSample>, w: u32, h: u32, mbps: u32,
) -> Result<()> {
    // Pre-encode motion so the test measures transport and decoding, not the
    // speed of the machine generating the source. Never capture a real screen.
    let target = format!("{mbps}M");
    let encoded = ffmpeg()?.args([
        "-f", "lavfi", "-i", &format!("testsrc2=size={w}x{h}:rate=60"), "-frames:v", "121",
        "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency",
        "-g", "60", "-b:v", &target, "-maxrate", &target, "-bufsize", &format!("{}k", mbps * 250),
        "-x264-params", "aud=1:repeat-headers=1", "-f", "h264", "pipe:1",
    ]).output().await?;
    ensure!(encoded.status.success(), "Generating synthetic motion failed");
    let mut units = Units::default();
    units.buf.extend_from_slice(&encoded.stdout);
    let pictures: Vec<_> = std::iter::from_fn(|| units.pop()).collect();
    ensure!(pictures.len() == 120, "Unexpected synthetic picture count");
    let actual = pictures.iter().map(|p| p.len()).sum::<usize>() as f64 * 8e-6 / 2.0;
    println!("Synthetic H.264: {actual:.2} Mbps");
    ensure!(actual >= 0.875 * f64::from(mbps), "Insufficient test bitrate");
    let duration = Duration::from_nanos(1_000_000_000 / 60);
    let start = tokio::time::Instant::now();
    for i in 0..420 {
        tokio::time::sleep_until(start + duration * i).await;
        track.write_sample(&Sample {
            data: pictures[i as usize % pictures.len()].clone(), duration, ..Default::default()
        }).await?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pipeline {
    /// Zero-copy D3D11 capture (+ optional GPU `scale_d3d11`) straight into NVENC or AMF.
    D3d11Gpu,
    /// Zero-copy D3D11 capture (+ optional GPU `scale_d3d11`) mapped into Quick Sync.
    QsvGpu,
    /// Fallback CPU readback/scale to NV12 (also used for GDI + libx264).
    CpuScale,
}

static CACHED_ENCODER: Mutex<Option<(&'static str, Pipeline)>> = Mutex::new(None);

fn primary_gpu_vendor() -> Option<u32> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let adapter = factory.EnumAdapters1(0).ok()?;
        let desc = adapter.GetDesc1().ok()?;
        return Some(desc.VendorId);
    }
    #[cfg(not(windows))]
    None
}

fn ordered_candidates(
    vendor_id: Option<u32>,
    cached: Option<(&'static str, Pipeline)>,
) -> Vec<(&'static str, Pipeline)> {
    const NVIDIA: &[(&str, Pipeline)] = &[
        ("h264_nvenc", Pipeline::D3d11Gpu),
        ("h264_nvenc", Pipeline::CpuScale),
    ];
    const INTEL: &[(&str, Pipeline)] = &[
        ("h264_qsv", Pipeline::QsvGpu),
        ("h264_qsv", Pipeline::CpuScale),
    ];
    const AMD: &[(&str, Pipeline)] = &[
        ("h264_amf", Pipeline::D3d11Gpu),
        ("h264_amf", Pipeline::CpuScale),
    ];
    let groups: [&[(&str, Pipeline)]; 3] = match vendor_id {
        Some(0x8086) => [INTEL, NVIDIA, AMD],
        Some(0x1002) | Some(0x1022) => [AMD, NVIDIA, INTEL],
        _ => [NVIDIA, INTEL, AMD],
    };
    let mut out = Vec::with_capacity(7);
    if let Some(hit) = cached {
        out.push(hit);
    }
    for group in groups {
        for &item in group {
            if !out.contains(&item) {
                out.push(item);
            }
        }
    }
    let fallback = ("libx264", Pipeline::CpuScale);
    if !out.contains(&fallback) {
        out.push(fallback);
    }
    out
}

fn fit_even(w: u32, h: u32, max_w: u32, max_h: u32) -> Option<(u32, u32)> {
    if w == 0 || h == 0 || (w <= max_w && h <= max_h) {
        return None;
    }
    let scale = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    let tw = ((w as f64 * scale) as u32 & !1).max(2);
    let th = ((h as f64 * scale) as u32 & !1).max(2);
    Some((tw, th))
}

fn primary_display_size() -> Option<(u32, u32)> {
    #[cfg(windows)]
    unsafe {
        use std::ptr::null;
        use windows_sys::Win32::Graphics::Gdi::{
            DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
        };
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if EnumDisplaySettingsW(null(), ENUM_CURRENT_SETTINGS, &mut dm) != 0
            && dm.dmPelsWidth > 0
            && dm.dmPelsHeight > 0
        {
            return Some((dm.dmPelsWidth, dm.dmPelsHeight));
        }
    }
    None
}

fn encoder(
    name: &str,
    pipeline: Pipeline,
    desktop: bool,
    relay: bool,
    target_size: Option<(u32, u32)>,
) -> Result<Command> {
    let mut c = ffmpeg()?;
    if !desktop {
        c.args(["-re", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=60"]);
    } else if name == "libx264" {
        c.args([
            "-f",
            "gdigrab",
            "-framerate",
            "30",
            "-draw_mouse",
            "1",
            "-i",
            "desktop",
        ]);
    } else {
        c.args([
            "-f",
            "lavfi",
            "-i",
            "ddagrab=output_idx=0:framerate=60:draw_mouse=1:dup_frames=1",
        ]);
    }

    let (cap_w, cap_h) = if relay { (1920, 1080) } else { (2560, 1440) };
    let mut vf: Option<String> = None;
    match pipeline {
        Pipeline::D3d11Gpu => {
            if let Some((w, h)) = target_size {
                vf = Some(format!("scale_d3d11=width={w}:height={h}:format=nv12"));
            }
        }
        Pipeline::QsvGpu => {
            let prefix = target_size
                .map(|(w, h)| format!("scale_d3d11=width={w}:height={h}:format=nv12,"))
                .unwrap_or_default();
            vf = Some(format!("{prefix}hwmap=derive_device=qsv,format=qsv"));
        }
        Pipeline::CpuScale => {
            let prefix = if desktop && name != "libx264" {
                "hwdownload,format=bgra,"
            } else {
                ""
            };
            vf = Some(format!(
                "{prefix}scale=w='min({cap_w},iw)':h='min({cap_h},ih)':force_original_aspect_ratio=decrease:force_divisible_by=2:flags=fast_bilinear,format=nv12"
            ));
        }
    }
    if let Some(filter) = vf {
        c.args(["-vf", &filter]);
    }

    let gop = if name == "libx264" && desktop {
        "30"
    } else {
        "60"
    };
    let (bitrate, maxrate, bufsize) = match (name == "libx264", relay) {
        (true, true) => ("3M", "4M", "1M"),
        (true, false) => ("4M", "5M", "1M"),
        (false, true) => ("5M", "6M", "1500k"),
        (false, false) => ("8M", "10M", "2M"),
    };
    c.args([
        "-an",
        "-c:v",
        name,
        "-profile:v",
        "baseline",
        "-bf",
        "0",
        "-g",
        gop,
        "-b:v",
        bitrate,
        "-maxrate",
        maxrate,
        "-bufsize",
        bufsize,
    ]);
    match name {
        "h264_nvenc" => {
            c.args([
                "-preset",
                "p2",
                "-tune",
                "ull",
                "-zerolatency",
                "1",
                "-rc-lookahead",
                "0",
            ]);
        }
        "h264_qsv" => {
            c.args([
                "-preset",
                "veryfast",
                "-async_depth",
                "1",
                "-look_ahead",
                "0",
            ]);
        }
        "h264_amf" => {
            c.args(["-usage", "ultralowlatency", "-quality", "speed"]);
        }
        _ => {
            c.args([
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-x264-params",
                "repeat-headers=1",
            ]);
        }
    }
    c.args([
        "-bsf:v",
        "dump_extra=freq=keyframe,h264_metadata=aud=insert",
        "-flush_packets",
        "1",
        "-f",
        "h264",
        "pipe:1",
    ]);
    Ok(c)
}

pub async fn capture(
    track: Arc<TrackLocalStaticSample>,
    events: mpsc::UnboundedSender<Event>,
    desktop: bool,
    relay: bool,
) -> Result<()> {
    let (cap_w, cap_h) = if relay { (1920, 1080) } else { (2560, 1440) };
    let target_size = primary_display_size().and_then(|(w, h)| fit_even(w, h, cap_w, cap_h));
    let candidates = if desktop {
        let cached = *CACHED_ENCODER.lock().unwrap();
        ordered_candidates(primary_gpu_vendor(), cached)
    } else {
        vec![("libx264", Pipeline::CpuScale)]
    };

    for (name, pipeline) in candidates {
        let mut child = encoder(name, pipeline, desktop, relay, target_size)?
            .spawn()
            .context("Place ffmpeg.exe next to SwiftLink.exe")?;
        let mut out = child.stdout.take().unwrap();
        let mut units = Units::default();
        let mut scratch = vec![0; 65536];
        let mut running = false;
        let start = tokio::time::Instant::now();
        loop {
            let wait = if running {
                Duration::from_secs(4)
            } else {
                Duration::from_secs(4).saturating_sub(start.elapsed())
            };
            let Ok(Ok(n)) = tokio::time::timeout(wait, out.read(&mut scratch)).await else {
                break;
            };
            if n == 0 {
                break;
            }
            units.buf.extend_from_slice(&scratch[..n]);
            ensure!(units.buf.len() < 8_000_000, "Encoded frame too large");
            while let Some(data) = units.pop() {
                if !running {
                    // Cache only preferred GPU pipelines so a transient fallback cannot pin later sessions.
                    if desktop && pipeline != Pipeline::CpuScale {
                        *CACHED_ENCODER.lock().unwrap() = Some((name, pipeline));
                    }
                    let label = match name {
                        "h264_nvenc" => "NVIDIA NVENC",
                        "h264_qsv" => "Intel Quick Sync",
                        "h264_amf" => "AMD AMF",
                        _ => "CPU · x264",
                    };
                    let _ = events.send(Event::Codec(label));
                    running = true
                }
                let fps = if name == "libx264" && desktop { 30 } else { 60 };
                track
                    .write_sample(&Sample {
                        data,
                        duration: Duration::from_nanos(1_000_000_000 / fps),
                        ..Default::default()
                    })
                    .await?;
            }
        }
        let _ = child.kill().await;
        ensure!(!running, "Screen capture stopped");
    }
    bail!("Screen capture failed; check GPU driver and display state")
}

async fn read_y4m_line(reader: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> Result<String> {
    let mut raw = Vec::with_capacity(64);
    let n = reader.read_until(b'\n', &mut raw).await?;
    ensure!(n > 0 && raw.len() <= 512 && raw.ends_with(b"\n"), "Invalid Y4M header");
    raw.pop();
    if raw.last() == Some(&b'\r') {
        raw.pop();
    }
    Ok(String::from_utf8(raw)?)
}

async fn read_y4m_header(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> Result<(u32, u32, bool)> {
    let line = read_y4m_line(reader).await?;
    let mut parts = line.split_ascii_whitespace();
    ensure!(parts.next() == Some("YUV4MPEG2"), "Unsupported video format");
    let (mut w, mut h, mut full_range) = (0u32, 0u32, false);
    for token in parts {
        if let Some(v) = token.strip_prefix('W') {
            w = v.parse()?;
        } else if let Some(v) = token.strip_prefix('H') {
            h = v.parse()?;
        } else if token == "XCOLORRANGE=FULL" {
            full_range = true;
        }
    }
    ensure!(
        (2..=4096).contains(&w)
            && (2..=4096).contains(&h)
            && w % 2 == 0
            && h % 2 == 0
            && w * h <= 9_000_000,
        "Unsupported video dimensions"
    );
    Ok((w, h, full_range))
}

async fn read_y4m_frame(
    w: u32,
    h: u32,
    full_range: bool,
    bt709: bool,
    mut pixels: Vec<u8>,
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> Result<Frame> {
    let line = read_y4m_line(reader).await?;
    ensure!(
        line == "FRAME" || line.starts_with("FRAME "),
        "Unsupported video frame"
    );
    let len = (w as usize) * (h as usize) * 3 / 2;
    pixels.resize(len, 0);
    reader.read_exact(&mut pixels).await?;
    Ok(Frame {
        w,
        h,
        full_range,
        bt709,
        pixels,
    })
}

// SampleBuilder needs the next timestamp to compute duration. The live viewer
// doesn't use durations, so release an intact frame on its RTP marker instead.
const REORDER_WAIT: Duration = Duration::from_millis(45);
const NACK_DELAY: Duration = Duration::from_millis(3);
// At 100 Mbps, 45 ms of video can span ~470 packets plus a keyframe burst.
const MAX_REORDER: usize = 640;

#[derive(Default)]
struct LiveVideo {
    next: Option<u16>,
    waiting: std::collections::HashMap<u16, Packet>,
    gap: Option<tokio::time::Instant>,
    nack_sent: bool,
    missed: u64,
    timestamp: Option<u32>,
    fragments: Vec<Bytes>,
    size: usize,
    damaged: bool,
    request_keyframe: bool,
}

impl LiveVideo {
    fn deadline(&self) -> Option<tokio::time::Instant> {
        self.gap.map(|start| start + if self.nack_sent { REORDER_WAIT } else { NACK_DELAY })
    }

    fn missing(&mut self) -> Vec<u16> {
        let (Some(since), Some(first)) = (self.gap, self.next) else {
            return Vec::new();
        };
        if self.nack_sent || since.elapsed() < NACK_DELAY {
            return Vec::new();
        }
        self.nack_sent = true;
        let end = self.waiting.keys().map(|n| n.wrapping_sub(first)).max().unwrap_or(0);
        if end as usize > MAX_REORDER || since.elapsed() >= REORDER_WAIT {
            return Vec::new();
        }
        (0..end)
            .map(|i| first.wrapping_add(i))
            .filter(|seq| !self.waiting.contains_key(seq))
            .collect()
    }

    fn push(&mut self, packet: Packet) {
        let seq = packet.header.sequence_number;
        let next = *self.next.get_or_insert(seq);
        if seq.wrapping_sub(next) < 0x8000 {
            self.waiting.entry(seq).or_insert(packet);
        }
    }

    fn pop(&mut self) -> Option<Bytes> {
        while !self.waiting.is_empty() {
            let mut seq = self.next?;
            if !self.waiting.contains_key(&seq) {
                let since = self.gap.get_or_insert_with(tokio::time::Instant::now);
                if self.waiting.len() < MAX_REORDER && since.elapsed() < REORDER_WAIT {
                    return None;
                }
                let resume = *self.waiting.keys().min_by_key(|n| n.wrapping_sub(seq))?;
                self.missed += u64::from(resume.wrapping_sub(seq));
                seq = resume;
                self.damaged = true;
                self.request_keyframe = true;
            }
            let packet = self.waiting.remove(&seq)?;
            // A single deadline covers the whole burst, even with multiple
            // holes. Do not add a full jitter window for every missing packet.
            if self.waiting.is_empty() {
                self.gap = None;
                self.nack_sent = false;
            }
            self.next = Some(seq.wrapping_add(1));
            if packet.payload.is_empty() {
                continue;
            }
            let ts = packet.header.timestamp;
            if self.timestamp.is_some_and(|old| old != ts) {
                // A missing marker invalidates the unfinished picture.
                self.fragments.clear();
                self.size = 0;
                self.request_keyframe = true;
                self.damaged = false;
            }
            self.timestamp = Some(ts);
            self.size = self.size.saturating_add(packet.payload.len());
            self.damaged |= self.size > 8_000_000 || self.fragments.len() >= 8192;
            if !self.damaged {
                self.fragments.push(packet.payload);
            }
            if !packet.header.marker {
                continue;
            }
            self.timestamp = None;
            let picture = if self.damaged { None } else { self.assemble() };
            self.fragments.clear();
            self.size = 0;
            self.damaged = false;
            if picture.is_some() {
                return picture;
            }
            self.request_keyframe = true;
        }
        None
    }

    fn assemble(&self) -> Option<Bytes> {
        let mut h264 = H264Packet::default();
        let mut data = BytesMut::with_capacity(self.size + 32);
        let mut fragmented = false;
        for part in &self.fragments {
            // A FU-A continuation requires an open fragment, and a fresh
            // NAL must not interrupt one.
            if h264.is_partition_head(part) == fragmented {
                return None;
            }
            if part[0] & 31 == 24 {
                // Validate each length prefix before handing STAP-A to the codec.
                let mut rest = &part[1..];
                while !rest.is_empty() {
                    let len = u16::from_be_bytes([rest[0], *rest.get(1)?]) as usize;
                    if len == 0 {
                        return None;
                    }
                    rest = rest.get(2 + len..)?;
                }
            }
            let nal = h264.depacketize(part).ok()?;
            fragmented = nal.is_empty();
            data.extend_from_slice(&nal);
        }
        if fragmented || data.is_empty() {
            return None;
        }
        // Signal the boundary to FFmpeg's Annex B parser even if the desktop
        // becomes idle and no new slice arrives for hundreds of milliseconds.
        data.extend_from_slice(&[0, 0, 0, 1, 9, 0xf0]);
        Some(data.freeze())
    }
}

pub async fn display(
    track: Arc<TrackRemote>,
    frames: tokio::sync::watch::Sender<Option<Arc<Frame>>>,
    pc: Arc<webrtc::peer_connection::RTCPeerConnection>,
    events: mpsc::UnboundedSender<Event>,
) -> Result<()> {
    let mut cmd = ffmpeg()?;
    cmd.args([
        "-flags",
        "low_delay",
        "-probesize",
        "32",
        "-analyzeduration",
        "0",
        "-thread_type",
        "slice",
    ]);
    #[cfg(windows)]
    cmd.args(["-hwaccel", "auto"]);
    let mut proc = cmd
        .args([
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-an",
            // Enhance text edges on luma only, without sharpening chroma noise.
            "-filter_threads",
            "4",
            "-vf",
            "unsharp=3:3:0.55:3:3:0",
            "-pix_fmt",
            "yuv420p",
            "-fps_mode",
            "passthrough",
            "-flush_packets",
            "1",
            "-f",
            "yuv4mpegpipe",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .spawn()?;
    let mut input = proc.stdin.take().unwrap();
    let mut output = BufReader::with_capacity(256 * 1024, proc.stdout.take().unwrap());
    let matrix = Arc::new(AtomicBool::new(false));
    let decode_matrix = matrix.clone();
    let decoded = AtomicU64::new(0);
    let decode = async {
        let (w, h, full_range) =
            tokio::time::timeout(Duration::from_secs(12), read_y4m_header(&mut output))
                .await
                .context("Timed out waiting for video header")??;
        // Reuse buffers only after both the UI and watch channel have released them.
        let mut pool: [Option<Arc<Frame>>; 3] = Default::default();
        let mut index = 0;

        loop {
            let pixels = pool[index]
                .take()
                .and_then(Arc::into_inner)
                .map(|f| f.pixels)
                .unwrap_or_default();
            let frame = tokio::time::timeout(
                Duration::from_secs(12),
                read_y4m_frame(
                    w,
                    h,
                    full_range,
                    decode_matrix.load(Ordering::Relaxed),
                    pixels,
                    &mut output,
                ),
            )
            .await
            .context("Timed out waiting for video frame")??;
            let frame = Arc::new(frame);
            pool[index] = Some(frame.clone());
            index = (index + 1) % pool.len();
            frames.send_replace(Some(frame));
            decoded.fetch_add(1, Ordering::Relaxed);
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    // Keep reading RTP (and recording TWCC arrival times) while FFmpeg's
    // input pipe is busy. Only cancel channel receives on reorder timeouts.
    // Allow a short startup burst while FFmpeg initializes the decoder.
    // At 100 Mbps the old 256-packet queue held only ~24 ms of video.
    let (tx, mut rx) = mpsc::channel::<Packet>(1536);
    let ingest = async {
        loop {
            let (packet, _) = track.read_rtp().await?;
            tx.send(packet).await.context("Video receiver closed")?;
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    let feed = async {
        use webrtc::rtcp::transport_feedbacks::transport_layer_nack::{
            TransportLayerNack, nack_pairs_from_sequence_numbers,
        };
        let can_nack = track.codec().capability.rtcp_feedback.iter()
            .any(|f| f.typ == "nack" && f.parameter.is_empty());
        let mut builder = LiveVideo::default();
        let mut last = tokio::time::Instant::now() - Duration::from_secs(1);
        let mut interval = tokio::time::Instant::now();
        let (mut bytes, mut pictures) = (0usize, 0u64);
        loop {
            let packet = if let Some(until) = builder.deadline() {
                tokio::time::timeout_at(until, rx.recv()).await.ok().flatten()
            } else {
                rx.recv().await
            };
            if let Some(packet) = packet {
                bytes += packet.payload.len();
                builder.push(packet);
            }
            while let Some(data) = builder.pop() {
                pictures += 1;
                if let Some(bt709) = annexb_bt709(&data) {
                    matrix.store(bt709, Ordering::Relaxed);
                }
                input.write_all(&data).await?;
            }
            let missing = builder.missing();
            if can_nack && !missing.is_empty() {
                let _ = pc.write_rtcp(&[Box::new(TransportLayerNack {
                    sender_ssrc: 0,
                    media_ssrc: track.ssrc(),
                    nacks: nack_pairs_from_sequence_numbers(&missing),
                })]).await;
            }
            if builder.request_keyframe && last.elapsed() > Duration::from_millis(200) {
                use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
                let _ = pc.write_rtcp(&[Box::new(PictureLossIndication {
                    sender_ssrc: 0,
                    media_ssrc: track.ssrc(),
                })]).await;
                last = tokio::time::Instant::now();
                builder.request_keyframe = false;
            }
            let dt = interval.elapsed().as_secs_f64();
            if dt >= 1.0 {
                let _ = events.send(Event::VideoStats {
                    mbps: bytes as f64 * 8e-6 / dt,
                    received: pictures as f64 / dt,
                    decoded: decoded.swap(0, Ordering::Relaxed) as f64 / dt,
                    missed: std::mem::take(&mut builder.missed),
                });
                interval = tokio::time::Instant::now();
                (bytes, pictures) = (0, 0);
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {r=ingest=>r,r=decode=>r,r=feed=>r}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn packet(seq: u16, timestamp: u32, marker: bool, payload: &'static [u8]) -> Packet {
        let mut p = Packet::default();
        p.header.sequence_number = seq;
        p.header.timestamp = timestamp;
        p.header.marker = marker;
        p.payload = Bytes::from_static(payload);
        p
    }

    #[test]
    fn renders_on_marker_across_reorder_and_sequence_wrap() {
        let mut stream = LiveVideo::default();
        stream.push(packet(65534, 1, false, &[0x7c, 0x85, 11]));
        assert!(stream.pop().is_none());
        stream.push(packet(0, 1, true, &[0x7c, 0x45, 33]));
        assert!(stream.pop().is_none());
        stream.push(packet(65535, 1, false, &[0x7c, 5, 22]));
        assert_eq!(&stream.pop().unwrap()[..], &[0,0,0,1,0x65,11,22,33,0,0,0,1,9,0xf0]);
        stream.push(packet(0, 1, true, &[0x7c, 0x45, 33]));
        assert!(stream.pop().is_none());
        assert!(!stream.request_keyframe);
    }

    #[test]
    fn nacks_only_missing_packets_and_recovers_before_deadline() {
        let mut stream = LiveVideo::default();
        stream.push(packet(65534, 10, false, &[0x7c, 0x85, 11]));
        stream.push(packet(0, 10, false, &[0x7c, 5, 33]));
        stream.push(packet(2, 10, true, &[0x7c, 0x45, 55]));
        assert!(stream.pop().is_none());
        let started = stream.gap.unwrap();
        assert_eq!(stream.deadline(), Some(started + NACK_DELAY));
        stream.gap = Some(tokio::time::Instant::now() - NACK_DELAY);
        assert_eq!(stream.missing(), [65535, 1]);
        assert!(stream.missing().is_empty());
        assert_eq!(stream.deadline(), Some(stream.gap.unwrap() + REORDER_WAIT));
        stream.push(packet(1, 10, false, &[0x7c, 5, 44]));
        stream.push(packet(65535, 10, false, &[0x7c, 5, 22]));
        assert!(stream.pop().unwrap().starts_with(&[0, 0, 0, 1, 0x65, 11, 22, 33, 44, 55]));
        assert!(stream.deadline().is_none());
        assert_eq!(stream.missed, 0);
        assert!(!stream.request_keyframe);
    }

    #[test]
    fn high_rate_burst_allows_retransmission_before_deadline() {
        let mut stream = LiveVideo::default();
        stream.push(packet(1, 10, false, &[0x7c, 0x85, 11]));
        for seq in 3..=470 {
            stream.push(packet(seq, 10, false, &[0x7c, 5, 33]));
        }
        stream.push(packet(471, 10, true, &[0x7c, 0x45, 44]));
        assert!(stream.pop().is_none());
        stream.gap = Some(tokio::time::Instant::now() - NACK_DELAY);
        assert_eq!(stream.missing(), [2]);
        stream.push(packet(2, 10, false, &[0x7c, 5, 22]));
        let picture = stream.pop().unwrap();
        assert!(picture.starts_with(&[0, 0, 0, 1, 0x65, 11, 22, 33]));
        assert_eq!(stream.missed, 0);
        assert!(!stream.request_keyframe);
    }

    #[test]
    fn nacks_every_missing_packet_in_the_reorder_window() {
        let mut stream = LiveVideo::default();
        stream.push(packet(1, 10, false, &[0x7c, 0x85, 11]));
        stream.push(packet(42, 10, true, &[0x7c, 0x45, 44]));
        assert!(stream.pop().is_none());
        stream.gap = Some(tokio::time::Instant::now() - NACK_DELAY);
        assert_eq!(stream.missing(), (2..42).collect::<Vec<_>>());
        assert!(stream.missing().is_empty());
    }

    #[test]
    fn burst_loss_uses_one_deadline() {
        let mut stream = LiveVideo::default();
        for seq in [1, 3, 5, 7] {
            stream.push(packet(seq, 10, seq == 7, &[0x65, 1, 2]));
        }
        stream.push(packet(8, 20, true, &[0x65, 3, 4]));
        assert!(stream.pop().is_none());
        stream.gap = Some(tokio::time::Instant::now() - REORDER_WAIT);
        assert!(stream.pop().unwrap().starts_with(&[0, 0, 0, 1, 0x65, 3, 4]));
        assert_eq!(stream.missed, 3);
        assert!(stream.request_keyframe);
    }

    #[test]
    fn drops_incomplete_picture_and_recovers_after_gap() {
        let mut stream = LiveVideo::default();
        stream.push(packet(1, 10, false, &[0x7c, 0x85, 11]));
        stream.push(packet(3, 10, true, &[0x7c, 0x45, 33]));
        stream.push(packet(4, 20, true, &[0x65, 42, 43]));
        assert!(stream.pop().is_none());
        stream.gap = Some(tokio::time::Instant::now() - REORDER_WAIT);
        assert!(stream.pop().unwrap().starts_with(&[0,0,0,1,0x65,42,43]));
        assert!(stream.request_keyframe);
        stream.push(packet(5, 30, true, &[24, 0, 1, 0x67, 0]));
        assert!(stream.pop().is_none());
    }

    #[test]
    fn fits_large_display_to_even_cap() {
        assert_eq!(fit_even(1920, 1080, 2560, 1440), None);
        assert_eq!(fit_even(2560, 1440, 2560, 1440), None);
        assert_eq!(fit_even(3840, 2160, 2560, 1440), Some((2560, 1440)));
        assert_eq!(fit_even(3840, 2160, 1920, 1080), Some((1920, 1080)));
        assert_eq!(fit_even(3440, 1440, 1920, 1080), Some((1920, 802)));
    }

    #[tokio::test]
    async fn parses_y4m_header_and_frame() -> Result<()> {
        let mut data = b"YUV4MPEG2 W4 H2 F60:1 Ip C420mpeg2 XCOLORRANGE=FULL\nFRAME\n".to_vec();
        // Y (8) + U (2) + V (2) = 12 bytes
        data.extend_from_slice(&[255; 8]);
        data.extend_from_slice(&[128; 4]);
        let mut reader = BufReader::new(Cursor::new(data));
        let (w, h, full_range) = read_y4m_header(&mut reader).await?;
        assert_eq!((w, h, full_range), (4, 2, true));
        let frame = read_y4m_frame(w, h, full_range, false, Vec::new(), &mut reader).await?;
        assert_eq!(frame.pixels.len(), 12);
        let mut bgra = Vec::new();
        frame.to_bgra(&mut bgra);
        assert_eq!(bgra.len(), 32);
        assert_eq!(&bgra[..4], &[255, 255, 255, 255]);
        Ok(())
    }

    fn annexb_with_sps(sps: &[u8]) -> Vec<u8> {
        let mut data = vec![0, 0, 0, 1];
        data.extend_from_slice(sps);
        data
    }

    #[test]
    fn prioritizes_encoder_by_gpu_vendor_and_cache() {
        let intel = ordered_candidates(Some(0x8086), None);
        assert_eq!(intel[0], ("h264_qsv", Pipeline::QsvGpu));
        let amd = ordered_candidates(Some(0x1002), None);
        assert_eq!(amd[0], ("h264_amf", Pipeline::D3d11Gpu));
        let cached = ordered_candidates(Some(0x10DE), Some(("h264_qsv", Pipeline::CpuScale)));
        assert_eq!(cached[0], ("h264_qsv", Pipeline::CpuScale));
        assert_eq!(cached.len(), 7);
    }

    #[test]
    fn splits_annexb_access_units_without_losing_bytes() {
        let mut units = Units::default();
        units.buf.extend_from_slice(&[
            0, 0, 0, 1, 0x09, 0x10, 0x65, 0xaa, 0, 0, 0, 1, 0x09, 0x30, 0x41, 0xbb, 0, 0, 0, 1,
            0x09, 0x30,
        ]);
        assert_eq!(
            units.pop().unwrap().as_ref(),
            &[0, 0, 0, 1, 0x09, 0x10, 0x65, 0xaa]
        );
        assert_eq!(
            units.pop().unwrap().as_ref(),
            &[0, 0, 0, 1, 0x09, 0x30, 0x41, 0xbb]
        );
        assert!(units.pop().is_none());
    }

    #[test]
    fn reads_h264_sps_color_matrix() {
        // Constrained baseline SPS with no VUI: unspecified matrix defaults to BT.601.
        let untagged = [
            0x67, 0x42, 0xc0, 0x0a, 0xda, 0x10, 0x9b, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10,
            0x00, 0x00, 0x03, 0x00, 0x20, 0xf1, 0x22, 0x6a,
        ];
        let bt709 = [
            0x67, 0x42, 0xc0, 0x0a, 0xda, 0x10, 0x9b, 0x01, 0x6a, 0x02, 0x02, 0x02, 0x80, 0x00,
            0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x03, 0x01, 0x07, 0x89, 0x13, 0x50,
        ];
        let bt601 = [
            0x67, 0x42, 0xc0, 0x0a, 0xda, 0x10, 0x9b, 0x01, 0x6a, 0x0c, 0x0c, 0x0c, 0x80, 0x00,
            0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x03, 0x01, 0x07, 0x89, 0x13, 0x50,
        ];
        assert_eq!(annexb_bt709(&annexb_with_sps(&untagged)), Some(false));
        assert_eq!(annexb_bt709(&annexb_with_sps(&bt709)), Some(true));
        assert_eq!(annexb_bt709(&annexb_with_sps(&bt601)), Some(false));
    }
}
