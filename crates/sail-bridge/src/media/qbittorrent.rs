//! qBittorrent adapter. One login cookie, torrents in the `movies`/`tv` categories,
//! stop/start on v5 with a pause/resume fallback for v4, and explicit save paths.
//!
//! Every request carries the WebUI `Referer`; qBittorrent needs it for API auth.
use crate::media::{
    Download, DownloadKind, DownloadState, Health, MediaError, MediaSettings, now_rfc3339,
};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use url::Url;

const CATEGORY_MOVIES: &str = "movies";
const CATEGORY_TV: &str = "tv";
const MOVIES_PATH: &str = "/downloads/movies";
const TV_ROOT: &str = "/downloads/tv";

/// A configured qBittorrent WebUI.
#[derive(Debug, Clone)]
pub struct QbittorrentClient {
    base: Url,
    user: String,
    password: String,
    http: reqwest::Client,
    cookie: Arc<Mutex<Option<String>>>,
    major: Arc<Mutex<Option<u8>>>,
}

impl QbittorrentClient {
    pub fn new(
        base: &str,
        user: String,
        password: String,
        http: reqwest::Client,
    ) -> Result<Self, MediaError> {
        let base = Url::parse(&format!("{}/", base.trim_end_matches('/')))
            .map_err(|_| MediaError::BadRequest("The qBittorrent URL is not valid.".into()))?;
        if base.scheme() != "http" && base.scheme() != "https" {
            return Err(MediaError::BadRequest(
                "The qBittorrent URL must start with http:// or https://.".into(),
            ));
        }
        Ok(Self {
            base,
            user,
            password,
            http,
            cookie: Arc::new(Mutex::new(None)),
            major: Arc::new(Mutex::new(None)),
        })
    }

    fn referer(&self) -> String {
        self.base.to_string()
    }

