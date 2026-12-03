//! SAIL Media contracts: the JSON shapes shared by the web page, the Android app and
//! `/api/media`.
//!
//! Every enum is a plain lowercase string on the wire, never an adjacent tag. Optional fields
//! are omitted only when the contract says so; clients tolerate both `null` and absence.
use serde::{Deserialize, Serialize};

/// One component's health for the Movies & TV header.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Health {
    pub state: HealthState,
    pub detail: Option<String>,
}

impl Health {
    pub fn ok() -> Self {
        Self {
            state: HealthState::Ok,
            detail: None,
        }
    }

    pub fn not_configured(detail: impl Into<String>) -> Self {
        Self {
            state: HealthState::NotConfigured,
            detail: Some(detail.into()),
        }
    }

    pub fn unreachable(detail: impl Into<String>) -> Self {
        Self {
            state: HealthState::Unreachable,
            detail: Some(detail.into()),
        }
    }

    pub fn error(detail: impl Into<String>) -> Self {
        Self {
            state: HealthState::Error,
            detail: Some(detail.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Ok,
    NotConfigured,
    Unreachable,
    Error,
}

/// VPN state as the UI pill and the download guard see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VpnState {
    pub state: VpnStatus,
    pub public_ip: Option<String>,
    pub country: Option<String>,
    pub server: Option<String>,
    pub port_forwarded: Option<i32>,
    pub checked_at: String,
}

impl VpnState {
    pub fn not_configured() -> Self {
        Self {
            state: VpnStatus::NotConfigured,
            public_ip: None,
            country: None,
            server: None,
            port_forwarded: None,
            checked_at: now_rfc3339(),
        }
    }

    pub fn down() -> Self {
        Self {
            state: VpnStatus::Down,
            public_ip: None,
            country: None,
            server: None,
            port_forwarded: None,
            checked_at: now_rfc3339(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VpnStatus {
    Connected,
    Connecting,
    Down,
    NotConfigured,
}

/// A movie, a series or one episode in a library grid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub kind: ItemKind,
    pub title: String,
    pub year: Option<i32>,
    pub overview: Option<String>,
    pub runtime_s: Option<i64>,
    pub genres: Vec<String>,
    pub rating: Option<f64>,
    /// SAIL image URL (`/api/media/images/{id}?type=poster&w=…`), never an upstream URL.
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub progress: Option<Progress>,
    pub added_at: String,
    pub series_id: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Movie,
    Series,
    Episode,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub position_s: i64,
    pub played: bool,
}

/// One audio or subtitle track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub index: i32,
    pub label: String,
    pub lang: Option<String>,
    #[serde(rename = "default")]
    pub is_default: bool,
}

/// One torrent SAIL owns, as the Downloads view shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub id: String,
    pub name: String,
    pub kind: DownloadKind,
    pub state: DownloadState,
    /// 0..1
    pub progress: f64,
    pub size_bytes: i64,
    pub down_bps: i64,
    pub up_bps: i64,
    pub eta_s: Option<i64>,
    pub peers: i32,
    pub ratio: f64,
    pub added_at: String,
    pub error: Option<String>,
    pub library_item_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadKind {
    Movie,
    Tv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    Queued,
    Downloading,
    Stalled,
    Paused,
    GuardPaused,
    Seeding,
    Done,
    Error,
}

/// One search hit from the indexer. The id is opaque to clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub id: String,
    pub title: String,
    pub size_bytes: Option<i64>,
    pub seeders: i32,
    pub leechers: i32,
    pub uploaded: Option<String>,
    pub category: Option<String>,
}

/// The uniform error body for every failing `/api/media` call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: ErrorCode,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    VpnDown,
    NotConfigured,
    Unreachable,
    NotFound,
    BadRequest,
    Upstream,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusResponse {
    pub jellyfin: Health,
    pub downloader: Health,
    pub indexer: Health,
    pub vpn: VpnState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryResponse {
    pub items: Vec<Item>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemsResponse {
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Season {
    pub number: i32,
    pub title: String,
    pub episodes: Vec<Item>,
}

/// `GET /items/:id`: the item fields plus tracks, and seasons for a series.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemDetail {
    #[serde(flatten)]
    pub item: Item,
    pub audio: Vec<Track>,
    pub subtitles: Vec<Track>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seasons: Option<Vec<Season>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayMode {
    Direct,
    Hls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GuardState {
    Ok,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientKind {
    Web,
    Android,
}

/// What the client can decode without transcoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Caps {
    pub video: Vec<String>,
    pub audio: Vec<String>,
    pub containers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayRequest {
    pub client: ClientKind,
    pub caps: Caps,
    pub audio_index: Option<i32>,
    pub subtitle_index: Option<i32>,
    pub start_s: Option<i64>,
    pub max_height: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayResponse {
    pub session: String,
    pub mode: PlayMode,
    /// SAIL ticket URL (`/api/media/stream/…` or `/api/media/hls/…`).
    pub url: String,
    pub start_s: i64,
    pub duration_s: i64,
    pub subtitles: Vec<Subtitle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subtitle {
    pub index: i32,
    pub label: String,
    pub lang: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressRequest {
    pub position_s: i64,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StopRequest {
    pub position_s: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayedRequest {
    pub played: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub results: Vec<SearchResult>,
    pub source: String,
    pub took_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddDownloadRequest {
    /// A search result's id; exactly one of `result_id` and `magnet` is sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_id: Option<String>,
    /// A magnet link the owner pasted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magnet: Option<String>,
    pub kind: DownloadKind,
    pub show: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddDownloadResponse {
    pub download: Download,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadsResponse {
    pub downloads: Vec<Download>,
    pub vpn: VpnState,
    pub guard: GuardState,
}

/// `GET /settings`; `PUT /settings` sends [`SettingsUpdate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub jellyfin_url: Option<String>,
    pub jellyfin_key_set: bool,
    pub seed_ratio_limit: f64,
    pub seed_time_limit_h: i32,
    pub max_active: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsUpdate {
    pub jellyfin_url: Option<String>,
    pub seed_ratio_limit: f64,
    pub seed_time_limit_h: i32,
    pub max_active: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JellyfinConnectRequest {
    pub url: String,
    pub api_key: String,
}

pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub mod guard;
pub mod indexer;
pub mod jellyfin;
pub mod magnet;
pub mod playback;
pub mod qbittorrent;
pub mod service;
pub mod settings;
pub mod vpn;

pub use guard::Guard;
pub use indexer::{Indexer, X1337Indexer, parse_size};
pub use jellyfin::{JellyfinClient, PlaybackPlan};
pub use magnet::{Magnet, parse_magnet};
pub use playback::{Ticket, TicketStore, hls_prefix, rewrite_hls};
pub use qbittorrent::QbittorrentClient;
pub use service::MediaService;
pub use settings::{MediaPaths, MediaSettings, MediaStateFile};
pub use vpn::GluetunClient;

/// An error from an adapter or the service, mapped to the contract's codes.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("{0}")]
    NotConfigured(String),
    #[error("{0}")]
    Unreachable(String),
    #[error("{0}")]
    Upstream(String),
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    BadRequest(String),
    #[error("the VPN is down")]
    VpnDown,
}

impl MediaError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotConfigured(_) => ErrorCode::NotConfigured,
            Self::Unreachable(_) => ErrorCode::Unreachable,
            Self::Upstream(_) => ErrorCode::Upstream,
            Self::NotFound => ErrorCode::NotFound,
            Self::BadRequest(_) => ErrorCode::BadRequest,
            Self::VpnDown => ErrorCode::VpnDown,
        }
    }

    /// A client-safe sentence; never include a URL, token or upstream body.
    pub fn detail(&self) -> Option<String> {
        match self {
            Self::NotFound | Self::VpnDown => None,
            Self::NotConfigured(detail)
            | Self::Unreachable(detail)
            | Self::Upstream(detail)
            | Self::BadRequest(detail) => Some(detail.clone()),
        }
    }
}
