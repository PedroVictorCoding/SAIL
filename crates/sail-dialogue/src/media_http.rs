//! SAIL Media's owner API, nested at `/api/media`.
//!
//! Library, search, downloads and settings need the owner bearer token. Playback
//! creates a ticket; `/stream`, `/hls` and `/subs` accept only that ticket, so an
//! `<video>` element never needs the owner token and never sees a Jellyfin URL.
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use sail_bridge::media::{
    AddDownloadRequest, AddDownloadResponse, ApiError, DownloadKind, DownloadsResponse, ItemDetail,
    ItemKind, ItemsResponse, JellyfinConnectRequest, LibraryResponse, MediaError, MediaService,
    PlayRequest, PlayResponse, PlayedRequest, ProgressRequest, SearchResponse, Settings,
    SettingsUpdate, StatusResponse, StopRequest,
};
use sail_guardian::authority::ApprovalAuthority;
use serde::Deserialize;
use std::sync::Arc;

type Failure = (StatusCode, Json<ApiError>);

struct MediaState {
    service: Arc<MediaService>,
    authority: Option<ApprovalAuthority>,
}

/// Build the routes from the owner's environment and start the ten-second watchdog.
pub fn routes(authority: Option<ApprovalAuthority>) -> Router {
    let service = Arc::new(MediaService::from_env());
    service.spawn_watchdog();
    router(service, authority)
}

/// Build routes around an existing service (tests and the integration harness).
pub fn router(service: Arc<MediaService>, authority: Option<ApprovalAuthority>) -> Router {
    let state = Arc::new(MediaState { service, authority });
    Router::new()
        .route("/status", get(status))
        .route("/library", get(library))
        .route("/continue", get(continue_items))
        .route("/recent", get(recent))
        .route("/items/:id", get(item))
        .route("/items/:id/play", post(play))
        .route("/items/:id/played", post(played))
        .route("/images/:id", get(image))
        .route("/sessions/:session/progress", post(progress))
        .route("/sessions/:session/stop", post(stop_session))
        .route("/stream/:ticket", get(stream))
        .route("/hls/:ticket/*path", get(hls))
        .route("/subs/:ticket/:file", get(subtitle))
        .route("/search", get(search))
        .route("/downloads", get(downloads).post(add_download))
        .route("/downloads/:id/pause", post(pause))
        .route("/downloads/:id/resume", post(resume))
        .route("/downloads/:id", delete(remove_download))
        .route("/settings", get(get_settings).put(put_settings))
        .route("/settings/jellyfin", post(connect_jellyfin))
        .with_state(state)
}

fn authorize(state: &MediaState, headers: &HeaderMap) -> Result<(), Failure> {
    let deny = |code| (code, Json(owner_required()));
    let authority = state
        .authority
        .as_ref()
        .ok_or_else(|| deny(StatusCode::SERVICE_UNAVAILABLE))?;
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| deny(StatusCode::UNAUTHORIZED))?;
    if !authority.authenticates(token) {
        return Err(deny(StatusCode::UNAUTHORIZED));
    }
    Ok(())
}

fn failure(error: MediaError) -> Failure {
    let status = match error.code() {
        sail_bridge::media::ErrorCode::VpnDown => StatusCode::CONFLICT,
        sail_bridge::media::ErrorCode::NotConfigured => StatusCode::SERVICE_UNAVAILABLE,
        sail_bridge::media::ErrorCode::Unreachable => StatusCode::BAD_GATEWAY,
        sail_bridge::media::ErrorCode::NotFound => StatusCode::NOT_FOUND,
        sail_bridge::media::ErrorCode::BadRequest => StatusCode::BAD_REQUEST,
        sail_bridge::media::ErrorCode::Upstream => StatusCode::BAD_GATEWAY,
    };
    (
        status,
        Json(ApiError {
            error: error.code(),
            detail: error.detail(),
        }),
    )
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn empty() -> Response {
    no_store(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct LibraryQuery {
    kind: Option<String>,
    q: Option<String>,
    sort: Option<String>,
    cursor: Option<String>,
}

fn item_kind(kind: Option<&str>) -> Result<Option<ItemKind>, Failure> {
    match kind {
        None => Ok(None),
        Some("movie") => Ok(Some(ItemKind::Movie)),
        Some("series") => Ok(Some(ItemKind::Series)),
        Some(_) => Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: sail_bridge::media::ErrorCode::BadRequest,
                detail: Some("kind must be movie or series.".into()),
            }),
        )),
    }
}

fn download_kind(kind: Option<&str>) -> Result<Option<DownloadKind>, Failure> {
    match kind {
        None => Ok(None),
        Some("movie") => Ok(Some(DownloadKind::Movie)),
        Some("tv") => Ok(Some(DownloadKind::Tv)),
        Some(_) => Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: sail_bridge::media::ErrorCode::BadRequest,
                detail: Some("kind must be movie or tv.".into()),
            }),
        )),
    }
}