    async fn login(&self) -> Result<String, MediaError> {
        let body = form(&[
            ("username", self.user.as_str()),
            ("password", self.password.as_str()),
        ]);
        let url = self
            .base
            .join("api/v2/auth/login")
            .map_err(|_| MediaError::Upstream("qBittorrent returned a bad URL.".into()))?;
        let response = self
            .http
            .post(url)
            .header("referer", self.referer())
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(request_error)?;
        let status = response.status();
        let headers = response.headers().clone();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() || text.trim().eq_ignore_ascii_case("fails.") {
            return Err(MediaError::NotConfigured(
                "qBittorrent rejected its password; update secrets/qbittorrent.key.".into(),
            ));
        }
        let cookie = session_cookie(
            headers
                .get_all(reqwest::header::SET_COOKIE)
                .iter()
                .filter_map(|value| value.to_str().ok()),
        )
        .ok_or_else(|| {
            MediaError::Upstream("qBittorrent did not return a session cookie.".into())
        })?;
        if let Ok(mut cached) = self.cookie.lock() {
            *cached = Some(cookie.clone());
        }
        Ok(cookie)
    }

    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
    ) -> Result<reqwest::Response, MediaError> {
        for attempt in 0..2 {
            let cookie = {
                let cached = self
                    .cookie
                    .lock()
                    .map_err(|_| MediaError::Upstream("qBittorrent state is poisoned.".into()))?
                    .clone();
                match cached {
                    Some(cookie) => cookie,
                    None => self.login().await?,
                }
            };
            let url = self
                .base
                .join(path.trim_start_matches('/'))
                .map_err(|_| MediaError::Upstream("qBittorrent returned a bad URL.".into()))?;
            let mut request = self
                .http
                .request(method.clone(), url)
                .header("referer", self.referer())
                .header("cookie", cookie);
            if let Some(content_type) = content_type {
                request = request.header("content-type", content_type);
            }
            if let Some(body) = body.clone() {
                request = request.body(body);
            }
            let response = request.send().await.map_err(request_error)?;
            // An expired session is 403 on qBittorrent 4 and 401 on 5: log in again once.
            let expired = matches!(
                response.status(),
                reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::UNAUTHORIZED
            );
            if expired && attempt == 0 {
                if let Ok(mut cached) = self.cookie.lock() {
                    *cached = None;
                }
                continue;
            }
            return Ok(response);
        }
        Err(MediaError::Upstream(
            "qBittorrent refused the session.".into(),
        ))
    }

    async fn json(&self, method: reqwest::Method, path: &str) -> Result<Value, MediaError> {
        let response = self.send(method, path, None, None).await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(MediaError::NotFound);
        }
        if !status.is_success() {
            return Err(MediaError::Upstream(format!(
                "qBittorrent answered {status}."
            )));
        }
        response.json().await.map_err(request_error)
    }

    async fn post_form(&self, path: &str, fields: &[(&str, String)]) -> Result<(), MediaError> {
        let body = form(
            &fields
                .iter()
                .map(|(key, value)| (*key, value.as_str()))
                .collect::<Vec<_>>(),
        );
        let response = self
            .send(
                reqwest::Method::POST,
                path,
                Some(body),
                Some("application/x-www-form-urlencoded"),
            )
            .await?;
        if !response.status().is_success() {
            return Err(MediaError::Upstream(format!(
                "qBittorrent answered {}.",
                response.status()
            )));
        }
        Ok(())
    }

    async fn version(&self) -> Result<String, MediaError> {
        let response = self
            .send(reqwest::Method::GET, "api/v2/app/version", None, None)
            .await?;
        if !response.status().is_success() {
            return Err(MediaError::Upstream(format!(
                "qBittorrent answered {}.",
                response.status()
            )));
        }
        response.text().await.map_err(request_error)
    }

    pub async fn health(&self) -> Health {
        match self.version().await {
            Ok(_) => Health::ok(),
            Err(MediaError::NotConfigured(detail)) => Health::error(detail),
            Err(MediaError::Unreachable(_)) => {
                Health::unreachable("qBittorrent did not answer; start the media stack.")
            }
            Err(error) => Health::error(
                error
                    .detail()
                    .unwrap_or_else(|| "qBittorrent failed.".into()),
            ),
        }
    }

    pub async fn list(&self) -> Result<Vec<Download>, MediaError> {
        let value = self
            .json(reqwest::Method::GET, "api/v2/torrents/info")
            .await?;
        let torrents = value.as_array().ok_or_else(|| {
            MediaError::Upstream("qBittorrent returned an unexpected list.".into())
        })?;
        Ok(torrents
            .iter()
            .filter(|torrent| {
                torrent
                    .get("category")
                    .and_then(Value::as_str)
                    .is_some_and(|category| matches!(category, CATEGORY_MOVIES | CATEGORY_TV))
            })
            .map(map_torrent)
            .collect())
    }

    pub async fn add(
        &self,
        magnet: &str,
        kind: DownloadKind,
        show: Option<&str>,
        settings: &MediaSettings,
    ) -> Result<(), MediaError> {
        let (category, save_path) = match kind {
            DownloadKind::Movie => (CATEGORY_MOVIES, MOVIES_PATH.to_owned()),
            DownloadKind::Tv => {
                let show = show
                    .map(str::trim)
                    .filter(|show| !show.is_empty())
                    .ok_or_else(|| {
                        MediaError::BadRequest("Name the show for a TV download.".into())
                    })?;
                (CATEGORY_TV, format!("{TV_ROOT}/{}", safe_component(show)))
            }
        };
        self.ensure_category(
            category,
            if category == CATEGORY_MOVIES {
                MOVIES_PATH
            } else {
                TV_ROOT
            },
        )
        .await?;
        let minutes = i64::from(settings.seed_time_limit_h).saturating_mul(60);
        let fields = vec![
            ("urls", magnet.to_owned()),
            ("category", category.to_owned()),
            ("savepath", save_path),
            ("paused", "false".to_owned()),
            ("autoTMM", "false".to_owned()),
            ("contentLayout", "Original".to_owned()),
            ("ratioLimit", settings.seed_ratio_limit.to_string()),
            ("seedingTimeLimit", minutes.to_string()),
        ];
        let boundary = format!("----sail{}", uuid::Uuid::new_v4().simple());
        let mut body = Vec::new();
        for (name, value) in &fields {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
            );
            body.extend_from_slice(value.as_bytes());
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let response = self
            .send(
                reqwest::Method::POST,
                "api/v2/torrents/add",
                Some(body),
                Some(&format!("multipart/form-data; boundary={boundary}")),
            )
            .await?;
        if !response.status().is_success() {
            return Err(MediaError::Upstream(format!(
                "qBittorrent answered {}.",
                response.status()
            )));
        }
        Ok(())
    }

    async fn ensure_category(&self, category: &str, save_path: &str) -> Result<(), MediaError> {
        let response = self
            .send(
                reqwest::Method::POST,
                "api/v2/torrents/createCategory",
                Some(form(&[("category", category), ("savePath", save_path)])),
                Some("application/x-www-form-urlencoded"),
            )
            .await?;
        // 409 means the category already exists; that is the normal path.
        if response.status().is_success() || response.status() == reqwest::StatusCode::CONFLICT {
            Ok(())
        } else {
            Err(MediaError::Upstream(format!(
                "qBittorrent answered {}.",
                response.status()
            )))
        }
    }

    async fn version_major(&self) -> u8 {
        if let Ok(cached) = self.major.lock()
            && let Some(major) = *cached
        {
            return major;
        }
        let major = match self.version().await {
            Ok(version) => version
                .trim()
                .trim_start_matches('v')
                .split('.')
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(5),
            Err(_) => 5,
        };
        if let Ok(mut cached) = self.major.lock() {
            *cached = Some(major);
        }
        major
    }

    pub async fn stop(&self, hashes: &[String]) -> Result<(), MediaError> {
        let path = if self.version_major().await >= 5 {
            "api/v2/torrents/stop"
        } else {
            "api/v2/torrents/pause"
        };
        self.post_form(path, &[("hashes", hashes.join("|"))]).await
    }

    pub async fn start(&self, hashes: &[String]) -> Result<(), MediaError> {
        let path = if self.version_major().await >= 5 {
            "api/v2/torrents/start"
        } else {
            "api/v2/torrents/resume"
        };
        self.post_form(path, &[("hashes", hashes.join("|"))]).await
    }

    pub async fn delete(&self, hash: &str, delete_files: bool) -> Result<(), MediaError> {
        self.post_form(
            "api/v2/torrents/delete",
            &[
                ("hashes", hash.to_owned()),
                ("deleteFiles", delete_files.to_string()),
            ],
        )
        .await
    }

    pub async fn set_listen_port(&self, port: i32) -> Result<(), MediaError> {
        let json = serde_json::json!({ "listen_port": port }).to_string();
        self.post_form("api/v2/app/setPreferences", &[("json", json)])
            .await
    }

    /// Whether qBittorrent's network interface preference is the VPN tunnel.
    pub async fn bound_to_tunnel(&self) -> Result<bool, MediaError> {
        let preferences = self
            .json(reqwest::Method::GET, "api/v2/app/preferences")
            .await?;
        Ok(preferences
            .get("current_network_interface")
            .and_then(Value::as_str)
            == Some(TUNNEL_INTERFACE))
    }

    pub async fn set_interface(&self) -> Result<(), MediaError> {
        let json = serde_json::json!({
            "current_network_interface": TUNNEL_INTERFACE,
            "current_interface_address": "",
        })
        .to_string();
        self.post_form("api/v2/app/setPreferences", &[("json", json)])
            .await
    }
}

