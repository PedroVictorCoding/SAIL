//! `/api/media` against fake Jellyfin, qBittorrent, gluetun and indexer servers.
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{HeaderMap, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use sail_bridge::media::{
    GluetunClient, JellyfinClient, MediaPaths, MediaService, QbittorrentClient, X1337Indexer,
};
use sail_dialogue::media_http;
use sail_guardian::authority::ApprovalAuthority;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tower::ServiceExt;

const TOKEN: &str = "media-owner-token-0123456789abcdef";
const JF_KEY: &str = "fake-jf-key";
const QBT_PASS: &str = "fake-qbt-pass";
const VPN_KEY: &str = "fake-vpn-control-key";
const MAGNET: &str = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
const RESULT_ID: &str = "1337x:0123456789abcdef0123456789abcdef01234567";

// ---------------------------------------------------------------- fake servers

#[derive(Default)]
struct JfState {
    direct: AtomicBool,
    refreshed: AtomicUsize,
    progress: Mutex<Vec<(i64, bool)>>,
}

#[derive(Default)]
struct QbtState {
    add: AtomicUsize,
    add_body: Mutex<String>,
    stopped: Mutex<Vec<String>>,
    started: Mutex<Vec<String>>,
    /// qBittorrent's `current_network_interface` preference.
    interface: Mutex<String>,
    /// While set, `/torrents/start` answers 500 (a failing resume).
    fail_start: AtomicBool,
}

fn jellyfin_app(state: Arc<JfState>) -> Router {
    Router::new()
        .route("/System/Info", get(system_info))
        .route("/Users", get(users))
        .route("/Users/:uid/Items", get(items))
        .route("/Users/:uid/Items/Resume", get(items))
        .route("/Users/:uid/NextUp", get(empty_items))
        .route("/Users/:uid/Items/:id", get(item))
        .route("/Items/:id/PlaybackInfo", post(playback_info))
        .route("/Items/:id/Images/:kind", get(image))
        .route("/Sessions/Playing/Progress", post(progress))
        .route("/Sessions/Playing/Stopped", post(stopped))
        .route("/Users/:uid/PlayedItems/:id", post(played).delete(played))
        .route("/Library/Refresh", post(refresh))
        .route("/Videos/:id/stream", get(video))
        .route("/Videos/:id/:ms/Subtitles/:index/Stream.vtt", get(subtitle))
        .route("/videos/:id/master.m3u8", get(master))
        .route("/videos/:id/v0/main.m3u8", get(variant))
        .route("/videos/:id/v0/seg0.ts", get(segment))
        .with_state(state)
}

fn authorized(headers: &HeaderMap) -> bool {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == format!("MediaBrowser Token=\"{JF_KEY}\""))
}

fn item_json() -> Value {
    json!({
        "Id": "mov-1",
        "Name": "Big Buck Bunny",
        "Type": "Movie",
        "ProductionYear": 2008,
        "Overview": "A giant rabbit takes revenge on three bullying rodents.",
        "RunTimeTicks": 5_960_000_000i64,
        "Genres": ["Animation", "Comedy"],
        "CommunityRating": 8.1,
        "ImageTags": {"Primary": "tag"},
        "BackdropImageTags": ["tag"],
        "DateCreated": "2026-11-20T18:30:00Z",
        "UserData": {"PlaybackPositionTicks": 24_000_000_000i64, "Played": false},
        "MediaSources": [source(true)],
    })
}

fn source(direct: bool) -> Value {
    json!({
        "Id": "ms-1",
        "SupportsDirectPlay": direct,
        "TranscodingUrl": "/videos/mov-1/master.m3u8?api_key=fake-jf-key",
        "MediaStreams": [
            {"Type": "Audio", "Index": 1, "DisplayTitle": "English AAC", "Language": "eng", "IsDefault": true},
            {"Type": "Subtitle", "Index": 3, "DisplayTitle": "English", "Language": "eng"},
        ],
    })
}

