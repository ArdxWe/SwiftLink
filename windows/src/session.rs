use crate::{
    Action, Event,
    input::{self, Controls},
    pair::{Cloud, Pair},
    peer::Peer,
    video::{self, Frame},
};
use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use std::sync::Arc;
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::{Duration, Instant, timeout},
};
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as State;
pub type Events = mpsc::UnboundedSender<Event>;
pub type Frames = watch::Sender<Option<Arc<Frame>>>;
struct Grant {
    control: bool,
    keys: Controls,
    seq: u64,
}
impl Drop for Grant {
    fn drop(&mut self) {
        self.keys.reset();
    }
}
impl Grant {
    fn apply(&mut self, moving: bool, data: &[u8]) {
        if !self.control {
            return;
        }
        let Ok(e) = serde_json::from_slice::<input::Event>(data) else {
            return;
        };
        if moving && !matches!(e, input::Event::Move { .. }) {
            return;
        }
        if matches!(e, input::Event::Button { .. } | input::Event::Move { .. }) {
            #[derive(serde::Deserialize)]
            struct Position {
                x: f64,
                y: f64,
                seq: u64,
            }
            let Ok(p) = serde_json::from_slice::<Position>(data) else {
                return;
            };
            if !(0.0..=1.).contains(&p.x) || !(0.0..=1.).contains(&p.y) {
                return;
            }
            if p.seq > self.seq {
                self.seq = p.seq;
                if matches!(e, input::Event::Button { .. }) {
                    self.keys.apply(input::Event::Move { x: p.x, y: p.y });
                }
            } else if moving {
                return;
            }
        }
        self.keys.apply(e)
    }
}
async fn pair(
    p: &Peer,
    cloud: &mut Cloud,
    code: Option<String>,
    ev: &Events,
) -> Result<(String, Pair)> {
    if let Some(code) = code {
        let (q, offer) = Pair::accept(&cloud.join(&code).await?)?;
        p.set_remote(false, offer.clone()).await?;
        let answer = p.local(false).await?;
        cloud.answer(&q.pack(&answer, "answer")?).await?;
        Ok((q.pin(&offer, &answer)?, q))
    } else {
        let mut q = Pair::new()?;
        let offer = p.local(true).await?;
        let code = cloud.create().await?;
        ev.send(Event::Code(code))?;
        let answer = q.unpack(&cloud.exchange(&q.invite(&offer)?).await?, "answer")?;
        p.set_remote(true, answer.clone()).await?;
        Ok((q.pin(&offer, &answer)?, q))
    }
}
async fn relay(
    p: &mut Peer,
    cloud: &mut Cloud,
    mut q: Pair,
    host: bool,
    public: bool,
) -> Result<String> {
    p.pc.close().await?;
    let credential = cloud.turn().await?;
    *p = Peer::build(host, public, Some(credential)).await?;
    q.relay = true;
    let (offer, answer) = if host {
        let offer = p.local(true).await?;
        cloud.relay_send(true, q.pack(&offer, "offer")?).await?;
        let answer = q.unpack(&cloud.relay_body().await?, "answer")?;
        p.set_remote(true, answer.clone()).await?;
        (offer, answer)
    } else {
        let offer = q.unpack(&cloud.relay_body().await?, "offer")?;
        p.set_remote(false, offer.clone()).await?;
        let answer = p.local(false).await?;
        cloud.relay_send(false, q.pack(&answer, "answer")?).await?;
        (offer, answer)
    };
    p.opened().await?;
    q.pin(&offer, &answer)
}
pub async fn run(
    mut cloud: Cloud,
    code: Option<String>,
    ev: Events,
    mut rx: mpsc::Receiver<Action>,
    frames: Frames,
    mut stop: watch::Receiver<bool>,
    public: bool,
) -> Result<()> {
    let host = code.is_none();
    let mut p = Peer::new(host, public).await?;
    let result = tokio::select! {
       biased;
       _=stop.changed()=>Ok(()),
       r=async{
           let (mut pin,q)=timeout(Duration::from_secs(180),pair(&p,&mut cloud,code,&ev)).await.context("Code expired")??;
           ev.send(Event::Connecting)?;
           if cloud.retry {
               if !matches!(timeout(Duration::from_secs(12),p.opened()).await,Ok(Ok(()))) {
                   ev.send(Event::Relay)?;
                   pin=timeout(Duration::from_secs(65),relay(&mut p,&mut cloud,q,host,public)).await.context("TURN relay timed out")??;
               }
           } else { p.opened().await?; }
           ev.send(Event::Verify(pin,host))?;
           if !host{p.send(false,"switch-v1".into()).await?;}
           connected(&mut p,host,ev, &mut rx,frames,!public).await
       }=>r
    };
    let _ = p.pc.close().await;
    let _ = timeout(Duration::from_secs(2), cloud.close()).await;
    result
}
async fn connected(
    p: &mut Peer,
    host: bool,
    ev: Events,
    rx: &mut mpsc::Receiver<Action>,
    frames: Frames,
    synthetic: bool,
) -> Result<()> {
    let mut grant = Grant {
        control: false,
        keys: Controls::default(),
        seq: 0,
    };
    let mut started = false;
    let mut video_started = false;
    let mut tasks = JoinSet::new();
    let mut timer = tokio::time::interval(Duration::from_millis(500));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut deadline = Instant::now() + Duration::from_secs(180);
    let mut count = 0;
    loop {
        tokio::select! {
         _=timer.tick()=>{
           ensure!((!host && video_started) || Instant::now()<deadline,"Session timed out");
           ensure!(!matches!(p.pc.connection_state(),State::Disconnected|State::Failed|State::Closed),"Connection lost");
           if !host&&started{p.send(false,"alive".into()).await?;}
           count=0;
         }
         Some(res)=tasks.join_next()=>{res??;bail!("Video stopped")}
         Some(track)=p.remote.recv(),if !host && started && !video_started=>{
           video_started=true;
           tasks.spawn(video::display(track,frames.clone(),p.pc.clone()));
         }
         Some((moving,data))=p.incoming.recv()=>{
           count+=1;ensure!(count<700,"Input rate limit exceeded");
           if host&&started{
               if !moving && data==b"alive"[..]{deadline=Instant::now()+Duration::from_secs(5);}
               else{grant.apply(moving,&data);}
           }else if !host && !moving && (data==b"view"[..]||data==b"control"[..]){
               if !started{deadline=Instant::now()+Duration::from_secs(12);}
               started=true;grant.control=data==b"control"[..];ev.send(Event::Watching(grant.control))?;
           }
         }
         act=rx.recv()=>match act{
           None=>return Ok(()),
           Some(Action::Allow(enabled)) if host=>{
               if !started{
                   started=true;deadline=Instant::now()+Duration::from_secs(6);
                   tasks.spawn(video::capture(p.screen.clone(),ev.clone(),!synthetic,p.relay));
               }
               #[cfg(windows)]
               ensure!(!enabled || input::ready(),"Remote input unavailable");
               grant.keys.reset();grant.control=enabled;
               p.send(false,Bytes::from_static(if enabled{b"control"}else{b"view"})).await?;
               ev.send(Event::Sharing(enabled))?;
           }
           Some(Action::Input(m,data)) if !host && started && grant.control=>p.send(m,data).await?,
           _=>()
         }
        }
    }
}
