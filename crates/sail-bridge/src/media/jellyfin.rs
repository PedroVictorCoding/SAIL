//! Jellyfin adapter: catalogue, tracks, playback negotiation and session reporting.
//!
//! The API key stays in this process. Every SAIL image URL is built here, and every
//! upstream URL that reaches a client is a SAIL ticket URL instead. Error text never
//! contains a URL or the key.
use crate::media::{
    Caps, Health, Item, ItemDetail, ItemKind, MediaError, PlayMode, PlayRequest, Progress, Season,
    Track, now_rfc3339,
};
use serde_json::{Value, json};
use std::sync::Mutex;
use url::Url;

const TICKS_PER_SECOND: f64 = 10_000_000.0;

/// One negotiation result. `upstream` keeps the secret URL inside the server.
#[derive(Debug, Clone)]
pub struct PlaybackPlan {
    pub session: String,
    pub mode: PlayMode,
    pub upstream: Url,
    pub media_source_id: String,
    pub duration_s: i64,
    pub subtitles: Vec<SubtitleTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleTrack {
    pub index: i32,
    pub label: String,
    pub lang: Option<String>,
}

/// A configured Jellyfin server.
#[derive(Debug, Clone)]
pub struct JellyfinClient {
    base: Url,
    key: String,
    http: reqwest::Client,
    user: std::sync::Arc<Mutex<Option<String>>>,
}

impl JellyfinClient {
    pub fn new(base: &str, key: String, http: reqwest::Client) -> Result<Self, MediaError> {
        let base = Url::parse(&format!("{}/", base.trim_end_matches('/')))
            .map_err(|_| MediaError::BadRequest("The Jellyfin URL is not valid.".into()))?;
        if base.scheme() != "http" && base.scheme() != "https" {
            return Err(MediaError::BadRequest(
                "The Jellyfin URL must start with http:// or https://.".into(),
            ));
        }
        Ok(Self {
            base,
            key,
            http,
            user: std::sync::Arc::new(Mutex::new(None)),
        })
    }

    fn auth(&self) -> String {
        format!("MediaBrowser Token=\"{}\"", self.key)
    }

    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<Value, MediaError> {
        let url = self
            .base
            .join(path.trim_start_matches('/'))
            .map_err(|_| MediaError::Upstream("Jellyfin returned a bad URL.".into()))?;
        let mut request = self
            .http
            .request(method, url)
            .header("authorization", self.auth())
            .header("accept", "application/json");
        if !query.is_empty() {
            request = request.query(query);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(request_error)?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(MediaError::NotConfigured(
                "Jellyfin rejected the API key; add a current key in Movies & TV settings.".into(),
            ));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(MediaError::NotFound);
        }
        if !status.is_success() {
            return Err(MediaError::Upstream(format!("Jellyfin answered {status}.")));
        }
        if status == reqwest::StatusCode::NO_CONTENT {
            return Ok(Value::Null);
        }
        response.json().await.map_err(request_error)
    }

