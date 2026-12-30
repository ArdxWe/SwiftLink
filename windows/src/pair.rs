use anyhow::{Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B};
use ring::{
    aead::*,
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0; N];
    SystemRandom::new()
        .fill(&mut out)
        .map_err(|_| anyhow!("System RNG unavailable"))?;
    Ok(out)
}
fn key(k: &[u8]) -> Result<LessSafeKey> {
    Ok(LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, k).map_err(|_| anyhow!("Invalid key format"))?,
    ))
}
fn seal(k: &[u8], aad: &str, plain: &str) -> Result<String> {
    let iv = random::<12>()?;
    let mut v = plain.as_bytes().to_vec();
    key(k)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(iv),
            Aad::from(aad.as_bytes()),
            &mut v,
        )
        .map_err(|_| anyhow!("Encryption failed"))?;
    Ok(B.encode([iv.as_slice(), &v].concat()))
}
fn open(k: &[u8], aad: &str, text: &str) -> Result<String> {
    ensure!((38..=46000).contains(&text.len()), "Invalid pairing payload");
    let mut v = B.decode(text)?;
    let (iv, msg) = v.split_at_mut(12);
    let data = key(k)?
        .open_in_place(
            Nonce::assume_unique_for_key(iv.try_into()?),
            Aad::from(aad.as_bytes()),
            msg,
        )
        .map_err(|_| anyhow!("Pairing verification failed"))?;
    Ok(String::from_utf8(data.to_vec())?)
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
#[derive(Serialize, Deserialize)]
struct Envelope {
    deadline: u64,
    sdp: String,
}
pub struct Pair {
    secret: [u8; 32],
    pub relay: bool,
    deadline: u64,
}
impl Pair {
    pub fn new() -> Result<Self> {
        Ok(Self {
            secret: random()?,
            relay: false,
            deadline: now() + 180000,
        })
    }
    pub fn invite(&self, sdp: &str) -> Result<String> {
        Ok(format!(
            "SL1.{}.{}",
            B.encode(self.secret),
            self.pack(sdp, "offer")?
        ))
    }
    pub fn accept(inv: &str) -> Result<(Self, String)> {
        let mut parts = inv.split('.');
        ensure!(parts.next() == Some("SL1"), "Invitation version mismatch");
        let secret = B
            .decode(parts.next().unwrap_or(""))?
            .try_into()
            .map_err(|_| anyhow!("Invalid invitation"))?;
        let mut p = Self {
            secret,
            relay: false,
            deadline: now() + 180000,
        };
        let sdp = p.unpack(parts.next().unwrap_or(""), "offer")?;
        ensure!(parts.next().is_none(), "Invalid invitation");
        Ok((p, sdp))
    }
    pub fn pack(&self, sdp: &str, kind: &str) -> Result<String> {
        validate(sdp, kind, self.relay)?;
        let deadline = if self.relay {
            self.deadline.max(now() + 90000)
        } else {
            self.deadline
        };
        seal(
            &self.secret,
            &self.tag(kind),
            &serde_json::to_string(&Envelope {
                deadline,
                sdp: sdp.into(),
            })?,
        )
    }
    fn tag(&self, kind: &str) -> String {
        if self.relay {
            format!("relay-{kind}")
        } else {
            kind.into()
        }
    }
    pub fn unpack(&mut self, msg: &str, kind: &str) -> Result<String> {
        let e: Envelope = serde_json::from_str(&open(&self.secret, &self.tag(kind), msg)?)?;
        ensure!(
            e.deadline > now() && e.deadline <= now() + 210000,
            "Code expired or clocks out of sync"
        );
        self.deadline = self.deadline.min(e.deadline);
        validate(&e.sdp, kind, self.relay)?;
        Ok(e.sdp)
    }
    pub fn pin(&self, a: &str, b: &str) -> Result<String> {
        let mut fps = [fingerprint(a)?, fingerprint(b)?];
        fps.sort();
        let hash = digest(
            &SHA256,
            format!("{}|{}|{}", B.encode(self.secret), fps[0], fps[1]).as_bytes(),
        );
        Ok(format!(
            "{:06}",
            u32::from_be_bytes(hash.as_ref()[..4].try_into()?) % 1000000
        ))
    }
}
fn fingerprint(s: &str) -> Result<&str> {
    let mut lines = s
        .lines()
        .filter_map(|l| l.strip_prefix("a=fingerprint:sha-256 "));
    let fp = lines.next().ok_or_else(|| anyhow!("Missing peer fingerprint"))?;
    ensure!(lines.all(|x| x == fp), "Fingerprint mismatch");
    Ok(fp)
}
fn validate(s: &str, kind: &str, relay: bool) -> Result<()> {
    fingerprint(s)?;
    let dir = if kind == "offer" {
        "a=sendonly"
    } else {
        "a=recvonly"
    };
    ensure!(
        s.len() <= 24000
            && s.lines().filter(|l| l.starts_with("m=")).count() == 2
            && s.contains("m=video ")
            && s.contains("m=application ")
            && s.lines().any(|l| l == dir),
        "Incompatible media or control channel"
    );
    let mut seen = false;
    for l in s.lines().filter(|l| l.starts_with("a=candidate:")) {
        let f: Vec<_> = l.split_whitespace().collect();
        ensure!(
            f.len() >= 8
                && f[2].eq_ignore_ascii_case("udp")
                && f[6] == "typ"
                && (if relay {
                    f[7] == "relay"
                } else {
                    matches!(f[7], "host" | "srflx" | "prflx")
                }),
            "Candidate does not match transport mode"
        );
        seen = true
    }
    ensure!(seen, "No usable network candidates");
    Ok(())
}
use ring::{
    agreement::{EphemeralPrivateKey, UnparsedPublicKey, X25519, agree_ephemeral},
    hkdf::{HKDF_SHA256, Salt},
};

#[derive(Deserialize)]
pub struct Turn {
    pub provider: Option<String>,
    pub endpoint: Option<crate::relay_config::RelayEndpoint>,
    pub username: String,
    pub credential: String,
}
pub struct Cloud {
    pub retry: bool,
    url: reqwest::Url,
    client: reqwest::Client,
    token: Option<String>,
    ephemeral: Option<EphemeralPrivateKey>,
    public: Vec<u8>,
}
impl Cloud {
    pub fn new() -> Result<Self> {
        let ephemeral = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new())
            .map_err(|_| anyhow!("Failed to generate key"))?;
        let public = ephemeral
            .compute_public_key()
            .map_err(|_| anyhow!("Failed to compute public key"))?
            .as_ref()
            .to_vec();
        Ok(Self {
            url: reqwest::Url::parse("https://swiftlink-private.ardxwe.workers.dev/pair")?,
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            ephemeral: Some(ephemeral),
            public,
            token: None,
            retry: false,
        })
    }
    fn wrapping_key(&mut self, encoded: &str, host: bool) -> Result<[u8; 32]> {
        let remote = B.decode(encoded)?;
        let private = self
            .ephemeral
            .take()
            .ok_or_else(|| anyhow!("Ephemeral key already used"))?;
        let peer = UnparsedPublicKey::new(&X25519, &remote);
        let info = if host {
            [self.public.as_slice(), remote.as_slice()]
        } else {
            [remote.as_slice(), self.public.as_slice()]
        };
        let mut key = [0; 32];
        agree_ephemeral(private, &peer, |secret| {
            Salt::new(HKDF_SHA256, b"SwiftLink pairing")
                .extract(secret)
                .expand(&info, HKDF_SHA256)?
                .fill(&mut key)
        })
        .and_then(|r| r)
        .map_err(|_| anyhow!("Invalid peer key"))?;
        Ok(key)
    }
    async fn call(&self, op: &str, mut obj: Value) -> Result<Value> {
        obj["op"] = json!(op);
        let mut request = self.client.post(self.url.clone()).json(&obj);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token)
        }
        let mut r = request
            .send()
            .await
            .map_err(|_| anyhow!("Signaling service unreachable"))?;
        match r.status().as_u16() {
            200 => (),
            403 | 404 | 410 => bail!("Invalid, used, or expired code"),
            429 => bail!("Too many requests, try again shortly"),
            _ => bail!("Signaling service unavailable"),
        }
        let mut buf = vec![];
        while let Some(c) = r.chunk().await? {
            ensure!(buf.len() + c.len() < 50000, "Invalid response");
            buf.extend_from_slice(&c)
        }
        Ok(serde_json::from_slice(&buf)?)
    }
    async fn begin(&mut self, op: &str, code: Option<&str>) -> Result<Value> {
        let res = self
            .call(
                op,
                json!({"turn":"3","key":B.encode(&self.public),"code":code}),
            )
            .await?;
        let token = field(&res, "token")?;
        ensure!(
            token.len() == 36 && token.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
            "Invalid session token"
        );
        self.retry = res["retry"] == true;
        self.token = Some(token);
        Ok(res)
    }
    pub async fn create(&mut self) -> Result<String> {
        let code = field(&self.begin("create", None).await?, "code")?;
        ensure!(
            code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()),
            "Invalid pairing code"
        );
        Ok(code)
    }
    pub async fn join(&mut self, code: &str) -> Result<String> {
        let res = self.begin("join", Some(code)).await?;
        let key = self.wrapping_key(&field(&res, "key")?, false)?;
        open(&key, "", &self.poll("body").await?)
    }
    async fn poll(&mut self, k: &str) -> Result<String> {
        loop {
            let res = self.call("poll", json!({})).await?;
            self.retry |= res["retry"] == true;
            if let Some(value) = res[k].as_str() {
                return Ok(value.into());
            }
            tokio::time::sleep(Duration::from_millis(850)).await;
        }
    }
    pub async fn exchange(&mut self, invite: &str) -> Result<String> {
        let other = self.poll("key").await?;
        let key = self.wrapping_key(&other, true)?;
        self.call("offer", json!({"body":seal(&key,"",invite)?}))
            .await?;
        let body = self.poll("body").await?;
        if !self.retry {
            self.token = None;
        }
        Ok(body)
    }
    pub async fn turn(&self) -> Result<Turn> {
        for _ in 0..36 {
            let r = self.call("turn", json!({})).await?;
            if r["waiting"] != true {
                let turn: Turn = serde_json::from_value(r["turn"].clone())
                    .map_err(|_| anyhow!("Direct failed; relay unavailable"))?;
                ensure!(
                    !turn.username.is_empty() && !turn.credential.is_empty(),
                    "Direct failed; relay unavailable"
                );
                return Ok(turn);
            }
            tokio::time::sleep(Duration::from_millis(650)).await;
        }
        bail!("Timed out waiting for peer to switch to relay")
    }
    pub async fn relay_body(&mut self) -> Result<String> {
        self.poll("body").await
    }
    pub async fn relay_send(&self, host: bool, body: String) -> Result<()> {
        self.call(
            if host { "relayOffer" } else { "relayAnswer" },
            json!({"body":body}),
        )
        .await?;
        Ok(())
    }
    pub async fn answer(&self, msg: &str) -> Result<()> {
        self.call("answer", json!({"body":msg})).await?;
        Ok(())
    }
    pub async fn close(&self) {
        if self.token.is_some() {
            let _ = self.call("close", json!({})).await;
        }
    }
}
fn field(res: &Value, k: &str) -> Result<String> {
    Ok(res[k]
        .as_str()
        .ok_or_else(|| anyhow!("Incomplete signaling response"))?
        .into())
}
#[cfg(test)]
impl Cloud {
    pub fn local() -> Result<Self> {
        let mut c = Self::new()?;
        let port = std::env::var("SWIFTLINK_TEST_PORT")?.parse::<u16>()?;
        if port != 0 {
            c.url = reqwest::Url::parse(&format!("http://127.0.0.1:{port}/pair"))?;
            c.client = reqwest::Client::builder().no_proxy().build()?;
        }
        Ok(c)
    }
}
