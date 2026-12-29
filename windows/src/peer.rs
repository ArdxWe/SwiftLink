use anyhow::{Result, anyhow, ensure};
use bytes::Bytes;
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;
use webrtc::{
    api::{
        APIBuilder, interceptor_registry::register_default_interceptors, media_engine::MediaEngine,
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
        sdp::session_description::RTCSessionDescription,
    },
    rtp_transceiver::{
        RTCRtpTransceiverInit, rtp_codec::*, rtp_transceiver_direction::RTCRtpTransceiverDirection,
    },
    track::{
        track_local::track_local_static_sample::TrackLocalStaticSample, track_remote::TrackRemote,
    },
};
pub struct Peer {
    pub pc: Arc<RTCPeerConnection>,
    pub ctrl: Arc<RTCDataChannel>,
    pub motion: Arc<RTCDataChannel>,
    pub incoming: mpsc::Receiver<(bool, Bytes)>,
    pub screen: Arc<TrackLocalStaticSample>,
    pub remote: mpsc::Receiver<Arc<TrackRemote>>,
}
fn codec(profile: &str) -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: "video/H264".into(),
        clock_rate: 90000,
        sdp_fmtp_line: format!(
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id={profile}"
        ),
        ..Default::default()
    }
}
impl Peer {
    pub async fn new(host: bool, public: bool) -> Result<Self> {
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
        let registry = register_default_interceptors(Registry::new(), &mut m)?;
        let mut settings = SettingEngine::default();
        settings.set_network_types(vec![NetworkType::Udp4, NetworkType::Udp6]);
        settings.set_include_loopback_candidate(!public);
        let api = APIBuilder::new()
            .with_media_engine(m)
            .with_interceptor_registry(registry)
            .with_setting_engine(settings)
            .build();
        let mut config = RTCConfiguration::default();
        if public {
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
        let (tx, incoming) = mpsc::channel(512);
        for (is_move, ch) in [(false, &ctrl), (true, &motion)] {
            let tx = tx.clone();
            ch.on_message(Box::new(move |msg| {
                if msg.data.len() <= 256 {
                    let _ = tx.try_send((is_move, msg.data));
                }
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
            pc.on_track(Box::new(move |track, _, _| {
                let _ = video.try_send(track);
                Box::pin(async {})
            }));
        }
        Ok(Self {
            pc,
            ctrl,
            motion,
            incoming,
            screen,
            remote,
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
        let _ = tokio::time::timeout(Duration::from_secs(6), gathered.recv()).await;
        Ok(self
            .pc
            .local_description()
            .await
            .ok_or_else(|| anyhow!("无法获取直连地址"))?
            .sdp)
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
        for _ in 0..350 {
            if self.ctrl.ready_state() == RTCDataChannelState::Open
                && self.motion.ready_state() == RTCDataChannelState::Open
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await
        }
        Err(anyhow!("无法建立 UDP 直连，请尝试其他网络"))
    }
    pub async fn send(&self, moving: bool, data: Bytes) -> Result<()> {
        let ch = if moving { &self.motion } else { &self.ctrl };
        ensure!(ch.ready_state() == RTCDataChannelState::Open, "连接已断开");
        if !moving || ch.buffered_amount().await < 4096 {
            ch.send(&data).await?;
        }
        Ok(())
    }
}