    async fn bytes(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<(String, Vec<u8>), MediaError> {
        let url = self
            .base
            .join(path.trim_start_matches('/'))
            .map_err(|_| MediaError::Upstream("Jellyfin returned a bad URL.".into()))?;
        let response = self
            .http
            .get(url)
            .header("authorization", self.auth())
            .query(query)
            .send()
            .await
            .map_err(request_error)?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(MediaError::NotFound);
        }
        if !status.is_success() {
            return Err(MediaError::Upstream(format!("Jellyfin answered {status}.")));
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("image/jpeg")
            .to_owned();
        let body = response.bytes().await.map_err(request_error)?;
        Ok((content_type, body.to_vec()))
    }

    /// A live check used when the owner connects Jellyfin.
    pub async fn check(&self) -> Result<(), MediaError> {
        self.request(reqwest::Method::GET, "/System/Info", &[], None)
            .await
            .map(|_| ())
    }

    pub async fn health(&self) -> Health {
        match self
            .request(reqwest::Method::GET, "/System/Info", &[], None)
            .await
        {
            Ok(_) => Health::ok(),
            Err(MediaError::NotConfigured(detail)) => Health::error(detail),
            Err(MediaError::Unreachable(_)) => {
                Health::unreachable("Jellyfin did not answer; start the media stack.")
            }
            Err(error) => Health::error(detail(&error)),
        }
    }

    pub async fn user_id(&self) -> Result<String, MediaError> {
        if let Ok(user) = self.user.lock()
            && let Some(user) = user.as_ref()
        {
            return Ok(user.clone());
        }
        let users = self
            .request(reqwest::Method::GET, "/Users", &[], None)
            .await?;
        let id = users
            .as_array()
            .and_then(|users| users.first())
            .and_then(|user| user.get("Id"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                MediaError::NotConfigured(
                    "Finish Jellyfin's first-run wizard, then reconnect it.".into(),
                )
            })?
            .to_owned();
        if let Ok(mut cached) = self.user.lock() {
            *cached = Some(id.clone());
        }
        Ok(id)
    }

    pub async fn library(
        &self,
        kind: Option<ItemKind>,
        query: &str,
        sort: &str,
        cursor: Option<&str>,
    ) -> Result<(Vec<Item>, Option<String>), MediaError> {
        let user = self.user_id().await?;
        let start: u32 = cursor.and_then(|value| value.parse().ok()).unwrap_or(0);
        let include = match kind {
            Some(ItemKind::Movie) => "Movie",
            Some(ItemKind::Series) => "Series",
            _ => "Movie,Series",
        };
        let (sort_by, order) = match sort {
            "title" => ("SortName", "Ascending"),
            "year" => ("ProductionYear", "Ascending"),
            _ => ("DateCreated", "Descending"),
        };
        let mut query_params = vec![
            ("Recursive", "true".to_owned()),
            ("IncludeItemTypes", include.to_owned()),
            ("Fields", item_fields()),
            ("ImageTypeLimit", "1".to_owned()),
            ("EnableImageTypes", "Primary,Backdrop".to_owned()),
            ("SortBy", sort_by.to_owned()),
            ("SortOrder", order.to_owned()),
            ("StartIndex", start.to_string()),
            ("Limit", "60".to_owned()),
        ];
        if !query.trim().is_empty() {
            query_params.push(("SearchTerm", query.trim().to_owned()));
        }
        let value = self
            .request(
                reqwest::Method::GET,
                &format!("/Users/{user}/Items"),
                &query_params,
                None,
            )
            .await?;
        let total = value
            .get("TotalRecordCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let items = value
            .get("Items")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(map_item).collect())
            .unwrap_or_default();
        let next = (u64::from(start) + 60 < total).then(|| (start + 60).to_string());
        Ok((items, next))
    }

    pub async fn continue_items(&self) -> Result<Vec<Item>, MediaError> {
        let user = self.user_id().await?;
        let resume = self
            .request(
                reqwest::Method::GET,
                &format!("/Users/{user}/Items/Resume"),
                &[
                    ("Limit", "16".to_owned()),
                    ("MediaTypes", "Video".to_owned()),
                    ("Fields", item_fields()),
                    ("ImageTypeLimit", "1".to_owned()),
                    ("EnableImageTypes", "Primary,Backdrop".to_owned()),
                ],
                None,
            )
            .await?;
        let next_up = self
            .request(
                reqwest::Method::GET,
                &format!("/Users/{user}/NextUp"),
                &[
                    ("Limit", "16".to_owned()),
                    ("Fields", item_fields()),
                    ("ImageTypeLimit", "1".to_owned()),
                    ("EnableImageTypes", "Primary,Backdrop".to_owned()),
                ],
                None,
            )
            .await?;
        let mut items: Vec<Item> = Vec::new();
        for value in [resume, next_up] {
            for item in value
                .get("Items")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(map_item).collect::<Vec<_>>())
                .unwrap_or_default()
            {
                if !items.iter().any(|seen| seen.id == item.id) {
                    items.push(item);
                }
            }
        }
        items.truncate(20);
        Ok(items)
    }

