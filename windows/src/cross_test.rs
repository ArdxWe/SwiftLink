use crate::*;
use anyhow::{Result, bail, ensure};
use std::process::Stdio;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::{mpsc, watch},
    time::{Duration, timeout},
};
async fn one(host: bool) -> Result<()> {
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
                Event::Verify(pin,_)=>{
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
#[tokio::test]
#[ignore]
async fn cross_test() -> Result<()> {
    for host in [true, false] {
        timeout(Duration::from_secs(55), one(host)).await??;
    }
    Ok(())
}