/// gluetun's VPN interface; compose pins `VPN_INTERFACE=tun0` to match.
const TUNNEL_INTERFACE: &str = "tun0";

/// The session cookie from a login response, as `name=value` ready to send back.
/// qBittorrent 4 calls it `SID`; 5.x names it after the WebUI port (`QBT_SID_18090`).
fn session_cookie<'a>(set_cookies: impl Iterator<Item = &'a str>) -> Option<String> {
    set_cookies.into_iter().find_map(|value| {
        let pair = value.split(';').next()?.trim();
        let (name, cookie) = pair.split_once('=')?;
        let is_session = name == "SID" || name.starts_with("QBT_SID");
        (is_session && !cookie.is_empty()).then(|| pair.to_owned())
    })
}

fn form(fields: &[(&str, &str)]) -> Vec<u8> {
    let mut pairs = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in fields {
        pairs.append_pair(key, value);
    }
    pairs.finish().into_bytes()
}

fn request_error(error: reqwest::Error) -> MediaError {
    if error.is_connect() || error.is_timeout() {
        MediaError::Unreachable("qBittorrent did not answer.".to_owned())
    } else {
        MediaError::Upstream(format!(
            "The qBittorrent request failed: {}",
            error.without_url()
        ))
    }
}

fn map_torrent(torrent: &Value) -> Download {
    let hash = torrent
        .get("hash")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let name = torrent
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Untitled")
        .to_owned();
    let category = torrent
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = if category == CATEGORY_TV {
        DownloadKind::Tv
    } else {
        DownloadKind::Movie
    };
    let state_name = torrent
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let (state, error) = match state_name {
        "error" => (
            DownloadState::Error,
            Some("The downloader reported an error.".to_owned()),
        ),
        "missingFiles" => (
            DownloadState::Error,
            Some("The downloader lost the file.".to_owned()),
        ),
        "pausedDL" | "stoppedDL" => (DownloadState::Paused, None),
        "queuedDL" | "checkingDL" | "metaDL" | "forcedMetaDL" | "allocating" => {
            (DownloadState::Queued, None)
        }
        "downloading" | "forcedDL" | "slowDL" => (DownloadState::Downloading, None),
        "stalledDL" => (DownloadState::Stalled, None),
        "uploading" | "forcedUP" | "stalledUP" | "checkingUP" | "queuedUP" => {
            (DownloadState::Seeding, None)
        }
        "pausedUP" | "stoppedUP" => (DownloadState::Done, None),
        _ => (DownloadState::Queued, None),
    };
    let eta = torrent
        .get("eta")
        .and_then(Value::as_i64)
        .filter(|eta| *eta > 0 && *eta < 8_640_000);
    Download {
        id: hash,
        name,
        kind,
        state,
        progress: torrent
            .get("progress")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        size_bytes: torrent.get("size").and_then(Value::as_i64).unwrap_or(0),
        down_bps: torrent.get("dlspeed").and_then(Value::as_i64).unwrap_or(0),
        up_bps: torrent.get("upspeed").and_then(Value::as_i64).unwrap_or(0),
        eta_s: eta,
        peers: torrent
            .get("num_leechs")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, i64::from(i32::MAX)) as i32,
        ratio: torrent.get("ratio").and_then(Value::as_f64).unwrap_or(0.0),
        added_at: torrent
            .get("added_on")
            .and_then(Value::as_i64)
            .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
            .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_else(now_rfc3339),
        error,
        library_item_id: None,
    }
}

/// A show name safe as one path component: no separators, no `..`.
fn safe_component(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|character| {
            if character.is_alphanumeric()
                || character == ' '
                || character == '-'
                || character == '_'
            {
                character
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim().to_owned();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "Untitled".to_owned()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod session_tests {
    use super::session_cookie;

    #[test]
    fn reads_qbittorrent_4_and_5_session_cookies() {
        assert_eq!(
            session_cookie(["SID=abc; HttpOnly; path=/"].into_iter()).as_deref(),
            Some("SID=abc")
        );
        assert_eq!(
            session_cookie(
                [
                    "other=1; path=/",
                    "QBT_SID_18090=gs+t/U3g=; HttpOnly; SameSite=Lax; path=/",
                ]
                .into_iter()
            )
            .as_deref(),
            Some("QBT_SID_18090=gs+t/U3g=")
        );
        assert_eq!(session_cookie(["SID=; path=/"].into_iter()), None);
        assert_eq!(session_cookie(["theme=dark"].into_iter()), None);
    }
}