async fn system_info(State(_): State<Arc<JfState>>, headers: HeaderMap) -> Response {
    if authorized(&headers) {
        Json(json!({"Version": "10.11.11"})).into_response()
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

async fn users(State(_): State<Arc<JfState>>, headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(json!([{"Id": "user-1"}])).into_response()
}

async fn items(
    State(_): State<Arc<JfState>>,
    headers: HeaderMap,
    Path(_uid): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !authorized(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if query.contains_key("SearchTerm") {
        return Json(json!({"TotalRecordCount": 1, "Items": [item_json()]})).into_response();
    }
    Json(json!({"TotalRecordCount": 1, "Items": [item_json()]})).into_response()
}

async fn empty_items() -> Json<Value> {
    Json(json!({"TotalRecordCount": 0, "Items": []}))
}

async fn item(
    State(_): State<Arc<JfState>>,
    headers: HeaderMap,
    Path((_uid, id)): Path<(String, String)>,
) -> Response {
    if !authorized(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if id == "bad" {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    Json(item_json()).into_response()
}

async fn playback_info(State(state): State<Arc<JfState>>, Path(_id): Path<String>) -> Json<Value> {
    let direct = state.direct.load(Ordering::SeqCst);
    Json(json!({"PlaySessionId": "ps-1", "MediaSources": [source(direct)]}))
}

async fn image(Path((_id, _kind)): Path<(String, String)>) -> Response {
    (
        [(header::CONTENT_TYPE, "image/png")],
        include_bytes!("../../../scripts/ui/fixtures/media/poster.png"),
    )
        .into_response()
}

async fn progress(State(state): State<Arc<JfState>>, Json(body): Json<Value>) -> StatusCode {
    let ticks = body
        .get("PositionTicks")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let paused = body
        .get("IsPaused")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    state.progress.lock().unwrap().push((ticks, paused));
    StatusCode::NO_CONTENT
}

async fn stopped() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn played() -> Json<Value> {
    Json(json!({"Played": true, "PlayCount": 1}))
}

async fn refresh(State(state): State<Arc<JfState>>) -> StatusCode {
    state.refreshed.fetch_add(1, Ordering::SeqCst);
    StatusCode::NO_CONTENT
}

async fn video(headers: HeaderMap, Path(_id): Path<String>) -> Response {
    let body = Bytes::from_static(b"0123456789abcdefghijklmnopqrstuvwxyz");
    if let Some(range) = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
    {
        let spec = range.trim_start_matches("bytes=");
        let (start, end) = spec.split_once('-').unwrap_or(("0", ""));
        let start: usize = start.parse().unwrap_or(0);
        let end: usize = end.parse().unwrap_or(body.len().saturating_sub(1));
        let end = end.min(body.len().saturating_sub(1));
        let slice = body.slice(start..=end);
        return (
            StatusCode::PARTIAL_CONTENT,
            [
                (header::CONTENT_TYPE, "video/mp4".to_owned()),
                (
                    header::CONTENT_RANGE,
                    format!("bytes {start}-{end}/{}", body.len()),
                ),
            ],
            slice,
        )
            .into_response();
    }
    ([(header::CONTENT_TYPE, "video/mp4")], body).into_response()
}

async fn master() -> Response {
    let text = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000
v0/main.m3u8
#EXTINF:6.0,
http://127.0.0.1:9/absolute-secret.ts?token=leak
";
    (
        [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
        text,
    )
        .into_response()
}

async fn variant() -> Response {
    let text = "#EXTM3U\n#EXTINF:6.0,\nseg0.ts\n";
    (
        [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
        text,
    )
        .into_response()
}

async fn segment() -> Response {
    (
        [(header::CONTENT_TYPE, "video/mp2t")],
        Bytes::from_static(b"segment-bytes"),
    )
        .into_response()
}

async fn subtitle() -> Response {
    (
        [(header::CONTENT_TYPE, "text/vtt")],
        "WEBVTT\n\n00:00.000 --> 00:02.000\nHello\n",
    )
        .into_response()
}

fn qbittorrent_app(state: Arc<QbtState>) -> Router {
    Router::new()
        .route("/api/v2/auth/login", post(login))
        .route("/api/v2/app/version", get(version))
        .route("/api/v2/torrents/info", get(torrents))
        .route("/api/v2/torrents/add", post(add))
        .route("/api/v2/torrents/createCategory", post(ok))
        .route("/api/v2/torrents/stop", post(stop))
        .route("/api/v2/torrents/start", post(start))
        .route("/api/v2/torrents/delete", post(ok))
        .route("/api/v2/app/preferences", get(preferences))
        .route("/api/v2/app/setPreferences", post(set_preferences))
        .layer(axum::middleware::from_fn(qbt_session))
        .with_state(state)
}

/// qBittorrent 5.3: 204 with a port-named session cookie; a wrong password is 401.
async fn login(body: Bytes) -> Response {
    let body = String::from_utf8_lossy(&body);
    if body.contains("password=fake-qbt-pass") || body.contains("fake-qbt-pass") {
        (
            StatusCode::NO_CONTENT,
            [(
                header::SET_COOKIE,
                "QBT_SID_18090=abc+/def=; HttpOnly; SameSite=Lax; path=/",
            )],
        )
            .into_response()
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

/// Every API call except login needs the session cookie, like the real WebUI.
async fn qbt_session(request: Request<Body>, next: axum::middleware::Next) -> Response {
    let login = request.uri().path().ends_with("/auth/login");
    let has_session = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("QBT_SID_18090=abc+/def="));
    if login || has_session {
        next.run(request).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

async fn version() -> &'static str {
    "v5.3.1"
}

async fn torrents() -> Json<Value> {
    Json(json!([
        {
            "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "name": "Big Buck Bunny 2008 1080p",
            "category": "movies",
            "state": "downloading",
            "progress": 0.4,
            "size": 1000,
            "dlspeed": 100,
            "upspeed": 10,
            "eta": 600,
            "num_leechs": 4,
            "ratio": 0.1,
            "added_on": 1_764_000_000i64,
        },
        {
            "hash": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "name": "Owner paused film",
            "category": "movies",
            "state": "pausedUP",
            "progress": 1.0,
            "size": 2000,
            "dlspeed": 0,
            "upspeed": 0,
            "eta": 8_640_000,
            "num_leechs": 0,
            "ratio": 1.0,
            "added_on": 1_763_000_000i64,
        }
    ]))
}

async fn add(State(state): State<Arc<QbtState>>, body: Bytes) -> &'static str {
    state.add.fetch_add(1, Ordering::SeqCst);
    *state.add_body.lock().unwrap() = String::from_utf8_lossy(&body).into_owned();
    "Ok."
}

async fn preferences(State(state): State<Arc<QbtState>>) -> Json<Value> {
    Json(json!({"current_network_interface": state.interface.lock().unwrap().clone()}))
}

async fn set_preferences(State(state): State<Arc<QbtState>>, body: Bytes) -> &'static str {
    let body = String::from_utf8_lossy(&body);
    if body.contains("tun0") {
        *state.interface.lock().unwrap() = "tun0".into();
    }
    "Ok."
}

async fn ok() -> &'static str {
    "Ok."
}

async fn stop(State(state): State<Arc<QbtState>>, body: Bytes) -> &'static str {
    state
        .stopped
        .lock()
        .unwrap()
        .push(String::from_utf8_lossy(&body).into_owned());
    "Ok."
}

async fn start(State(state): State<Arc<QbtState>>, body: Bytes) -> Response {
    if state.fail_start.load(Ordering::SeqCst) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    state
        .started
        .lock()
        .unwrap()
        .push(String::from_utf8_lossy(&body).into_owned());
    "Ok.".into_response()
}

/// gluetun 3.41: every control route is private; without the API key it answers 404.
fn gluetun_app(up: Arc<AtomicBool>) -> Router {
    Router::new()
        .route("/v1/vpn/status", get(move || vpn_status(up.clone())))
        .route("/v1/publicip/ip", get(public_ip))
        .route("/v1/portforward", get(port_forwarded))
        .layer(axum::middleware::from_fn(gluetun_auth))
}

async fn gluetun_auth(request: Request<Body>, next: axum::middleware::Next) -> Response {
    let allowed = request
        .headers()
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        == Some(VPN_KEY);
    if allowed {
        next.run(request).await
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn vpn_status(up: Arc<AtomicBool>) -> Json<Value> {
    Json(json!({"status": if up.load(Ordering::SeqCst) { "running" } else { "stopped" }}))
}

async fn public_ip() -> Json<Value> {
    Json(json!({"public_ip": "203.0.113.7", "country": "Netherlands"}))
}

async fn port_forwarded() -> Json<Value> {
    Json(json!({"port": 51413}))
}

fn indexer_app() -> Router {
    Router::new().route("/", get(|| async { "ok" })).route(
        "/1337x/:query",
        get(|| async {
            Json(json!([{
                "name": "Big Buck Bunny 2008 1080p",
                "magnet": MAGNET,
                "Seeders": "120",
                "Leechers": "8",
                "Size": "1.4 GB",
                "Date": "2024-01-02",
                "otherDetails": {"category": "Movies"},
            }]))
        }),
    )
}

// ------------------------------------------------------------------- harness

struct Harness {
    jf: Arc<JfState>,
    qbt: Arc<QbtState>,
    vpn: Arc<AtomicBool>,
    paths: MediaPaths,
    jellyfin: String,
    qbittorrent: String,
    gluetun: String,
    indexer: String,
    _tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.paths.root());
    }
}

async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake listener");
    let address = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{}", address.port()), task)
}

async fn harness() -> Harness {
    let jf = Arc::new(JfState::default());
    jf.direct.store(true, Ordering::SeqCst);
    let qbt = Arc::new(QbtState::default());
    let vpn = Arc::new(AtomicBool::new(true));

    let (jellyfin, t1) = serve(jellyfin_app(jf.clone())).await;
    let (qbittorrent, t2) = serve(qbittorrent_app(qbt.clone())).await;
    let (gluetun, t3) = serve(gluetun_app(vpn.clone())).await;
    let (indexer, t4) = serve(indexer_app()).await;
    let root =
        std::env::temp_dir().join(format!("sail-media-http-{}", uuid::Uuid::new_v4().simple()));
    let paths = MediaPaths::new(&root);
    paths.ensure().expect("media paths");
    Harness {
        jf,
        qbt,
        vpn,
        paths,
        jellyfin,
        qbittorrent,
        gluetun,
        indexer,
        _tasks: vec![t1, t2, t3, t4],
    }
}

impl Harness {
    fn service(&self) -> Arc<MediaService> {
        let http = reqwest::Client::new();
        let jellyfin = JellyfinClient::new(&self.jellyfin, JF_KEY.into(), http.clone()).unwrap();
        let qbittorrent = QbittorrentClient::new(
            &self.qbittorrent,
            "admin".into(),
            QBT_PASS.into(),
            http.clone(),
        )
        .unwrap();
        let indexer = Arc::new(X1337Indexer::new(&self.indexer, http.clone()).unwrap());
        let gluetun = GluetunClient::new(&self.gluetun, http.clone())
            .unwrap()
            .with_api_key(Some(VPN_KEY.into()));
        Arc::new(MediaService::with_parts(
            self.paths.clone(),
            Some(jellyfin),
            Some(qbittorrent),
            Some(indexer),
            Some(gluetun),
        ))
    }

    fn unconfigured(&self) -> Arc<MediaService> {
        Arc::new(MediaService::with_parts(
            self.paths.clone(),
            None,
            None,
            None,
            None,
        ))
    }
}

fn media_app(service: Arc<MediaService>) -> Router {
    media_http::router(service, ApprovalAuthority::new(TOKEN).ok())
}

fn owner(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {TOKEN}"))
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body")
        .to_vec();
    (status, headers, body)
}

fn json(body: &[u8]) -> Value {
    serde_json::from_slice(body).expect("json body")
}

/// The media router is tested un-nested; strip the prefix the contract puts in URLs.
fn local(url: &str) -> String {
    url.strip_prefix("/api/media").unwrap_or(url).to_owned()
}

// --------------------------------------------------------------------- tests

#[tokio::test]
async fn media_owner_auth_and_first_run() {
    let h = harness().await;
    let app = media_app(h.service());

    let (status, _, _) = send(&app, Request::get("/status").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, body) = send(&app, owner("GET", "/status").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let status: Value = json(&body);
    assert_eq!(status["vpn"]["state"], "connected");
    assert_eq!(status["jellyfin"]["state"], "ok");

    let first = media_app(h.unconfigured());
    let (status, _, body) =
        send(&first, owner("GET", "/status").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    let status: Value = json(&body);
    assert_eq!(status["jellyfin"]["state"], "not_configured");
    assert_eq!(status["downloader"]["state"], "not_configured");
    assert_eq!(status["indexer"]["state"], "not_configured");
    assert_eq!(status["vpn"]["state"], "not_configured");

    let (status, _, body) = send(
        &first,
        owner("GET", "/library").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json(&body)["error"], "not_configured");
}

#[tokio::test]
async fn media_library_play_direct_and_progress() {
    let h = harness().await;
    let app = media_app(h.service());

    let (status, _, body) = send(
        &app,
        owner("GET", "/library?kind=movie&sort=title")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = json(&body);
    assert_eq!(body["items"][0]["title"], "Big Buck Bunny");
    assert_eq!(body["items"][0]["kind"], "movie");
    assert!(
        body["items"][0]["poster"]
            .as_str()
            .unwrap()
            .starts_with("/api/media/images/mov-1")
    );

    for path in ["/continue", "/recent"] {
        let (status, _, body) = send(&app, owner("GET", path).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        assert!(json(&body)["items"].is_array());
    }

    let (status, _, body) = send(
        &app,
        owner("GET", "/items/mov-1").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail = json(&body);
    assert_eq!(detail["audio"][0]["default"], true);
    assert_eq!(detail["subtitles"][0]["index"], 3);

    let (status, headers, body) = send(
        &app,
        owner("GET", "/images/mov-1?type=poster&w=120")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=86400");
    assert_eq!(&body[..8], b"\x89PNG\r\n\x1a\n");

    let (status, _, body) = send(
        &app,
        owner("POST", "/items/mov-1/play")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"client":"web","caps":{"video":["h264"],"audio":["aac"],"containers":["mp4"]},"start_s":90}"#,
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let play = json(&body);
    assert_eq!(play["mode"], "direct");
    assert_eq!(play["start_s"], 90);
    let url = play["url"].as_str().unwrap().to_string();
    assert!(url.starts_with("/api/media/stream/"));

    let (status, headers, body) =
        send(&app, Request::get(local(&url)).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    assert!(!body.is_empty());

    let (status, headers, body) = send(
        &app,
        Request::get(local(&url))
            .header("range", "bytes=10-19")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body.len(), 10);
    assert!(
        headers[header::CONTENT_RANGE]
            .to_str()
            .unwrap()
            .starts_with("bytes 10-19/")
    );

    let (status, _, _) = send(
        &app,
        owner("POST", "/sessions/ps-1/progress")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"position_s":95,"paused":false}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        h.jf.progress.lock().unwrap().last().copied(),
        Some((950_000_000, false))
    );

    let (status, _, _) = send(
        &app,
        owner("POST", "/items/mov-1/played")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"played":true}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn media_hls_rewrite_and_subtitles() {
    let h = harness().await;
    h.jf.direct.store(false, Ordering::SeqCst);
    let app = media_app(h.service());

    let (status, _, body) = send(
        &app,
        owner("POST", "/items/mov-1/play")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"client":"web","caps":{"video":["h264"],"audio":["aac"],"containers":["mp4"]}}"#,
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let play = json(&body);
    assert_eq!(play["mode"], "hls");
    let master_url = play["url"].as_str().unwrap().to_string();
    let subtitle_url = play["subtitles"][0]["url"].as_str().unwrap().to_string();

    let (status, _, body) = send(
        &app,
        Request::get(local(&master_url))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let master = String::from_utf8(body).unwrap();
    assert!(master.contains("#EXTM3U"));
    assert!(!master.contains("127.0.0.1"));
    assert!(!master.contains("api_key"));
    assert!(!master.contains("token=leak"));
    assert!(master.contains("/api/media/hls/"));

    let variant = master
        .lines()
        .find(|line| line.contains("/api/media/hls/"))
        .expect("variant line")
        .to_owned();
    let (status, _, body) = send(
        &app,
        Request::get(local(&variant)).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let variant = String::from_utf8(body).unwrap();
    assert!(!variant.contains("127.0.0.1"));
    let segment = variant
        .lines()
        .find(|line| line.contains("/api/media/hls/"))
        .expect("segment line")
        .to_owned();
    let (status, _, body) = send(
        &app,
        Request::get(local(&segment)).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"segment-bytes");

    let (status, headers, body) = send(
        &app,
        Request::get(local(&subtitle_url))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/vtt")
    );
    assert!(String::from_utf8(body).unwrap().contains("WEBVTT"));
}

#[tokio::test]
async fn media_search_add_guard_and_persistence() {
    let h = harness().await;
    let service = h.service();
    let app = media_app(service.clone());

    let (status, _, body) = send(
        &app,
        owner("GET", "/search?q=bunny&kind=movie")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let search = json(&body);
    assert_eq!(search["results"][0]["seeders"], 120);
    assert_eq!(search["results"][0]["id"], RESULT_ID);

    h.vpn.store(false, Ordering::SeqCst);
    let add = owner("POST", "/downloads")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"result_id":"{RESULT_ID}","kind":"movie"}}"#
        )))
        .unwrap();
    let (status, _, body) = send(&app, add).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(json(&body)["error"], "vpn_down");
    assert_eq!(h.qbt.add.load(Ordering::SeqCst), 0);

    h.vpn.store(true, Ordering::SeqCst);
    let add = owner("POST", "/downloads")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"result_id":"{RESULT_ID}","kind":"movie"}}"#
        )))
        .unwrap();
    let (status, _, body) = send(&app, add).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(h.qbt.add.load(Ordering::SeqCst), 1);
    let added = h.qbt.add_body.lock().unwrap().clone();
    assert!(added.contains("name=\"category\""));
    assert!(added.contains("movies"));
    assert!(added.contains("/downloads/movies"));

    let (status, _, body) = send(
        &app,
        owner("GET", "/downloads").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let downloads = json(&body);
    assert_eq!(downloads["guard"], "ok");
    assert_eq!(downloads["downloads"].as_array().unwrap().len(), 2);

    // VPN loss: the watchdog pauses active torrents and records only them.
    h.vpn.store(false, Ordering::SeqCst);
    service.guard_tick().await.unwrap();
    let stopped = h.qbt.stopped.lock().unwrap().clone();
    assert_eq!(stopped.len(), 1);
    assert!(stopped[0].contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    assert!(!stopped[0].contains("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"));

    // A restart reads the same state and still shows the guard pause.
    let restarted = media_app(h.service());
    let (_, _, body) = send(
        &restarted,
        owner("GET", "/downloads").body(Body::empty()).unwrap(),
    )
    .await;
    let downloads = json(&body);
    assert_eq!(downloads["guard"], "paused");
    let paused = downloads["downloads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|download| download["id"] == "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .unwrap();
    assert_eq!(paused["state"], "guard_paused");

    let (status, _, body) = send(
        &restarted,
        owner(
            "POST",
            "/downloads/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/resume",
        )
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json(&body)["error"], "vpn_down");

    // VPN returns: only SAIL's torrent resumes; the owner-paused one does not.
    h.vpn.store(true, Ordering::SeqCst);
    let restarted_service = h.service();
    restarted_service.guard_tick().await.unwrap();
    let started = h.qbt.started.lock().unwrap().clone();
    assert_eq!(started.len(), 1);
    assert!(started[0].contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    assert!(!started[0].contains("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"));
}

#[tokio::test]
async fn media_guard_keeps_its_set_when_resume_fails() {
    let h = harness().await;
    let service = h.service();

    h.vpn.store(false, Ordering::SeqCst);
    service.guard_tick().await.unwrap();
    assert_eq!(h.qbt.stopped.lock().unwrap().len(), 1);

    // The tunnel returns but qBittorrent refuses the start: the set must survive.
    h.vpn.store(true, Ordering::SeqCst);
    h.qbt.fail_start.store(true, Ordering::SeqCst);
    assert!(service.guard_tick().await.is_err());
    let state = sail_bridge::media::settings::load_state(&h.paths.state_file());
    assert!(
        state
            .guard_paused
            .contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );

    // The next tick succeeds and only then clears the set.
    h.qbt.fail_start.store(false, Ordering::SeqCst);
    service.guard_tick().await.unwrap();
    let started = h.qbt.started.lock().unwrap().clone();
    assert_eq!(started.len(), 1);
    assert!(started[0].contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    let state = sail_bridge::media::settings::load_state(&h.paths.state_file());
    assert!(state.guard_paused.is_empty());
}

#[tokio::test]
async fn media_guard_rebinds_a_reset_qbittorrent_to_the_tunnel() {
    let h = harness().await;
    let service = h.service();

    service.guard_tick().await.unwrap();
    assert_eq!(*h.qbt.interface.lock().unwrap(), "tun0");

    // A wiped qBittorrent config forgets the binding; the next green tick restores it.
    *h.qbt.interface.lock().unwrap() = String::new();
    service.guard_tick().await.unwrap();
    assert_eq!(*h.qbt.interface.lock().unwrap(), "tun0");
}

#[tokio::test]
async fn media_vpn_without_the_control_key_is_down() {
    let h = harness().await;
    let http = reqwest::Client::new();
    let keyless = GluetunClient::new(&h.gluetun, http.clone()).unwrap();
    assert_eq!(
        keyless.status().await.state,
        sail_bridge::media::VpnStatus::Down
    );
    let keyed = keyless.with_api_key(Some(VPN_KEY.into()));
    let state = keyed.status().await;
    assert_eq!(state.state, sail_bridge::media::VpnStatus::Connected);
    assert_eq!(state.port_forwarded, Some(51413));
}

#[tokio::test]
async fn media_tickets_are_bounded_and_unknown_tickets_are_refused() {
    let h = harness().await;
    let service = h.service();
    let app = media_app(service.clone());
    for _ in 0..260 {
        let (status, _, _) = send(
            &app,
            owner("POST", "/items/mov-1/play")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"client":"web","caps":{"video":["h264"],"audio":["aac"],"containers":["mp4"]}}"#,
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    assert!(service.tickets().len() <= 256);

    let (status, _, _) = send(
        &app,
        Request::get("/stream/not-a-ticket")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = send(
        &app,
        Request::get("/hls/not-a-ticket/master.m3u8")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn media_errors_never_leak_secrets_or_upstream_urls() {
    let h = harness().await;
    let app = media_app(h.service());

    let (status, _, body) = send(
        &app,
        owner("GET", "/items/bad").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains(JF_KEY), "{text}");
    assert!(!text.contains(&h.jellyfin), "{text}");
    assert_eq!(json(&body)["error"], "upstream");

    let (status, _, body) = send(
        &app,
        owner("GET", "/downloads").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains(QBT_PASS));
    assert!(!text.contains(&h.qbittorrent));
    assert!(!text.contains(JF_KEY));

    let (status, _, body) = send(
        &app,
        owner("POST", "/settings/jellyfin")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"url":"http://127.0.0.1:1","api_key":"wrong-key"}"#,
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains("wrong-key"), "{text}");
}

#[tokio::test]
async fn media_pasted_magnet_is_guarded_validated_and_added() {
    let h = harness().await;
    let app = media_app(h.service());
    let pasted = "magnet:?xt=urn:btih:AERUKZ4JVPG66AJDIVTYTK6N54ASGRLH&dn=Sintel+2010+1080p";
    let add = |body: String| {
        owner("POST", "/downloads")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    };

    // VPN down: refused before anything reaches qBittorrent.
    h.vpn.store(false, Ordering::SeqCst);
    let (status, _, body) = send(
        &app,
        add(json!({"magnet": pasted, "kind": "movie"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json(&body)["error"], "vpn_down");
    h.vpn.store(true, Ordering::SeqCst);

    // Not a magnet, or both sources at once: 400 with a plain detail.
    for bad in [
        json!({"magnet": "https://example.com/a.torrent", "kind": "movie"}),
        json!({"magnet": pasted, "result_id": RESULT_ID, "kind": "movie"}),
        json!({"kind": "movie"}),
    ] {
        let (status, _, body) = send(&app, add(bad.to_string())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(json(&body)["error"], "bad_request");
        assert!(!String::from_utf8_lossy(&body).contains("AERUKZ"));
    }
    assert_eq!(h.qbt.add.load(Ordering::SeqCst), 0);

    // A valid paste: added as-is under the movie category, id is the hex hash.
    let (status, _, body) = send(
        &app,
        add(json!({"magnet": pasted, "kind": "movie"}).to_string()),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let download = &json(&body)["download"];
    assert_eq!(download["id"], "0123456789abcdef0123456789abcdef01234567");
    assert_eq!(download["name"], "Sintel 2010 1080p");
    assert_eq!(h.qbt.add.load(Ordering::SeqCst), 1);
    let sent = h.qbt.add_body.lock().unwrap().clone();
    assert!(sent.contains(pasted));
    assert!(sent.contains("/downloads/movies"));

    // A show needs its name, exactly like a search result.
    let (status, _, _) = send(
        &app,
        add(json!({"magnet": pasted, "kind": "tv"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