    pub async fn recent(&self) -> Result<Vec<Item>, MediaError> {
        let user = self.user_id().await?;
        let value = self
            .request(
                reqwest::Method::GET,
                &format!("/Users/{user}/Items"),
                &[
                    ("Recursive", "true".to_owned()),
                    ("IncludeItemTypes", "Movie,Episode".to_owned()),
                    ("SortBy", "DateCreated".to_owned()),
                    ("SortOrder", "Descending".to_owned()),
                    ("Limit", "20".to_owned()),
                    ("Fields", item_fields()),
                    ("ImageTypeLimit", "1".to_owned()),
                    ("EnableImageTypes", "Primary,Backdrop".to_owned()),
                ],
                None,
            )
            .await?;
        Ok(value
            .get("Items")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(map_item).collect())
            .unwrap_or_default())
    }

    pub async fn item(&self, id: &str) -> Result<ItemDetail, MediaError> {
        let user = self.user_id().await?;
        let value = self
            .request(
                reqwest::Method::GET,
                &format!("/Users/{user}/Items/{id}"),
                &[
                    ("Fields", item_fields()),
                    ("ImageTypeLimit", "1".to_owned()),
                    ("EnableImageTypes", "Primary,Backdrop".to_owned()),
                ],
                None,
            )
            .await?;
        let item = map_item(&value).ok_or(MediaError::NotFound)?;
        let (audio, subtitles) = tracks(&value);
        let seasons = if item.kind == ItemKind::Series {
            Some(self.seasons(id, &user).await?)
        } else {
            None
        };
        Ok(ItemDetail {
            item,
            audio,
            subtitles,
            seasons,
        })
    }