async fn status(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
) -> Result<Json<StatusResponse>, Failure> {
    authorize(&state, &headers)?;
    Ok(Json(state.service.status().await))
}

async fn library(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Query(query): Query<LibraryQuery>,
) -> Result<Json<LibraryResponse>, Failure> {
    authorize(&state, &headers)?;
    let kind = item_kind(query.kind.as_deref())?;
    let sort = query.sort.as_deref().unwrap_or("added");
    if !matches!(sort, "added" | "title" | "year") {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: sail_bridge::media::ErrorCode::BadRequest,
                detail: Some("sort must be added, title or year.".into()),
            }),
        ));
    }
    Ok(Json(
        state
            .service
            .library(
                kind,
                query.q.as_deref().unwrap_or(""),
                sort,
                query.cursor.as_deref(),
            )
            .await
            .map_err(failure)?,
    ))
}

async fn continue_items(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
) -> Result<Json<ItemsResponse>, Failure> {
    authorize(&state, &headers)?;
    Ok(Json(ItemsResponse {
        items: state.service.continue_items().await.map_err(failure)?,
    }))
}

async fn recent(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
) -> Result<Json<ItemsResponse>, Failure> {
    authorize(&state, &headers)?;
    Ok(Json(ItemsResponse {
        items: state.service.recent().await.map_err(failure)?,
    }))
}

async fn item(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<ItemDetail>, Failure> {
    authorize(&state, &headers)?;
    Ok(Json(state.service.item(&id).await.map_err(failure)?))
}

#[derive(Deserialize)]
struct ImageQuery {
    #[serde(rename = "type")]
    kind: Option<String>,
    w: Option<u32>,
}

async fn image(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<ImageQuery>,
) -> Result<Response, Failure> {
    authorize(&state, &headers)?;
    let kind = query.kind.as_deref().unwrap_or("poster");
    if !matches!(kind, "poster" | "backdrop") {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: sail_bridge::media::ErrorCode::BadRequest,
                detail: Some("type must be poster or backdrop.".into()),
            }),
        ));
    }
    let (content_type, bytes) = state
        .service
        .image(&id, kind, query.w.unwrap_or(300))
        .await
        .map_err(failure)?;
    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "private, max-age=86400".to_owned()),
        ],
        bytes,
    )
        .into_response())
}

async fn play(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<PlayRequest>,
) -> Result<Json<PlayResponse>, Failure> {
    authorize(&state, &headers)?;
    Ok(Json(
        state.service.play(&id, &request).await.map_err(failure)?,
    ))
}

async fn progress(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Path(session): Path<String>,
    Json(body): Json<ProgressRequest>,
) -> Result<Response, Failure> {
    authorize(&state, &headers)?;
    state
        .service
        .progress(&session, body.position_s, body.paused)
        .await
        .map_err(failure)?;
    Ok(empty())
}

async fn stop_session(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Path(session): Path<String>,
    Json(body): Json<StopRequest>,
) -> Result<Response, Failure> {
    authorize(&state, &headers)?;
    state
        .service
        .stop_session(&session, body.position_s)
        .await
        .map_err(failure)?;
    Ok(empty())
}

async fn played(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PlayedRequest>,
) -> Result<Response, Failure> {
    authorize(&state, &headers)?;
    state
        .service
        .played(&id, body.played)
        .await
        .map_err(failure)?;
    Ok(empty())
}

async fn stream(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Path(ticket): Path<String>,
) -> Result<Response, Failure> {
    let Some(ticket) = state.service.tickets().get(&ticket) else {
        return Err((
            StatusCode::FORBIDDEN,
            Json(ApiError {
                error: sail_bridge::media::ErrorCode::NotFound,
                detail: Some("This stream link has expired.".into()),
            }),
        ));
    };
    let range = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok());
    let upstream = state
        .service
        .open_stream(&ticket, range)
        .await
        .map_err(failure)?;
    let status = upstream.status();
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/octet-stream"));
    let content_length = upstream.headers().get(header::CONTENT_LENGTH).cloned();
    let content_range = upstream.headers().get(header::CONTENT_RANGE).cloned();
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes");
    if let Some(length) = content_length {
        response = response.header(header::CONTENT_LENGTH, length);
    }
    if let Some(range) = content_range {
        response = response.header(header::CONTENT_RANGE, range);
    }
    Ok(no_store(
        response
            .body(Body::from_stream(upstream.bytes_stream()))
            .expect("stream response"),
    ))
}

