//! The Media service: one place that owns the adapters, guard state, tickets and the
//! sessions clients report progress against. The HTTP layer only parses and renders.
use crate::media::settings::{load_state, save_state};
use crate::media::{
    AddDownloadRequest, Download, DownloadKind, DownloadState, DownloadsResponse, GuardState,
    Health, Indexer, Item, ItemDetail, ItemKind, JellyfinClient, LibraryResponse, MediaError,
    MediaPaths, MediaSettings, MediaStateFile, PlayMode, PlayRequest, PlayResponse,
    QbittorrentClient, SearchResponse, Settings, SettingsUpdate, StatusResponse, Subtitle, Ticket,
    TicketStore, VpnState, X1337Indexer, hls_prefix, now_rfc3339, rewrite_hls,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use url::Url;

const DEFAULT_JELLYFIN: &str = "http://127.0.0.1:18096";
const DEFAULT_QBITTORRENT: &str = "http://127.0.0.1:18090";
const DEFAULT_INDEXER: &str = "http://127.0.0.1:18091";
const DEFAULT_GLUETUN: &str = "http://127.0.0.1:18000";

#[derive(Clone)]
struct Session {
    item_id: String,
    media_source_id: String,
    ticket: String,
}

/// Everything `/api/media` needs.
pub struct MediaService {
    paths: MediaPaths,
    http: reqwest::Client,
    jellyfin: RwLock<Option<JellyfinClient>>,
    qbittorrent: Option<QbittorrentClient>,
    indexer: Option<Arc<dyn Indexer>>,
    gluetun: Option<crate::media::GluetunClient>,
    state: Mutex<MediaStateFile>,
    tickets: TicketStore,
    sessions: Mutex<HashMap<String, Session>>,
}

impl MediaService {
    pub fn with_parts(
        paths: MediaPaths,
        jellyfin: Option<JellyfinClient>,
        qbittorrent: Option<QbittorrentClient>,
        indexer: Option<Arc<dyn Indexer>>,
        gluetun: Option<crate::media::GluetunClient>,
    ) -> Self {
        let state = load_state(&paths.state_file());
        Self::build(paths, state, jellyfin, qbittorrent, indexer, gluetun)
    }

    fn build(
        paths: MediaPaths,
        state: MediaStateFile,
        jellyfin: Option<JellyfinClient>,
        qbittorrent: Option<QbittorrentClient>,
        indexer: Option<Arc<dyn Indexer>>,
        gluetun: Option<crate::media::GluetunClient>,
    ) -> Self {
        Self {
            paths,
            http: http_client(),
            jellyfin: RwLock::new(jellyfin),
            qbittorrent,
            indexer,
            gluetun,
            state: Mutex::new(state),
            tickets: TicketStore::new(),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Build from the owner's secrets and loopback defaults.
    pub fn from_env() -> Self {
        let paths = MediaPaths::from_env();
        if let Err(error) = paths.ensure() {
            tracing::warn!(%error, "could not create the media directory");
        }
        let state = load_state(&paths.state_file());
        let settings = state.settings.clone();
        let http = http_client();

        let jellyfin_url = std::env::var("SAIL_MEDIA_JELLYFIN_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| settings.jellyfin_url.clone())
            .unwrap_or_else(|| DEFAULT_JELLYFIN.to_owned());
        let jellyfin_key = std::env::var("SAIL_JELLYFIN_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| paths.read_secret(&paths.jellyfin_key_file()));
        let jellyfin =
            jellyfin_key.and_then(|key| JellyfinClient::new(&jellyfin_url, key, http.clone()).ok());

        let qbt_url = std::env::var("SAIL_MEDIA_QBITTORRENT_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_QBITTORRENT.to_owned());
        let qbt_user = std::env::var("SAIL_QBITTORRENT_USER")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "admin".to_owned());
        let qbt_password = std::env::var("SAIL_QBITTORRENT_PASSWORD")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| paths.read_secret(&paths.qbittorrent_key_file()));
        let qbittorrent = qbt_password.and_then(|password| {
            QbittorrentClient::new(&qbt_url, qbt_user, password, http.clone()).ok()
        });

        let indexer_url = std::env::var("SAIL_MEDIA_INDEXER_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_INDEXER.to_owned());
        let indexer = X1337Indexer::new(&indexer_url, http.clone())
            .ok()
            .map(|indexer| Arc::new(indexer) as Arc<dyn Indexer>);

        let vpn_url = std::env::var("SAIL_MEDIA_VPN_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_GLUETUN.to_owned());
        let proton_key = paths.proton_key_file();
        if proton_key.is_dir() {
            tracing::warn!(
                path = %proton_key.display(),
                "the ProtonVPN key path is a directory, not a file; replace it with the key file"
            );
        }
        let configured = proton_key.is_file()
            || std::env::var("SAIL_MEDIA_VPN_CONFIGURED").is_ok_and(|value| value == "1");
        let vpn_key = std::env::var("SAIL_MEDIA_VPN_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| paths.read_secret(&paths.gluetun_key_file()));
        let gluetun = configured
            .then(|| {
                crate::media::GluetunClient::new(&vpn_url, http.clone())
                    .ok()
                    .map(|client| client.with_api_key(vpn_key))
            })
            .flatten();

        Self::build(paths, state, jellyfin, qbittorrent, indexer, gluetun)
    }

    pub fn paths(&self) -> &MediaPaths {
        &self.paths
    }

    pub fn has_jellyfin(&self) -> bool {
        self.jellyfin
            .read()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    pub fn tickets(&self) -> &TicketStore {
        &self.tickets
    }

    fn jellyfin(&self) -> Result<JellyfinClient, MediaError> {
        self.jellyfin
            .read()
            .ok()
            .and_then(|guard| guard.clone())
            .ok_or_else(|| {
                MediaError::NotConfigured(
                    "Connect Jellyfin in Movies & TV settings to watch your library.".into(),
                )
            })
    }

    fn qbittorrent(&self) -> Result<&QbittorrentClient, MediaError> {
        self.qbittorrent.as_ref().ok_or_else(|| {
            MediaError::NotConfigured(
                "Start the media stack with scripts/media-stack.sh up, then set the qBittorrent password."
                    .into(),
            )
        })
    }

    fn indexer(&self) -> Result<&Arc<dyn Indexer>, MediaError> {
        self.indexer.as_ref().ok_or_else(|| {
            MediaError::NotConfigured(
                "The indexer starts with the media stack; run scripts/media-stack.sh up.".into(),
            )
        })
    }

    pub async fn vpn_state(&self) -> VpnState {
        match &self.gluetun {
            Some(client) => client.status().await,
            None => VpnState::not_configured(),
        }
    }

    pub async fn status(&self) -> StatusResponse {
        let jellyfin_health = match self.jellyfin.read().ok().and_then(|guard| guard.clone()) {
            Some(client) => client.health().await,
            None => Health::not_configured(
                "Connect Jellyfin in Movies & TV settings to watch your library.",
            ),
        };
        let downloader_health = match &self.qbittorrent {
            Some(client) => client.health().await,
            None => Health::not_configured(
                "Start the media stack with scripts/media-stack.sh up, then set the qBittorrent password.",
            ),
        };
        let indexer_health = match &self.indexer {
            Some(client) => client.health().await,
            None => Health::not_configured(
                "The indexer starts with the media stack; run scripts/media-stack.sh up.",
            ),
        };
        StatusResponse {
            jellyfin: jellyfin_health,
            downloader: downloader_health,
            indexer: indexer_health,
            vpn: self.vpn_state().await,
        }
    }

    pub async fn library(
        &self,
        kind: Option<ItemKind>,
        query: &str,
        sort: &str,
        cursor: Option<&str>,
    ) -> Result<LibraryResponse, MediaError> {
        let (items, next) = self.jellyfin()?.library(kind, query, sort, cursor).await?;
        Ok(LibraryResponse { items, next })
    }

    pub async fn continue_items(&self) -> Result<Vec<Item>, MediaError> {
        self.jellyfin()?.continue_items().await
    }

    pub async fn recent(&self) -> Result<Vec<Item>, MediaError> {
        self.jellyfin()?.recent().await
    }

    pub async fn item(&self, id: &str) -> Result<ItemDetail, MediaError> {
        self.jellyfin()?.item(id).await
    }

    pub async fn image(
        &self,
        id: &str,
        kind: &str,
        width: u32,
    ) -> Result<(String, Vec<u8>), MediaError> {
        self.jellyfin()?.image(id, kind, width).await
    }

    pub async fn play(&self, id: &str, request: &PlayRequest) -> Result<PlayResponse, MediaError> {
        let jellyfin = self.jellyfin()?;
        let plan = jellyfin.play(id, request).await?;
        let start_s = request
            .start_s
            .unwrap_or(0)
            .clamp(0, plan.duration_s.max(0));
        let mut subtitle_urls = Vec::new();
        for subtitle in &plan.subtitles {
            if let Ok(url) = jellyfin.subtitle_url(id, &plan.media_source_id, subtitle.index) {
                subtitle_urls.push((subtitle.index, url));
            }
        }
        let ticket = self.tickets.create(
            &plan.session,
            id,
            &plan.media_source_id,
            plan.mode,
            plan.upstream.clone(),
            start_s,
            subtitle_urls,
        );
        if let Ok(mut sessions) = self.sessions.lock()
            && let Some(old) = sessions.insert(
                plan.session.clone(),
                Session {
                    item_id: id.to_owned(),
                    media_source_id: plan.media_source_id.clone(),
                    ticket: ticket.clone(),
                },
            )
        {
            self.tickets.revoke_session(&old.ticket);
        }
        let url = match plan.mode {
            PlayMode::Direct => format!("/api/media/stream/{ticket}"),
            PlayMode::Hls => format!("/api/media/hls/{ticket}/master.m3u8"),
        };
        let subtitles = plan
            .subtitles
            .iter()
            .map(|subtitle| Subtitle {
                index: subtitle.index,
                label: subtitle.label.clone(),
                lang: subtitle.lang.clone(),
                url: format!("/api/media/subs/{ticket}/{}.vtt", subtitle.index),
            })
            .collect();
        Ok(PlayResponse {
            session: plan.session,
            mode: plan.mode,
            url,
            start_s,
            duration_s: plan.duration_s,
            subtitles,
        })
    }

    pub async fn progress(
        &self,
        session: &str,
        position_s: i64,
        paused: bool,
    ) -> Result<(), MediaError> {
        let record = self.session(session)?;
        self.jellyfin()?
            .report_progress(
                &record.item_id,
                &record.media_source_id,
                session,
                position_s,
                paused,
            )
            .await
    }

    pub async fn stop_session(&self, session: &str, position_s: i64) -> Result<(), MediaError> {
        let found = self.session(session)?;
        self.jellyfin()?
            .report_stopped(&found.item_id, &found.media_source_id, session, position_s)
            .await?;
        self.tickets.revoke_session(&found.ticket);
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.remove(session);
        }
        Ok(())
    }

    pub async fn played(&self, id: &str, played: bool) -> Result<(), MediaError> {
        self.jellyfin()?.played(id, played).await
    }

    pub async fn search(
        &self,
        query: &str,
        kind: Option<DownloadKind>,
    ) -> Result<SearchResponse, MediaError> {
        let indexer = self.indexer()?;
        let started = Instant::now();
        let results = indexer.search(query, kind).await?;
        Ok(SearchResponse {
            results,
            source: "1337x".to_owned(),
            took_ms: started.elapsed().as_millis() as i64,
        })
    }

    pub async fn add_download(&self, request: AddDownloadRequest) -> Result<Download, MediaError> {
        let vpn = self.vpn_state().await;
        if !crate::media::Guard::is_green(&vpn) {
            return Err(MediaError::VpnDown);
        }
        // The owner either pressed Download on a search result or pasted a magnet.
        let (magnet, hash, name, size_bytes) =
            match (request.result_id.as_deref(), request.magnet.as_deref()) {
                (Some(result_id), None) => {
                    let indexer = self.indexer()?;
                    let result = indexer.cached(result_id).ok_or(MediaError::NotFound)?;
                    let magnet = indexer.magnet(result_id).await?;
                    let hash = result_id
                        .strip_prefix("1337x:")
                        .unwrap_or(result_id)
                        .to_owned();
                    (magnet, hash, result.title, result.size_bytes.unwrap_or(0))
                }
                (None, Some(pasted)) => {
                    let parsed = crate::media::parse_magnet(pasted)?;
                    let name = parsed.name.unwrap_or_else(|| "Magnet link".to_owned());
                    (parsed.uri, parsed.hash, name, 0)
                }
                _ => {
                    return Err(MediaError::BadRequest(
                        "Send either a search result or a magnet link.".into(),
                    ));
                }
            };
        let settings = self.settings_state();
        self.qbittorrent()?
            .add(&magnet, request.kind, request.show.as_deref(), &settings)
            .await?;
        Ok(Download {
            id: hash,
            name,
            kind: request.kind,
            state: DownloadState::Queued,
            progress: 0.0,
            size_bytes,
            down_bps: 0,
            up_bps: 0,
            eta_s: None,
            peers: 0,
            ratio: 0.0,
            added_at: now_rfc3339(),
            error: None,
            library_item_id: None,
        })
    }

    pub async fn downloads(&self) -> Result<DownloadsResponse, MediaError> {
        let mut downloads = self.qbittorrent()?.list().await?;
        let state = self.state()?;
        crate::media::Guard::decorate(&mut downloads, &state);
        let vpn = self.vpn_state().await;
        let guard = if crate::media::Guard::is_green(&vpn) && state.guard_paused.is_empty() {
            GuardState::Ok
        } else {
            GuardState::Paused
        };
        Ok(DownloadsResponse {
            downloads,
            vpn,
            guard,
        })
    }

    pub async fn pause(&self, id: &str) -> Result<(), MediaError> {
        self.qbittorrent()?.stop(&[id.to_owned()]).await?;
        let mut state = self.state()?;
        state.guard_paused.remove(id);
        self.store(&state)
    }

    pub async fn resume(&self, id: &str) -> Result<(), MediaError> {
        let vpn = self.vpn_state().await;
        if !crate::media::Guard::is_green(&vpn) {
            return Err(MediaError::VpnDown);
        }
        self.qbittorrent()?.start(&[id.to_owned()]).await?;
        let mut state = self.state()?;
        state.guard_paused.remove(id);
        self.store(&state)
    }

    pub async fn delete(&self, id: &str, delete_files: bool) -> Result<(), MediaError> {
        self.qbittorrent()?.delete(id, delete_files).await?;
        let mut state = self.state()?;
        state.guard_paused.remove(id);
        state.links.remove(id);
        state.refresh_attempts.remove(id);
        self.store(&state)
    }

    pub fn settings_state(&self) -> MediaSettings {
        self.state
            .lock()
            .map(|state| state.settings.clone())
            .unwrap_or_default()
    }

    pub fn settings(&self) -> Settings {
        let settings = self.settings_state();
        Settings {
            jellyfin_url: settings.jellyfin_url,
            jellyfin_key_set: self
                .paths
                .read_secret(&self.paths.jellyfin_key_file())
                .is_some()
                || self.has_jellyfin(),
            seed_ratio_limit: settings.seed_ratio_limit,
            seed_time_limit_h: settings.seed_time_limit_h,
            max_active: settings.max_active,
        }
    }

    pub fn update_settings(&self, update: SettingsUpdate) -> Result<(), MediaError> {
        if !update.seed_ratio_limit.is_finite() || !(0.0..=10.0).contains(&update.seed_ratio_limit)
        {
            return Err(MediaError::BadRequest(
                "The seed ratio must be between 0 and 10.".into(),
            ));
        }
        if !(0..=8760).contains(&update.seed_time_limit_h) {
            return Err(MediaError::BadRequest(
                "The seed time must be between 0 and 8760 hours.".into(),
            ));
        }
        if !(1..=10).contains(&update.max_active) {
            return Err(MediaError::BadRequest(
                "Active downloads must be between 1 and 10.".into(),
            ));
        }
        if let Some(url) = &update.jellyfin_url {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(MediaError::BadRequest(
                    "The Jellyfin URL must start with http:// or https://.".into(),
                ));
            }
            Url::parse(url)
                .map_err(|_| MediaError::BadRequest("The Jellyfin URL is not valid.".into()))?;
        }
        let mut state = self.state()?;
        state.settings = MediaSettings {
            jellyfin_url: update.jellyfin_url,
            seed_ratio_limit: update.seed_ratio_limit,
            seed_time_limit_h: update.seed_time_limit_h,
            max_active: update.max_active,
        };
        let url = state.settings.jellyfin_url.clone();
        self.store(&state)?;
        if let Some(url) = url
            && let Some(key) = self.paths.read_secret(&self.paths.jellyfin_key_file())
            && let Ok(client) = JellyfinClient::new(&url, key, self.http.clone())
            && let Ok(mut guard) = self.jellyfin.write()
        {
            *guard = Some(client);
        }
        Ok(())
    }

    pub async fn connect_jellyfin(&self, url: &str, key: &str) -> Result<(), MediaError> {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(MediaError::BadRequest(
                "The Jellyfin URL must start with http:// or https://.".into(),
            ));
        }
        let candidate = JellyfinClient::new(url, key.trim().to_owned(), self.http.clone())?;
        candidate.check().await.map_err(|_| {
            MediaError::BadRequest("Jellyfin did not accept that URL and API key.".into())
        })?;
        crate::media::settings::write_secret(&self.paths.jellyfin_key_file(), key).map_err(
            |error| {
                tracing::warn!(%error, "could not save the Jellyfin key");
                MediaError::Upstream("Could not save the Jellyfin key.".into())
            },
        )?;
        let mut state = self.state()?;
        state.settings.jellyfin_url = Some(url.trim_end_matches('/').to_owned());
        self.store(&state)?;
        if let Ok(mut guard) = self.jellyfin.write() {
            *guard = Some(candidate);
        }
        Ok(())
    }

    /// One watchdog pass: reconcile the guard, then link completions.
    pub async fn guard_tick(&self) -> Result<(), MediaError> {
        let Some(qbt) = &self.qbittorrent else {
            return Ok(());
        };
        let vpn = self.vpn_state().await;
        crate::media::Guard::reconcile(&vpn, qbt, &self.state, &self.paths).await?;
        if crate::media::Guard::is_green(&vpn)
            && let Ok(jellyfin) = self.jellyfin()
        {
            crate::media::Guard::link_completed(&jellyfin, qbt, &self.state, &self.paths).await?;
        }
        Ok(())
    }

    pub fn spawn_watchdog(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(10));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                if let Err(error) = service.guard_tick().await {
                    tracing::warn!(%error, "media guard tick failed");
                }
            }
        })
    }

    pub async fn open_stream(
        &self,
        ticket: &Ticket,
        range: Option<&str>,
    ) -> Result<reqwest::Response, MediaError> {
        if ticket.mode != PlayMode::Direct {
            return Err(MediaError::BadRequest(
                "This ticket is not a direct stream.".into(),
            ));
        }
        self.fetch(ticket.upstream.clone(), range).await
    }

    pub async fn open_hls(
        &self,
        ticket: &Ticket,
        path: &str,
    ) -> Result<(reqwest::Response, Url), MediaError> {
        let url = if path == "master.m3u8" || path.is_empty() {
            ticket.upstream.clone()
        } else {
            ticket.route(path).ok_or(MediaError::NotFound)?
        };
        Ok((self.fetch(url.clone(), None).await?, url))
    }

    pub fn rewrite_playlist(&self, ticket: &str, base: &Url, text: &str) -> String {
        rewrite_hls(text, base, &hls_prefix(ticket), |url| {
            self.tickets.register(ticket, url)
        })
    }

    pub async fn open_subtitle(&self, ticket: &Ticket, index: i32) -> Result<String, MediaError> {
        let url = ticket.subtitle_url(index).ok_or(MediaError::NotFound)?;
        let response = self.fetch(url, None).await?;
        response
            .text()
            .await
            .map_err(|_| MediaError::Upstream("The subtitle could not be read.".into()))
    }

    async fn fetch(&self, url: Url, range: Option<&str>) -> Result<reqwest::Response, MediaError> {
        let mut request = self.http.get(url);
        if let Some(range) = range {
            request = request.header(reqwest::header::RANGE, range);
        }
        request.send().await.map_err(|error| {
            if error.is_connect() || error.is_timeout() {
                MediaError::Unreachable("The media server did not answer.".into())
            } else {
                MediaError::Upstream("The media stream failed.".into())
            }
        })
    }

    fn state(&self) -> Result<MediaStateFile, MediaError> {
        self.state
            .lock()
            .map(|state| state.clone())
            .map_err(|_| MediaError::Upstream("Media state is unavailable.".into()))
    }

    fn store(&self, state: &MediaStateFile) -> Result<(), MediaError> {
        save_state(&self.paths.state_file(), state).map_err(|error| {
            tracing::warn!(%error, "could not save media state");
            MediaError::Upstream("Could not save the media state.".into())
        })
    }

    fn session(&self, id: &str) -> Result<Session, MediaError> {
        self.sessions
            .lock()
            .ok()
            .and_then(|sessions| sessions.get(id).cloned())
            .ok_or(MediaError::NotFound)
    }
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}
