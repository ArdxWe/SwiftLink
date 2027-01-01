#[cfg(target_os = "macos")]
use crate::*;
use anyhow::Result;
#[cfg(target_os = "macos")]
use anyhow::{bail, ensure};
#[cfg(target_os = "macos")]
use std::process::Stdio;
use tokio::time::Duration;
#[cfg(target_os = "macos")]
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::{mpsc, watch},
    time::timeout,
};
#[cfg(target_os = "macos")]
async fn one(host: bool) -> Result<()> {
    let mut relayed = false;
    let mut cmd = tokio::process::Command::new(std::env::var("MAC_PEER")?);
    cmd.kill_on_drop(true)
        .env_remove("ALL_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("HTTP_PROXY")
        .arg("--smoke")
        .stdout(Stdio::piped());
    let start = |cmd: &mut tokio::process::Command| -> Result<_> {
        let mut proc = cmd.spawn()?;
        let lines = BufReader::new(proc.stdout.take().unwrap()).lines();
        Ok((proc, lines))
    };
    let mut mac = None;
    let code = if host {
        None
    } else {
        let (mut child, mut lines) = start(&mut cmd)?;
        let line = lines.next_line().await?.unwrap_or_default();
        ensure!(
            line.starts_with("CODE "),
            "Mac create: {line} {:?}",
            child.try_wait()?
        );
        mac = Some((child, lines));
        Some(line[5..].into())
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (actions, inputs) = mpsc::channel(16);
    let (frames, mut v) = watch::channel(None);
    let (stop, signal) = watch::channel(false);
    let mut task = tokio::spawn(session::run(
        pair::Cloud::local()?,
        code,
        tx,
        inputs,
        frames,
        signal,
        false,
    ));
    let (mut child, mut lines) = if let Some(m) = mac {
        m
    } else {
        let Some(Event::Code(c)) = rx.recv().await else {
            task.await??;
            bail!("no code")
        };
        start(cmd.env("RUST_CODE", c))?
    };
    loop {
        tokio::select! {
            result=&mut task=>{result??;bail!("disconnected")}
            Some(e)=rx.recv()=>match e{
                Event::Relay=>{eprintln!("Rust retrying via TURN");relayed=true},
                Event::Verify(pin,_)=>{
                    ensure!(relayed == (std::env::var("SWIFTLINK_TEST_RELAY").as_deref() == Ok("1")),"route mismatch");
                    let l=lines.next_line().await?.unwrap_or_default();
                    ensure!(l==format!("PIN {pin}"),"PIN mismatch or Mac error: {l}");
                    if host{actions.send(Action::Allow(false)).await?;}
                }
                Event::Watching(false)=>{for _ in 0..10{v.changed().await?}break}
                Event::Sharing(false)=>{let line=lines.next_line().await?.unwrap_or_default();ensure!(child.wait().await?.success(),"Mac: {line}");break}
                _=>()
            }
        }
    }
    stop.send_replace(true);
    task.await??;
    eprintln!("PASS Swift ↔ Rust pairing, matching PIN and H.264 video (Rust host={host})");
    Ok(())
}
#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore]
async fn cross_test() -> Result<()> {
    let _server = if std::env::var("SWIFTLINK_TEST_RELAY").as_deref() == Ok("1")
        && std::env::var("SWIFTLINK_LIVE_RELAY").as_deref() != Ok("1")
    {
        Some(local_turn().await?)
    } else {
        None
    };
    for host in [true, false] {
        timeout(Duration::from_secs(55), one(host)).await??;
    }
    Ok(())
}

// Only runs in the ignored cross-platform test. Both listener and allocations stay on loopback.
pub(super) async fn local_turn() -> Result<webrtc::turn::server::Server> {
    use std::{net::SocketAddr, sync::Arc};
    use webrtc::{
        turn::{
            auth::{AuthHandler, generate_auth_key},
            relay::relay_static::RelayAddressGeneratorStatic,
            server::{
                Server,
                config::{ConnConfig, ServerConfig},
            },
        },
        util::vnet::net::Net,
    };
    struct Auth;
    impl AuthHandler for Auth {
        fn auth_handle(
            &self,
            user: &str,
            realm: &str,
            _: SocketAddr,
        ) -> std::result::Result<Vec<u8>, webrtc::turn::Error> {
            if user != "local" {
                return Err(webrtc::turn::Error::ErrFakeErr);
            }
            Ok(generate_auth_key(user, realm, "loopback-only").to_vec())
        }
    }
    let conn = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:13478").await?);
    Ok(Server::new(ServerConfig {
        conn_configs: vec![ConnConfig {
            conn,
            relay_addr_generator: Box::new(RelayAddressGeneratorStatic {
                relay_address: "127.0.0.1".parse()?,
                address: "127.0.0.1".into(),
                net: Arc::new(Net::new(None)),
            }),
        }],
        realm: "localhost".into(),
        auth_handler: Arc::new(Auth),
        channel_bind_timeout: Duration::ZERO,
        alloc_close_notify: None,
    })
    .await?)
}
