use anyhow::{Result, ensure};
use serde::Deserialize;
use std::net::Ipv4Addr;

#[derive(Deserialize)]
pub struct RelayEndpoint {
    host: Ipv4Addr,
    port: u16,
}

impl RelayEndpoint {
    pub fn url(&self) -> Result<String> {
        ensure!(self.port != 0, "Invalid relay port");
        Ok(format!("turn:{}:{}?transport=udp", self.host, self.port))
    }
}

#[test]
fn relay_settings() {
    fn parse(s: &str) -> Result<String> {
        serde_json::from_str::<RelayEndpoint>(s)?.url()
    }
    assert_eq!(
        parse(r#"{"host":"192.0.2.5","port":4567}"#).unwrap(),
        "turn:192.0.2.5:4567?transport=udp"
    );
    for bad in [
        r#"{"host":"192.0.2.5","port":0}"#,
        r#"{"host":"192.0.2.5","port":65536}"#,
        r#"{"host":"192.0.2.5?transport=tcp","port":3478}"#,
        "{}",
    ] {
        assert!(parse(bad).is_err());
    }
}