    async fn seasons(&self, series: &str, user: &str) -> Result<Vec<Season>, MediaError> {
        let value = self
            .request(
                reqwest::Method::GET,
                &format!("/Shows/{series}/Seasons"),
                &[("UserId", user.to_owned())],
                None,
            )
            .await?;
        let mut seasons = Vec::new();
        for season in value
            .get("Items")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let number = season
                .get("IndexNumber")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            let title = season
                .get("Name")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Season {number}"));
            let episodes_value = self
                .request(
                    reqwest::Method::GET,
                    &format!("/Shows/{series}/Episodes"),
                    &[
                        ("UserId", user.to_owned()),
                        ("Season", number.to_string()),
                        ("Fields", item_fields()),
                        ("ImageTypeLimit", "1".to_owned()),
                        ("EnableImageTypes", "Primary,Backdrop".to_owned()),
                    ],
                    None,
                )
                .await?;
            let episodes = episodes_value
                .get("Items")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(map_item).collect())
                .unwrap_or_default();
            seasons.push(Season {
                number,
                title,
                episodes,
            });
        }
        Ok(seasons)
    }

    pub async fn image(
        &self,
        id: &str,
        kind: &str,
        width: u32,
    ) -> Result<(String, Vec<u8>), MediaError> {
        let image_type = match kind {
            "backdrop" => "Backdrop",
            _ => "Primary",
        };
        self.bytes(
            &format!("/Items/{id}/Images/{image_type}"),
            &[
                ("maxWidth", width.clamp(32, 3840).to_string()),
                ("quality", "90".to_owned()),
            ],
        )
        .await
    }

    pub async fn play(&self, id: &str, request: &PlayRequest) -> Result<PlaybackPlan, MediaError> {
        let user = self.user_id().await?;
        let item = self
            .request(
                reqwest::Method::GET,
                &format!("/Users/{user}/Items/{id}"),
                &[("Fields", item_fields())],
                None,
            )
            .await?;
        let kind = item_kind(&item).ok_or(MediaError::NotFound)?;
        if kind == ItemKind::Series {
            return Err(MediaError::BadRequest(
                "Choose an episode to play this series.".into(),
            ));
        }
        let duration_s = item
            .get("RunTimeTicks")
            .and_then(Value::as_i64)
            .map(|ticks| (ticks as f64 / TICKS_PER_SECOND).round() as i64)
            .unwrap_or(0);
        let mut body = json!({
            "DeviceProfile": device_profile(&request.caps, request.max_height),
            "EnableDirectPlay": true,
            "EnableDirectStream": true,
            "EnableTranscoding": true,
            "MaxAudioChannels": "2",
        });
        if let Some(index) = request.audio_index {
            body["AudioStreamIndex"] = json!(index);
        }
        if let Some(index) = request.subtitle_index {
            body["SubtitleStreamIndex"] = json!(index);
        }
        let info = self
            .request(
                reqwest::Method::POST,
                &format!("/Items/{id}/PlaybackInfo"),
                &[("UserId", user)],
                Some(body),
            )
            .await?;
        let source = info
            .get("MediaSources")
            .and_then(Value::as_array)
            .and_then(|sources| sources.first())
            .ok_or_else(|| MediaError::Upstream("Jellyfin has no source for this item.".into()))?;
        let media_source_id = source
            .get("Id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let direct = source
            .get("SupportsDirectPlay")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let play_session = info
            .get("PlaySessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
        let subtitles = source
            .get("MediaStreams")
            .and_then(Value::as_array)
            .map(|streams| subtitle_tracks(streams))
            .unwrap_or_default();
        let (mode, upstream) = if direct {
            let mut url = self
                .base
                .join(&format!("Videos/{id}/stream"))
                .map_err(|_| MediaError::Upstream("Jellyfin returned a bad stream URL.".into()))?;
            url.query_pairs_mut()
                .append_pair("static", "true")
                .append_pair("MediaSourceId", &media_source_id)
                .append_pair("api_key", &self.key);
            (PlayMode::Direct, url)
        } else {
            let transcoding = source
                .get("TranscodingUrl")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    MediaError::Upstream(
                        "Jellyfin could not prepare a stream for this file.".into(),
                    )
                })?;
            let mut url = self
                .base
                .join(transcoding.trim_start_matches('/'))
                .map_err(|_| MediaError::Upstream("Jellyfin returned a bad stream URL.".into()))?;
            if !url.query_pairs().any(|(key, _)| key == "api_key") {
                url.query_pairs_mut().append_pair("api_key", &self.key);
            }
            (PlayMode::Hls, url)
        };
        Ok(PlaybackPlan {
            session: play_session,
            mode,
            upstream,
            media_source_id,
            duration_s,
            subtitles,
        })
    }

    /// The secret upstream subtitle URL kept inside a ticket.
    pub fn subtitle_url(
        &self,
        item_id: &str,
        media_source_id: &str,
        index: i32,
    ) -> Result<Url, MediaError> {
        let mut url = self
            .base
            .join(&format!(
                "Videos/{item_id}/{media_source_id}/Subtitles/{index}/Stream.vtt"
            ))
            .map_err(|_| MediaError::Upstream("Jellyfin returned a bad subtitle URL.".into()))?;
        url.query_pairs_mut().append_pair("api_key", &self.key);
        Ok(url)
    }

    pub async fn subtitle(
        &self,
        item_id: &str,
        media_source_id: &str,
        index: i32,
    ) -> Result<String, MediaError> {
        let url = self.subtitle_url(item_id, media_source_id, index)?;
        let response = self
            .http
            .get(url)
            .header("authorization", self.auth())
            .send()
            .await
            .map_err(request_error)?;
        if !response.status().is_success() {
            return Err(MediaError::Upstream(format!(
                "Jellyfin answered {}.",
                response.status()
            )));
        }
        response.text().await.map_err(request_error)
    }

    pub async fn report_progress(
        &self,
        item_id: &str,
        media_source_id: &str,
        session: &str,
        position_s: i64,
        paused: bool,
    ) -> Result<(), MediaError> {
        self.request(
            reqwest::Method::POST,
            "/Sessions/Playing/Progress",
            &[],
            Some(json!({
                "ItemId": item_id,
                "MediaSourceId": media_source_id,
                "PlaySessionId": session,
                "PositionTicks": position_s.saturating_mul(10_000_000),
                "IsPaused": paused,
                "CanSeek": true,
            })),
        )
        .await
        .map(|_| ())
    }

    pub async fn report_stopped(
        &self,
        item_id: &str,
        media_source_id: &str,
        session: &str,
        position_s: i64,
    ) -> Result<(), MediaError> {
        self.request(
            reqwest::Method::POST,
            "/Sessions/Playing/Stopped",
            &[],
            Some(json!({
                "ItemId": item_id,
                "MediaSourceId": media_source_id,
                "PlaySessionId": session,
                "PositionTicks": position_s.saturating_mul(10_000_000),
            })),
        )
        .await
        .map(|_| ())
    }

    pub async fn played(&self, id: &str, played: bool) -> Result<(), MediaError> {
        let user = self.user_id().await?;
        let method = if played {
            reqwest::Method::POST
        } else {
            reqwest::Method::DELETE
        };
        self.request(
            method,
            &format!("/Users/{user}/PlayedItems/{id}"),
            &[],
            None,
        )
        .await
        .map(|_| ())
    }

    pub async fn refresh_library(&self) -> Result<(), MediaError> {
        self.request(reqwest::Method::POST, "/Library/Refresh", &[], None)
            .await
            .map(|_| ())
    }

    /// The first Jellyfin item whose name matches a completed torrent.
    pub async fn find_by_name(&self, name: &str) -> Result<Option<String>, MediaError> {
        let user = self.user_id().await?;
        let value = self
            .request(
                reqwest::Method::GET,
                &format!("/Users/{user}/Items"),
                &[
                    ("Recursive", "true".to_owned()),
                    ("SearchTerm", search_title(name)),
                    ("IncludeItemTypes", "Movie,Series,Episode".to_owned()),
                    ("Limit", "1".to_owned()),
                    ("Fields", "SeriesId".to_owned()),
                ],
                None,
            )
            .await?;
        let first = value
            .get("Items")
            .and_then(Value::as_array)
            .and_then(|items| items.first());
        Ok(first.and_then(|item| {
            item.get("SeriesId")
                .and_then(Value::as_str)
                .or_else(|| item.get("Id").and_then(Value::as_str))
                .map(str::to_owned)
        }))
    }
}

