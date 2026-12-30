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
        let mut a = peer::Peer::new(true, false).await?;
        let mut b = peer::Peer::new(false, false).await?;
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
        let (ev, _rx) = tokio::sync::mpsc::unbounded_channel();
        let send = tokio::spawn(video::capture(a.screen.clone(), ev, false, false));
        let track = tokio::time::timeout(std::time::Duration::from_secs(6), b.remote.recv())
            .await?
            .unwrap();
        let (tx, mut frames) = tokio::sync::watch::channel(None);
        let receive = tokio::spawn(video::display(track, tx, b.pc.clone()));
        for _ in 0..12 {
            tokio::time::timeout(std::time::Duration::from_secs(5), frames.changed()).await??;
        }
        {
            let f = frames.borrow();
            let f = f.as_ref().unwrap();
            assert_eq!((f.w, f.h, f.pixels.len()), (640, 360, 640 * 360 * 3 / 2));
        }
        send.abort();
        receive.abort();
        a.pc.close().await?;
        b.pc.close().await?;
        Ok(())
    }
}
#[cfg(all(test, target_os = "macos"))]
mod cross_test;
#[cfg(windows)]
mod render;
