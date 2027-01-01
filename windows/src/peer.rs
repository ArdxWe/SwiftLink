use anyhow::{Result, anyhow, ensure};
use bytes::Bytes;
use std::{sync::Arc, time::Duration};
use tokio::sync::{Notify, mpsc};
use webrtc::{
    api::{
        APIBuilder, interceptor_registry::{configure_rtcp_reports, register_default_interceptors},
        media_engine::MediaEngine,
        setting_engine::SettingEngine,
    },
    data_channel::{
        RTCDataChannel, data_channel_init::RTCDataChannelInit,
        data_channel_state::RTCDataChannelState,
    },
    ice::network_type::NetworkType,
    ice_transport::ice_server::RTCIceServer,
    interceptor::registry::Registry,
    peer_connection::{
        RTCPeerConnection, configuration::RTCConfiguration,
        peer_connection_state::RTCPeerConnectionState,
        sdp::session_description::RTCSessionDescription,
    },
    rtp_transceiver::{
        RTCPFeedback, RTCRtpTransceiverInit, rtp_codec::*,
        rtp_transceiver_direction::RTCRtpTransceiverDirection,
    },
    track::{
        track_local::track_local_static_sample::TrackLocalStaticSample, track_remote::TrackRemote,
    },
};
pub struct Peer {
    pub relay: bool,
    public: bool,
    pub pc: Arc<RTCPeerConnection>,
    pub ctrl: Arc<RTCDataChannel>,
    pub motion: Arc<RTCDataChannel>,
    pub incoming: mpsc::Receiver<(bool, Bytes)>,
    pub screen: Arc<TrackLocalStaticSample>,
    pub remote: mpsc::Receiver<Arc<TrackRemote>>,
    opened_notify: Arc<Notify>,
    candidate_notify: Arc<Notify>,
}
fn codec(profile: &str) -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: "video/H264".into(),
        clock_rate: 90000,
        sdp_fmtp_line: format!(
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id={profile}"
        ),
        rtcp_feedback: vec![
            RTCPFeedback {
                typ: "goog-remb".into(),
                parameter: String::new(),
            },
            RTCPFeedback {
                typ: "transport-cc".into(),
                parameter: String::new(),
            },
            RTCPFeedback {
                typ: "ccm".into(),
                parameter: "fir".into(),
            },
            RTCPFeedback {
                typ: "nack".into(),
                parameter: String::new(),
            },
            RTCPFeedback {
                typ: "nack".into(),
                parameter: "pli".into(),
            },
        ],
        ..Default::default()
    }
}
impl Peer {
    pub async fn new(host: bool, public: bool) -> Result<Self> {
        Self::build(host, public, None).await
    }
    pub async fn build(host: bool, public: bool, turn: Option<crate::pair::Turn>) -> Result<Self> {
        let mut m = MediaEngine::default();
        for (pt, profile) in [(102, "42e033"), (104, "640c33")] {
            m.register_codec(
                RTCRtpCodecParameters {
                    capability: codec(profile),
                    payload_type: pt,
                    ..Default::default()
                },
                RTPCodecType::Video,
            )?;
        }
        let registry = if host {
            register_default_interceptors(Registry::new(), &mut m)?
        } else {
            // This client only receives video. LiveVideo requests retransmission
            // while a picture is still useful, instead of the 100 ms NACK timer.
            // codec() above already advertises NACK, PLI and transport-cc.
            m.register_header_extension(
                RTCRtpHeaderExtensionCapability {
                    uri: webrtc::sdp::extmap::TRANSPORT_CC_URI.to_owned(),
                },
                RTPCodecType::Video,
                None,
            )?;
            let mut registry = configure_rtcp_reports(Registry::new());
            let feedback = webrtc::interceptor::twcc::receiver::Receiver::builder()
                .with_interval(Duration::from_millis(50));
            registry.add(Box::new(feedback));
            registry
        };
        let mut settings = SettingEngine::default();
        settings.set_network_types(vec![NetworkType::Udp4, NetworkType::Udp6]);
        settings.set_include_loopback_candidate(!public);
        let api = APIBuilder::new()
            .with_media_engine(m)
            .with_interceptor_registry(registry)
            .with_setting_engine(settings)
            .build();
        let relay = turn.is_some();
        let mut config = RTCConfiguration::default();
        if let Some(turn) = turn {
            config.ice_transport_policy =
                webrtc::peer_connection::policy::ice_transport_policy::RTCIceTransportPolicy::Relay;
            let urls = if let Some(endpoint) = &turn.endpoint {
                vec![endpoint.url()?]
            } else {
                ensure!(turn.provider.is_none(), "Relay address missing");
                vec![
                    "turn:turn.cloudflare.com:3478?transport=udp".to_owned(),
                    "turn:turn.cloudflare.com:443?transport=udp".to_owned(),
                ]
            };
            #[cfg(test)]
            let urls = if !public && turn.endpoint.is_none() {
                vec!["turn:127.0.0.1:13478?transport=udp".to_owned()]
            } else {
                urls
            };
            config.ice_servers.push(RTCIceServer {
                urls,
                username: turn.username,
                credential: turn.credential,
            });
        } else if public {
            config.ice_servers.push(RTCIceServer {
                urls: vec!["stun:stun.cloudflare.com:3478".to_string()],
                ..Default::default()
            });
        }
        let pc = Arc::new(api.new_peer_connection(config).await?);
        let ctrl = pc
            .create_data_channel(
                "control",
                Some(RTCDataChannelInit {
                    negotiated: Some(0),
                    ..Default::default()
                }),
            )
            .await?;
        let motion = pc
            .create_data_channel(
                "pointer",
                Some(RTCDataChannelInit {
                    negotiated: Some(2),
                    ordered: Some(false),
                    max_retransmits: Some(0),
                    ..Default::default()
                }),
            )
            .await?;
        let opened_notify = Arc::new(Notify::new());
        let candidate_notify = Arc::new(Notify::new());
        {
            let notify = opened_notify.clone();
            pc.on_peer_connection_state_change(Box::new(move |_| {
                notify.notify_waiters();
                Box::pin(async {})
            }));
        }
        {
            let notify = candidate_notify.clone();
            pc.on_ice_candidate(Box::new(move |_| {
                notify.notify_waiters();
                Box::pin(async {})
            }));
        }
        let (tx, incoming) = mpsc::channel(512);
        for (is_move, ch) in [(false, &ctrl), (true, &motion)] {
            let tx = tx.clone();
            ch.on_message(Box::new(move |msg| {
                if msg.data.len() <= 256 {
                    let _ = tx.try_send((is_move, msg.data));
                }
                Box::pin(async {})
            }));
            let notify = opened_notify.clone();
            ch.on_open(Box::new(move || {
                notify.notify_waiters();
                Box::pin(async {})
            }));
        }
        let screen = Arc::new(TrackLocalStaticSample::new(
            codec("42e033"),
            "screen".into(),
            "desktop".into(),
        ));
        let (video, remote) = mpsc::channel(1);
        if host {
            let t = pc
                .add_transceiver_from_track(
                    screen.clone(),
                    Some(RTCRtpTransceiverInit {
                        direction: RTCRtpTransceiverDirection::Sendonly,
                        send_encodings: vec![],
                    }),
                )
                .await?;
            let sender = t.sender().await;
            tokio::spawn(async move { while sender.read_rtcp().await.is_ok() {} });
        } else {
            pc.on_track(Box::new(move |track, receiver, _| {
                // Reading sender reports drives the RTCP interceptor that
                // fills in the LSR/DLSR fields used for round-trip estimates.
                tokio::spawn(async move { while receiver.read_rtcp().await.is_ok() {} });
                let _ = video.try_send(track);
                Box::pin(async {})
            }));
        }
        Ok(Self {
            relay,
            public,
            pc,
            ctrl,
            motion,
            incoming,
            screen,
            remote,
            opened_notify,
            candidate_notify,
        })
    }
    pub async fn local(&self, host: bool) -> Result<String> {
        let desc = if host {
            self.pc.create_offer(None).await?
        } else {
            self.pc.create_answer(None).await?
        };
        let mut gathered = self.pc.gathering_complete_promise().await;
        self.pc.set_local_description(desc).await?;
        let max_wait = Duration::from_secs(if self.relay { 10 } else { 6 });
        let deadline = tokio::time::Instant::now() + max_wait;
        let needle = if self.relay { " typ relay" } else { " typ srflx" };
        let mut mapped_deadline: Option<tokio::time::Instant> = None;
        loop {
            // Register before reading SDP so a candidate that arrives in between still wakes us.
            let mut notified = std::pin::pin!(self.candidate_notify.notified());
            notified.as_mut().enable();
            if self.public && mapped_deadline.is_none() {
                if let Some(local) = self.pc.local_description().await {
                    if local.sdp.contains(needle) {
                        // Allow a short window for extra interface candidates, matching macOS.
                        mapped_deadline = Some(
                            (tokio::time::Instant::now() + Duration::from_millis(500))
                                .min(deadline),
                        );
                    }
                }
            }
            let stop_at = mapped_deadline.unwrap_or(deadline);
            if tokio::time::Instant::now() >= stop_at {
                break;
            }
            tokio::select! {
                _ = gathered.recv() => break,
                _ = &mut notified => {}
                _ = tokio::time::sleep_until(stop_at) => break,
            }
        }
        let sdp = self
            .pc
            .local_description()
            .await
            .ok_or_else(|| anyhow!("Failed to gather network addresses"))?
            .sdp;
        ensure!(!self.relay || sdp.contains(" typ relay"), "Failed to allocate TURN relay");
        Ok(sdp)
    }
    pub async fn set_remote(&self, host: bool, s: String) -> Result<()> {
        let desc = if host {
            RTCSessionDescription::answer(s)?
        } else {
            RTCSessionDescription::offer(s)?
        };
        self.pc.set_remote_description(desc).await?;
        Ok(())
    }
    pub async fn opened(&self) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(35);
        loop {
            let notified = self.opened_notify.notified();
            if self.ctrl.ready_state() == RTCDataChannelState::Open
                && self.motion.ready_state() == RTCDataChannelState::Open
            {
                return Ok(());
            }
            ensure!(
                !matches!(
                    self.pc.connection_state(),
                    RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed
                ),
                "Connection closed"
            );
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(anyhow!("Connection timed out"));
            }
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep(Duration::from_millis(250).min(deadline - now)) => {}
            }
        }
    }
    pub async fn send(&self, moving: bool, data: Bytes) -> Result<()> {
        let ch = if moving { &self.motion } else { &self.ctrl };
        ensure!(ch.ready_state() == RTCDataChannelState::Open, "Connection closed");
        if !moving || ch.buffered_amount().await < 4096 {
            ch.send(&data).await?;
        }
        Ok(())
    }
}
