#![cfg_attr(windows, windows_subsystem = "windows")]
mod pair;
mod peer;
mod relay_config;
mod session;
mod video;
#[derive(Debug)]
enum Event {
    Code(String),
    Connecting,
    Relay,
    Verify(String, bool),
    Sharing(bool),
    Watching(bool),
    ViewerCursor(bool),
    VideoStats { mbps: f64, received: f64, decoded: f64, missed: u64 },
    Codec(&'static str),
    Done(String),
}
enum Action {
    Allow(bool),
    Input(bool, bytes::Bytes),
}
#[path = "../../src/input.rs"]
mod input;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod pointer;
#[cfg(windows)]
mod zoom;
#[cfg(windows)]
fn main() {
    ui::run()
}
#[cfg(not(windows))]
fn main() {}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn direct() -> anyhow::Result<()> {
        loopback(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "60 fps throughput check, requires FFmpeg"]
    async fn desktop_throughput() -> anyhow::Result<()> {
        loopback(true).await
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "60 fps via a local TURN server, requires FFmpeg"]
    async fn relay_throughput() -> anyhow::Result<()> {
        let _server = cross_test::local_turn().await?;
        let turn = || Some(pair::Turn {
            provider: None,
            endpoint: None,
            username: "local".into(),
            credential: "loopback-only".into(),
        });
        let a = peer::Peer::build(true, false, turn()).await?;
        let b = peer::Peer::build(false, false, turn()).await?;
        b.set_remote(false, a.local(true).await?).await?;
        a.set_remote(true, b.local(false).await?).await?;
        tokio::try_join!(a.opened(), b.opened())?;
        stream(a, b, true).await
    }

    async fn loopback(load: bool) -> anyhow::Result<()> {
        let mut a = peer::Peer::new(true, false).await?;
        let b = peer::Peer::new(false, false).await?;
        let mut p = pair::Pair::new()?;
        let offer = a.local(true).await?;
        let (q, incoming) = pair::Pair::accept(&p.invite(&offer)?)?;
        b.set_remote(false, incoming).await?;
        let answer = b.local(false).await?;
        let msg = q.pack(&answer, "answer")?;
        assert!(p.unpack(&msg, "offer").is_err());
        let remote = p.unpack(&msg, "answer")?;
        assert_eq!(p.pin(&offer, &remote)?, q.pin(&answer, &offer)?);
        a.set_remote(true, remote).await?;
        tokio::try_join!(a.opened(), b.opened())?;
        b.send(false, "alive".into()).await?;
        b.send(true, "move".into()).await?;
        for _ in 0..2 {
            let (motion, data) =
                tokio::time::timeout(std::time::Duration::from_secs(3), a.incoming.recv())
                    .await?
                    .unwrap();
            assert_eq!(
                &data[..],
                if motion { b"move".as_slice() } else { b"alive" }
            );
        }
        assert!(
            p.pack(
                &(offer + "a=candidate:1 1 UDP 123 127.0.0.1 9000 typ relay\r\n"),
                "offer"
            )
            .is_err()
        );
        stream(a, b, load).await
    }

    async fn stream(a: peer::Peer, mut b: peer::Peer, load: bool) -> anyhow::Result<()> {
        // High-rate profiles exercise the viewer without changing capture settings.
        let (w, h, mbps) = if load {
            match std::env::var("SWIFTLINK_TEST_MBPS").as_deref() {
                Err(std::env::VarError::NotPresent) | Ok("16") => (1920, 1080, 16),
                Ok("50") => (1920, 1080, 50),
                Ok("100") => (2560, 1440, 100),
                _ => anyhow::bail!("SWIFTLINK_TEST_MBPS must be 16, 50 or 100"),
            }
        } else {
            (640, 360, 0)
        };
        let (ev, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let stats = ev.clone();
        let screen = a.screen.clone();
        let mut send = tokio::spawn(async move {
            if load {
                video::synthetic_motion(screen, w, h, mbps).await
            } else {
                video::capture(screen, ev, false, false).await
            }
        });
        let track = tokio::select! {
            res = &mut send => { res??; anyhow::bail!("Video ended before the track opened") }
            res = tokio::time::timeout(std::time::Duration::from_secs(12), b.remote.recv()) => {
                res?.ok_or_else(|| anyhow::anyhow!("Video track closed"))?
            }
        };
        let (tx, mut frames) = tokio::sync::watch::channel(None);
        assert!(track.codec().capability.rtcp_feedback.iter().any(|f| f.typ == "nack"));
        let receive = tokio::spawn(video::display(track, tx, b.pc.clone(), stats));
        let mut start = tokio::time::Instant::now();
        for i in 0..if load { 301 } else { 12 } {
            tokio::time::timeout(std::time::Duration::from_secs(5), frames.changed()).await??;
            if i == 60 {
                start = tokio::time::Instant::now();
            }
        }
        {
            let f = frames.borrow();
            let f = f.as_ref().unwrap();
            assert_eq!((f.w, f.h, f.pixels.len()), (w, h, (w*h*3/2) as usize));
            if load {
                let fps = 240.0 / start.elapsed().as_secs_f64();
                println!("{h}p loopback after warmup: {fps:.1} decoded fps");
                let mut peak = 0.0_f64;
                while let Ok(event) = rx.try_recv() {
                    if let Event::VideoStats { mbps, received, decoded, missed } = event {
                        println!("RTP {mbps:.1} Mbps, complete {received:.1}, decoded {decoded:.1}, missed {missed}");
                        peak = peak.max(mbps);
                    }
                }
                assert!(peak >= 0.875 * f64::from(mbps));
                assert!(fps >= 58.0);
            }
        }
        send.abort();
        receive.abort();
        a.pc.close().await?;
        b.pc.close().await?;
        Ok(())
    }
}
#[cfg(all(test, any(target_os = "macos", windows)))]
mod cross_test;
#[cfg(windows)]
mod render;