fn request_error(error: reqwest::Error) -> MediaError {
    if error.is_connect() || error.is_timeout() {
        MediaError::Unreachable("Jellyfin did not answer.".to_owned())
    } else {
        MediaError::Upstream(format!(
            "The Jellyfin request failed: {}",
            error.without_url()
        ))
    }
}

fn detail(error: &MediaError) -> String {
    error
        .detail()
        .unwrap_or_else(|| "Jellyfin failed.".to_owned())
}

fn item_fields() -> String {
    "Overview,Genres,CommunityRating,RunTimeTicks,MediaSources,MediaStreams,DateCreated,SeriesId,ParentIndexNumber,IndexNumber,UserData".to_owned()
}

fn item_kind(value: &Value) -> Option<ItemKind> {
    match value.get("Type").and_then(Value::as_str)? {
        "Movie" => Some(ItemKind::Movie),
        "Series" => Some(ItemKind::Series),
        "Episode" => Some(ItemKind::Episode),
        _ => None,
    }
}

/// Turn a release name into the title Jellyfin knows: separators become spaces and
/// everything from the year, an `S01E02`/`S01` marker or a quality tag onwards is cut.
/// `Big.Buck.Bunny.2008.1080p.BluRay.x264` → `Big Buck Bunny`.
pub fn search_title(release: &str) -> String {
    let spaced: String = release
        .chars()
        .map(|c| match c {
            '.' | '_' | '[' | ']' | '(' | ')' => ' ',
            other => other,
        })
        .collect();
    let words: Vec<&str> = spaced.split_whitespace().collect();
    // Cut at the first quality/season tag, or earlier at the last year before it
    // (so `Blade Runner 2049 2017 2160p` keeps `2049` and `1917 2019` keeps `1917`).
    let tag = words
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, word)| is_quality_or_season(word))
        .map_or(words.len(), |(index, _)| index);
    let cut = words[..tag]
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, word)| is_year(word))
        .map(|(index, _)| index)
        .next_back()
        .unwrap_or(tag);
    let mut kept: Vec<&str> = words[..cut].to_vec();
    while kept.last().is_some_and(|word| *word == "-") {
        kept.pop();
    }
    let title = kept.join(" ");
    if title.is_empty() {
        release.trim().to_owned()
    } else {
        title
    }
}

