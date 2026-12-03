//! gluetun's control server: tunnel status, public IP, country and forwarded port.
//!
//! The guard only treats the tunnel as green when the control server says the VPN is
//! running **and** it reports a public IP. A missing public IP is not "probably fine".
//!
//! gluetun ≥ 3.40 makes every control route private by default, so SAIL sends the API
//! key from `secrets/gluetun-control.key` as `X-API-Key`. A refused request reads as
//! `down`, never as green.
use crate::media::{MediaError, VpnState, VpnStatus, now_rfc3339};
use serde_json::Value;
use url::Url;

/// A configured gluetun control server.
#[derive(Debug, Clone)]
pub struct GluetunClient {
    base: Url,
    http: reqwest::Client,
    api_key: Option<String>,
}

impl GluetunClient {
    pub fn new(base: &str, http: reqwest::Client) -> Result<Self, MediaError> {
        let base = Url::parse(&format!("{}/", base.trim_end_matches('/')))
            .map_err(|_| MediaError::BadRequest("The VPN control URL is not valid.".into()))?;
        Ok(Self {
            base,
            http,
            api_key: None,
        })
    }

    /// Authenticate control requests with gluetun's `apikey` role.
    pub fn with_api_key(mut self, key: Option<String>) -> Self {
        self.api_key = key.filter(|key| !key.trim().is_empty());
        self
    }

    async fn get(&self, path: &str) -> Result<Value, MediaError> {
        let url = self.base.join(path.trim_start_matches('/')).map_err(|_| {
            MediaError::Upstream("The VPN control server returned a bad URL.".into())
        })?;
        let mut request = self.http.get(url);
        if let Some(key) = &self.api_key {
            request = request.header("X-API-Key", key);
        }
        let response = request.send().await.map_err(|error| {
            if error.is_connect() || error.is_timeout() {
                MediaError::Unreachable("The VPN control server did not answer.".into())
            } else {
                MediaError::Upstream("The VPN control request failed.".into())
            }
        })?;
        if !response.status().is_success() {
            return Err(MediaError::Upstream(format!(
                "The VPN control server answered {}.",
                response.status()
            )));
        }
        response.json().await.map_err(|_| {
            MediaError::Upstream("The VPN control server returned unreadable JSON.".into())
        })
    }

    /// The current state; any transport failure is reported as `down`.
    pub async fn status(&self) -> VpnState {
        let Ok(vpn) = self.get("/v1/vpn/status").await else {
            return VpnState::down();
        };
        let status = vpn
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("stopped");
        let mut state = VpnState {
            state: match status {
                "running" => VpnStatus::Connecting,
                "starting" => VpnStatus::Connecting,
                _ => VpnStatus::Down,
            },
            public_ip: None,
            country: None,
            server: None,
            port_forwarded: None,
            checked_at: now_rfc3339(),
        };
        if status == "running"
            && let Ok(public) = self.get("/v1/publicip/ip").await
        {
            state.public_ip = public
                .get("public_ip")
                .and_then(Value::as_str)
                .map(str::to_owned);
            state.country = public
                .get("country")
                .and_then(Value::as_str)
                .map(str::to_owned);
            state.server = public
                .get("server")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if state.public_ip.is_some() {
            state.state = VpnStatus::Connected;
        } else if status == "running" {
            state.state = VpnStatus::Down;
        }
        if state.state == VpnStatus::Connected
            && let Some(port) = self.forwarded_port().await
        {
            state.port_forwarded = port
                .get("port")
                .and_then(Value::as_i64)
                .filter(|port| *port > 0 && *port <= i64::from(u16::MAX))
                .map(|port| port as i32);
        }
        state
    }

    /// `/v1/portforward` since gluetun 3.41; the old OpenVPN route is the fallback.
    async fn forwarded_port(&self) -> Option<Value> {
        match self.get("/v1/portforward").await {
            Ok(value) => Some(value),
            Err(_) => self.get("/v1/openvpn/portforwarded").await.ok(),
        }
    }
}
