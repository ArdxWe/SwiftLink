use crate::Event;
use anyhow::{Context, Result, bail, ensure};
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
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
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub pixels: Vec<u8>,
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
fn encoder(name: &str, desktop: bool) -> Result<Command> {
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
    if name != "h264_nvenc" {
        let prefix = if desktop && name != "libx264" {
            "hwdownload,format=bgra,"
        } else {
            ""
        };
        c.args(["-vf",&format!("{prefix}scale=w='min(1920,iw)':h='min(1080,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2:flags=fast_bilinear,format=nv12")]);
    }
    c.args([
        "-an",
        "-c:v",
        name,
        "-profile:v",
        "baseline",
        "-bf",
        "0",
        "-g",
        "60",
        "-b:v",
        "8M",
        "-maxrate",
        "10M",
        "-bufsize",
        "1M",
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
        "h264_metadata=aud=insert",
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
) -> Result<()> {
    for name in ["h264_nvenc", "h264_qsv", "h264_amf", "libx264"] {
        if !desktop && name != "libx264" {
            continue;
        }
        let mut child = encoder(name, desktop)?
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
async fn read_frame(
    mut pixels: Vec<u8>,
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<Frame> {
    let mut head = [0u8; 54];
    reader.read_exact(&mut head).await?;
    let field = |n: usize| u32::from_le_bytes(head[n..n + 4].try_into().unwrap());
    let (w, h, off) = (field(18), field(22), field(10));
    ensure!(
        &head[..2] == b"BM"
            && (1..=4096).contains(&w)
            && (1..=4096).contains(&h)
            && w * h <= 9_000_000
            && head[28] == 32
            && (54..=256).contains(&off)
            && field(2) == off + w * h * 4,
        "Unsupported video format"
    );
    let mut skip = [0; 256];
    reader.read_exact(&mut skip[..(off - 54) as usize]).await?;
    pixels.resize((w * h * 4) as usize, 0);
    reader.read_exact(&mut pixels).await?;
    Ok(Frame { w, h, pixels })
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
        "-threads",
        "1",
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
            "-vf",
            "vflip,format=bgra",
            "-fps_mode",
            "passthrough",
            "-c:v",
            "bmp",
            "-threads",
            "1",
            "-flush_packets",
            "1",
            "-f",
            "image2pipe",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .spawn()?;
    let mut input = proc.stdin.take().unwrap();
    let mut output = proc.stdout.take().unwrap();
    let decode = async {
        // Reuse buffers only after both the UI and watch channel have released them.
        let mut pool: [Option<Arc<Frame>>; 3] = Default::default();
        let mut index = 0;

        loop {
            let pixels = pool[index]
                .take()
                .and_then(Arc::into_inner)
                .map(|f| f.pixels)
                .unwrap_or_default();
            let frame =
                tokio::time::timeout(Duration::from_secs(12), read_frame(pixels, &mut output))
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