fn is_year(word: &str) -> bool {
    word.len() == 4
        && word.chars().all(|c| c.is_ascii_digit())
        && (word.starts_with("19") || word.starts_with("20"))
}

fn is_quality_or_season(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let season = bytes.len() >= 3
        && bytes[0] == b's'
        && bytes[1].is_ascii_digit()
        && bytes[2].is_ascii_digit()
        && lower[3..].chars().all(|c| c.is_ascii_digit() || c == 'e');
    const TAGS: &[&str] = &[
        "480p", "576p", "720p", "1080p", "1080i", "2160p", "4k", "uhd", "bluray", "blu-ray",
        "brrip", "bdrip", "webrip", "web-dl", "webdl", "web", "hdtv", "dvdrip", "x264", "x265",
        "h264", "h265", "hevc", "remux", "proper", "repack", "complete",
    ];
    season || TAGS.contains(&lower.as_str())
}

fn map_item(value: &Value) -> Option<Item> {
    let id = value.get("Id").and_then(Value::as_str)?.to_owned();
    let kind = item_kind(value)?;
    let title = value.get("Name").and_then(Value::as_str)?.to_owned();
    let position = value
        .get("UserData")
        .and_then(|data| data.get("PlaybackPositionTicks"))
        .and_then(Value::as_i64)
        .map(|ticks| (ticks as f64 / TICKS_PER_SECOND).round() as i64)
        .unwrap_or(0);
    let played = value
        .get("UserData")
        .and_then(|data| data.get("Played"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let progress = (position > 0 || played).then_some(Progress {
        position_s: position,
        played,
    });
    let has_poster = value
        .get("ImageTags")
        .and_then(|tags| tags.get("Primary"))
        .is_some();
    let has_backdrop = value
        .get("BackdropImageTags")
        .and_then(Value::as_array)
        .is_some_and(|tags| !tags.is_empty());
    Some(Item {
        id: id.clone(),
        kind,
        title,
        year: value
            .get("ProductionYear")
            .and_then(Value::as_i64)
            .map(|year| year as i32),
        overview: value
            .get("Overview")
            .and_then(Value::as_str)
            .map(str::to_owned),
        runtime_s: value
            .get("RunTimeTicks")
            .and_then(Value::as_i64)
            .map(|ticks| (ticks as f64 / TICKS_PER_SECOND).round() as i64),
        genres: value
            .get("Genres")
            .and_then(Value::as_array)
            .map(|genres| {
                genres
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        rating: value.get("CommunityRating").and_then(Value::as_f64),
        poster: has_poster.then(|| format!("/api/media/images/{id}?type=poster&w=300")),
        backdrop: has_backdrop.then(|| format!("/api/media/images/{id}?type=backdrop&w=1280")),
        progress,
        added_at: value
            .get("DateCreated")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(now_rfc3339),
        series_id: value
            .get("SeriesId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        season: value
            .get("ParentIndexNumber")
            .and_then(Value::as_i64)
            .map(|value| value as i32),
        episode: value
            .get("IndexNumber")
            .and_then(Value::as_i64)
            .map(|value| value as i32),
    })
}

fn streams(value: &Value) -> &[Value] {
    value
        .get("MediaSources")
        .and_then(Value::as_array)
        .and_then(|sources| sources.first())
        .and_then(|source| source.get("MediaStreams"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn tracks(value: &Value) -> (Vec<Track>, Vec<Track>) {
    let mut audio = Vec::new();
    let mut subtitles = Vec::new();
    for stream in streams(value) {
        let Some(stream_type) = stream.get("Type").and_then(Value::as_str) else {
            continue;
        };
        let index = stream.get("Index").and_then(Value::as_i64).unwrap_or(0) as i32;
        let label = stream
            .get("DisplayTitle")
            .and_then(Value::as_str)
            .or_else(|| stream.get("Language").and_then(Value::as_str))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Track {index}"));
        let track = Track {
            index,
            label,
            lang: stream
                .get("Language")
                .and_then(Value::as_str)
                .map(str::to_owned),
            is_default: stream
                .get("IsDefault")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        };
        match stream_type {
            "Audio" => audio.push(track),
            "Subtitle" => subtitles.push(track),
            _ => {}
        }
    }
    (audio, subtitles)
}

fn subtitle_tracks(streams: &[Value]) -> Vec<SubtitleTrack> {
    streams
        .iter()
        .filter(|stream| stream.get("Type").and_then(Value::as_str) == Some("Subtitle"))
        .filter_map(|stream| {
            let index = stream.get("Index").and_then(Value::as_i64)? as i32;
            let label = stream
                .get("DisplayTitle")
                .and_then(Value::as_str)
                .or_else(|| stream.get("Language").and_then(Value::as_str))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Subtitle {index}"));
            Some(SubtitleTrack {
                index,
                label,
                lang: stream
                    .get("Language")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        })
        .collect()
}

fn device_profile(caps: &Caps, max_height: Option<i32>) -> Value {
    let containers = join_or(&caps.containers, "mp4,mkv,webm");
    let video = join_or(&caps.video, "h264,vp9,av1");
    let audio = join_or(&caps.audio, "aac,mp3,opus,flac");
    let mut profile = json!({
        "Name": "SAIL",
        "MaxStreamingBitrate": 120_000_000,
        "DirectPlayProfiles": [{
            "Container": containers,
            "Type": "Video",
            "VideoCodec": video,
            "AudioCodec": audio,
        }],
        "TranscodingProfiles": [{
            "Container": "ts",
            "Type": "Video",
            "VideoCodec": "h264",
            "AudioCodec": "aac",
            "Protocol": "hls",
            "Context": "Streaming",
        }],
    });
    if let Some(height) = max_height {
        profile["MaxStaticBitrate"] = json!(120_000_000);
        profile["CodecProfiles"] = json!([{
            "Type": "Video",
            "Conditions": [{"Condition": "LessThanEqual", "Property": "Height", "Value": height.to_string()}],
        }]);
    }
    profile
}

fn join_or(values: &[String], fallback: &str) -> String {
    if values.is_empty() {
        fallback.to_owned()
    } else {
        values.join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::search_title;

    #[test]
    fn release_names_become_library_titles() {
        let cases = [
            ("Big.Buck.Bunny.2008.1080p.BluRay.x264", "Big Buck Bunny"),
            ("Big Buck Bunny 2008 1080p", "Big Buck Bunny"),
            ("Sintel (2010) [1080p] [WEBRip]", "Sintel"),
            ("The.Expanse.S02E05.720p.HDTV.x264", "The Expanse"),
            ("Some Show S01 COMPLETE 1080p", "Some Show"),
            ("Blade_Runner_2049_2017_2160p_UHD", "Blade Runner 2049"),
            ("1917.2019.1080p", "1917"),
            ("Tears of Steel", "Tears of Steel"),
        ];
        for (release, title) in cases {
            assert_eq!(search_title(release), title, "{release}");
        }
    }
}