async fn hls(
    State(state): State<Arc<MediaState>>,
    Path((ticket_id, path)): Path<(String, String)>,
) -> Result<Response, Failure> {
    let Some(ticket) = state.service.tickets().get(&ticket_id) else {
        return Err((
            StatusCode::FORBIDDEN,
            Json(ApiError {
                error: sail_bridge::media::ErrorCode::NotFound,
                detail: Some("This stream link has expired.".into()),
            }),
        ));
    };
    let path = path.trim_start_matches('/');
    let (upstream, base) = state
        .service
        .open_hls(&ticket, path)
        .await
        .map_err(failure)?;
    if base.path().ends_with(".m3u8") {
        let text = upstream.text().await.map_err(|_| {
            failure(MediaError::Upstream(
                "The playlist could not be read.".into(),
            ))
        })?;
        let rewritten = state.service.rewrite_playlist(&ticket_id, &base, &text);
        return Ok(no_store(
            (
                [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                rewritten,
            )
                .into_response(),
        ));
    }
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/octet-stream"));
    Ok(no_store(
        Response::builder()
            .status(upstream.status())
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from_stream(upstream.bytes_stream()))
            .expect("hls response"),
    ))
}

async fn subtitle(
    State(state): State<Arc<MediaState>>,
    Path((ticket_id, file)): Path<(String, String)>,
) -> Result<Response, Failure> {
    let Some(ticket) = state.service.tickets().get(&ticket_id) else {
        return Err((
            StatusCode::FORBIDDEN,
            Json(ApiError {
                error: sail_bridge::media::ErrorCode::NotFound,
                detail: Some("This subtitle link has expired.".into()),
            }),
        ));
    };
    let index = file
        .strip_suffix(".vtt")
        .and_then(|index| index.parse::<i32>().ok())
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Json(ApiError {
                    error: sail_bridge::media::ErrorCode::BadRequest,
                    detail: Some("The subtitle URL is not valid.".into()),
                }),
            )
        })?;
    let text = state
        .service
        .open_subtitle(&ticket, index)
        .await
        .map_err(failure)?;
    Ok(no_store(
        ([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], text).into_response(),
    ))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
    kind: Option<String>,
}

async fn search(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchResponse>, Failure> {
    authorize(&state, &headers)?;
    let text = query.q.as_deref().unwrap_or("").trim();
    if text.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: sail_bridge::media::ErrorCode::BadRequest,
                detail: Some("Type something to search for.".into()),
            }),
        ));
    }
    let kind = download_kind(query.kind.as_deref())?;
    Ok(Json(
        state.service.search(text, kind).await.map_err(failure)?,
    ))
}

async fn add_download(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Json(request): Json<AddDownloadRequest>,
) -> Result<Response, Failure> {
    authorize(&state, &headers)?;
    let download = state.service.add_download(request).await.map_err(failure)?;
    Ok((StatusCode::CREATED, Json(AddDownloadResponse { download })).into_response())
}

async fn downloads(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
) -> Result<Json<DownloadsResponse>, Failure> {
    authorize(&state, &headers)?;
    Ok(Json(state.service.downloads().await.map_err(failure)?))
}

async fn pause(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    authorize(&state, &headers)?;
    state.service.pause(&id).await.map_err(failure)?;
    Ok(empty())
}

async fn resume(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    authorize(&state, &headers)?;
    state.service.resume(&id).await.map_err(failure)?;
    Ok(empty())
}

#[derive(Deserialize)]
struct DeleteQuery {
    files: Option<String>,
}

async fn remove_download(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<DeleteQuery>,
) -> Result<Response, Failure> {
    authorize(&state, &headers)?;
    let delete_files = match query.files.as_deref() {
        None | Some("keep") => false,
        Some("delete") => true,
        Some(_) => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(ApiError {
                    error: sail_bridge::media::ErrorCode::BadRequest,
                    detail: Some("files must be keep or delete.".into()),
                }),
            ));
        }
    };
    state
        .service
        .delete(&id, delete_files)
        .await
        .map_err(failure)?;
    Ok(empty())
}

async fn get_settings(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
) -> Result<Json<Settings>, Failure> {
    authorize(&state, &headers)?;
    Ok(Json(state.service.settings()))
}

async fn put_settings(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Json(update): Json<SettingsUpdate>,
) -> Result<Response, Failure> {
    authorize(&state, &headers)?;
    state.service.update_settings(update).map_err(failure)?;
    Ok(empty())
}

async fn connect_jellyfin(
    State(state): State<Arc<MediaState>>,
    headers: HeaderMap,
    Json(body): Json<JellyfinConnectRequest>,
) -> Result<Response, Failure> {
    authorize(&state, &headers)?;
    state
        .service
        .connect_jellyfin(&body.url, &body.api_key)
        .await
        .map_err(failure)?;
    Ok(empty())
}

fn owner_required() -> ApiError {
    ApiError {
        error: sail_bridge::media::ErrorCode::BadRequest,
        detail: Some("Owner authentication required".into()),
    }
}
