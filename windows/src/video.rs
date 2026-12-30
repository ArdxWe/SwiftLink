use crate::Event;
use anyhow::{Context, Result, bail, ensure};
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::mpsc,
};
use webrtc::{
    media::{Sample, io::sample_builder::SampleBuilder},
    rtp::codecs::h264::H264Packet,
    track::{
        track_local::track_local_static_sample::TrackLocalStaticSample, track_remote::TrackRemote,
    },
};

/// Planar YUV 4:2:0 (`yuv420p`) video frame: Y (`w*h`), U (`w*h/4`), V (`w*h/4`).
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub full_range: bool,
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
                let (r, g, b) = if self.full_range {
                    // BT.709 full-range coefficients scaled by 256.
                    let y256 = y << 8;
                    (
                        (y256 + 403 * v + 128) >> 8,
                        (y256 - 48 * u - 120 * v + 128) >> 8,
                        (y256 + 475 * u + 128) >> 8,
                    )
                } else {
                    // BT.709 studio-range coefficients scaled by 256.
                    let c = (y - 16).max(0) * 298;
                    (
                        (c + 459 * v + 128) >> 8,
                        (c - 55 * u - 136 * v + 128) >> 8,
                        (c + 541 * u + 128) >> 8,
                    )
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
    buf: Vec<u8>,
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
                let next = self.buf.split_off(cut);
                return Some(std::mem::replace(&mut self.buf, next).into());
            }
        }
        None
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pipeline {
    /// Zero-copy D3D11 capture (+ optional GPU `scale_d3d11`) straight into NVENC or AMF.
    D3d11Gpu,
    /// Zero-copy D3D11 capture directly into encoder without `scale_d3d11`.
    D3d11Direct,
    /// Zero-copy D3D11 capture (+ optional GPU `scale_d3d11`) mapped into Quick Sync.
    QsvGpu,
    /// Fallback CPU readback/scale to NV12 (also used for GDI + libx264).
    CpuScale,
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
        Pipeline::D3d11Direct => {}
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
    let mut candidates: Vec<(&str, Pipeline)> = Vec::new();
    if desktop {
        candidates.push(("h264_nvenc", Pipeline::D3d11Gpu));
        if target_size.is_some() {
            candidates.push(("h264_nvenc", Pipeline::D3d11Direct));
        }
        candidates.push(("h264_qsv", Pipeline::QsvGpu));
        candidates.push(("h264_qsv", Pipeline::CpuScale));
        candidates.push(("h264_amf", Pipeline::D3d11Gpu));
        candidates.push(("h264_amf", Pipeline::CpuScale));
        candidates.push(("libx264", Pipeline::CpuScale));
    } else {
        candidates.push(("libx264", Pipeline::CpuScale));
    }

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
        pixels,
    })
}

pub async fn display(
    track: Arc<TrackRemote>,
    frames: tokio::sync::watch::Sender<Option<Arc<Frame>>>,
    pc: Arc<webrtc::peer_connection::RTCPeerConnection>,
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
                read_y4m_frame(w, h, full_range, pixels, &mut output),
            )
            .await
            .context("Timed out waiting for video frame")??;
            let frame = Arc::new(frame);
            pool[index] = Some(frame.clone());
            index = (index + 1) % pool.len();
            frames.send_replace(Some(frame));
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    let feed = async {
        let mut builder = SampleBuilder::new(128, H264Packet::default(), 90000)
            .with_max_time_delay(Duration::from_millis(75));
        let mut last = tokio::time::Instant::now();
        loop {
            let (pkt, _) = track.read_rtp().await?;
            builder.push(pkt);
            while let Some(s) = builder.pop() {
                if s.prev_dropped_packets > 0 && last.elapsed() > Duration::from_millis(400) {
                    let _=pc.write_rtcp(&[Box::new(webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication{sender_ssrc:0,media_ssrc:track.ssrc()})]).await;
                    last = tokio::time::Instant::now();
                }
                input.write_all(&s.data).await?;
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {r=decode=>r,r=feed=>r}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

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
        let frame = read_y4m_frame(w, h, full_range, Vec::new(), &mut reader).await?;
        assert_eq!(frame.pixels.len(), 12);
        let mut bgra = Vec::new();
        frame.to_bgra(&mut bgra);
        assert_eq!(bgra.len(), 32);
        assert_eq!(&bgra[..4], &[255, 255, 255, 255]);
        Ok(())
    }
}
