//! One owner journey through `/api/media` against a single stateful fake world:
//! search → add while the VPN is down (409) → VPN up → add → the torrent completes →
//! the guard refreshes Jellyfin and links it → it is in `/recent` → play ticket →
//! progress → `/continue` shows it.
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{Request, StatusCode, header},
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
    atomic::{AtomicBool, Ordering},
};
use tower::ServiceExt;

const TOKEN: &str = "media-e2e-owner-token-0123456789abcdef";
const JF_KEY: &str = "e2e-jf-key";
const QBT_PASS: &str = "e2e-qbt-pass";
const VPN_KEY: &str = "e2e-vpn-key";
const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
const RELEASE: &str = "Big.Buck.Bunny.2008.1080p.BluRay.x264";
const MAGNET: &str = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
const TICKS: i64 = 10_000_000;

/// Torrent progress and the Jellyfin library, shared by every fake.
#[derive(Default)]
struct World {
    vpn_up: AtomicBool,
    /// `None` until the owner adds the torrent; then (state, progress).
    torrent: Mutex<Option<(&'static str, f64)>>,
    /// Whether Jellyfin has scanned the finished file.
    in_library: AtomicBool,
    /// Last reported position, in ticks.
    position: Mutex<i64>,
}

fn movie(world: &World) -> Value {
    json!({
        "Id": "mov-bbb",
        "Name": "Big Buck Bunny",
        "Type": "Movie",
        "ProductionYear": 2008,
        "RunTimeTicks": 596 * TICKS,
        "ImageTags": {"Primary": "tag"},
        "DateCreated": "2026-12-03T12:00:00Z",
        "UserData": {"PlaybackPositionTicks": *world.position.lock().unwrap(), "Played": false},
        "MediaSources": [{
            "Id": "ms-bbb",
            "SupportsDirectPlay": true,
            "MediaStreams": [
                {"Type": "Audio", "Index": 1, "DisplayTitle": "English AAC", "Language": "eng", "IsDefault": true},
            ],
        }],
    })
}

fn page(items: Vec<Value>) -> Json<Value> {
    Json(json!({"TotalRecordCount": items.len(), "Items": items}))
}

// ------------------------------------------------------------------ Jellyfin

fn jellyfin(world: Arc<World>) -> Router {
    Router::new()
        .route(
            "/System/Info",
            get(|| async { Json(json!({"Version": "10.11.11"})) }),
        )
        .route("/Users", get(|| async { Json(json!([{"Id": "user-1"}])) }))
        .route("/Users/:uid/Items", get(jf_items))
        .route("/Users/:uid/Items/Resume", get(jf_resume))
        .route("/Users/:uid/NextUp", get(|| async { page(vec![]) }))
        .route("/Users/:uid/Items/:id", get(jf_item))
        .route("/Items/:id/PlaybackInfo", post(jf_playback))
        .route(
            "/Sessions/Playing",
            post(|| async { StatusCode::NO_CONTENT }),
        )
        .route("/Sessions/Playing/Progress", post(jf_progress))
        .route(
            "/Sessions/Playing/Stopped",
            post(|| async { StatusCode::NO_CONTENT }),
        )
        .route("/Library/Refresh", post(jf_refresh))
        .route(
            "/Videos/:id/stream",
            get(|| async { ([(header::CONTENT_TYPE, "video/mp4")], "video") }),
        )
        .layer(axum::middleware::from_fn(jf_auth))
        .with_state(world)
}

async fn jf_auth(request: Request<Body>, next: axum::middleware::Next) -> Response {
    let header_ok = request
        .headers()
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == format!("MediaBrowser Token=\"{JF_KEY}\""));
    let query_ok = request
        .uri()
        .query()
        .is_some_and(|query| query.contains(&format!("api_key={JF_KEY}")));
    if header_ok || query_ok {
        next.run(request).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

async fn jf_items(
    State(world): State<Arc<World>>,
    Path(_uid): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    if !world.in_library.load(Ordering::SeqCst) {
        return page(vec![]);
    }
    // Jellyfin's SearchTerm matches titles, not release names.
    if let Some(term) = query.get("SearchTerm")
        && !"big buck bunny".contains(&term.to_lowercase())
    {
        return page(vec![]);
    }
    page(vec![movie(&world)])
}

async fn jf_resume(State(world): State<Arc<World>>) -> Json<Value> {
    if world.in_library.load(Ordering::SeqCst) && *world.position.lock().unwrap() > 0 {
        page(vec![movie(&world)])
    } else {
        page(vec![])
    }
}

async fn jf_item(
    State(world): State<Arc<World>>,
    Path((_uid, id)): Path<(String, String)>,
) -> Response {
    if id == "mov-bbb" && world.in_library.load(Ordering::SeqCst) {
        Json(movie(&world)).into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn jf_playback(State(world): State<Arc<World>>) -> Json<Value> {
    let item = movie(&world);
    Json(json!({"PlaySessionId": "ps-bbb", "MediaSources": item["MediaSources"]}))
}

async fn jf_progress(State(world): State<Arc<World>>, Json(body): Json<Value>) -> StatusCode {
    if let Some(ticks) = body.get("PositionTicks").and_then(Value::as_i64) {
        *world.position.lock().unwrap() = ticks;
    }
    StatusCode::NO_CONTENT
}

async fn jf_refresh(State(world): State<Arc<World>>) -> StatusCode {
    if matches!(*world.torrent.lock().unwrap(), Some((_, progress)) if progress >= 1.0) {
        world.in_library.store(true, Ordering::SeqCst);
    }
    StatusCode::NO_CONTENT
}

// --------------------------------------------------------------- qBittorrent

fn qbittorrent(world: Arc<World>) -> Router {
    Router::new()
        .route(
            "/api/v2/auth/login",
            post(|| async {
                (
                    StatusCode::NO_CONTENT,
                    [(header::SET_COOKIE, "QBT_SID_18090=e2e; HttpOnly; path=/")],
                )
            }),
        )
        .route("/api/v2/app/version", get(|| async { "v5.3.1" }))
        .route(
            "/api/v2/app/preferences",
            get(|| async { Json(json!({"current_network_interface": "tun0"})) }),
        )
        .route("/api/v2/app/setPreferences", post(|| async { "Ok." }))
        .route("/api/v2/torrents/createCategory", post(|| async { "Ok." }))
        .route("/api/v2/torrents/add", post(qbt_add))
        .route("/api/v2/torrents/info", get(qbt_info))
        .route("/api/v2/torrents/stop", post(|| async { "Ok." }))
        .route("/api/v2/torrents/start", post(|| async { "Ok." }))
        .with_state(world)
}

async fn qbt_add(State(world): State<Arc<World>>, body: Bytes) -> Response {
    if !String::from_utf8_lossy(&body).contains(HASH) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    *world.torrent.lock().unwrap() = Some(("downloading", 0.0));
    "Ok.".into_response()
}

async fn qbt_info(State(world): State<Arc<World>>) -> Json<Value> {
    let Some((state, progress)) = *world.torrent.lock().unwrap() else {
        return Json(json!([]));
    };
    Json(json!([{
        "hash": HASH,
        "name": RELEASE,
        "category": "movies",
        "state": state,
        "progress": progress,
        "size": 1_400_000_000i64,
        "dlspeed": 0,
        "upspeed": 0,
        "eta": 8_640_000,
        "num_leechs": 0,
        "ratio": 0.0,
        "added_on": 1_764_000_000i64,
    }]))
}

// ------------------------------------------------------- gluetun and indexer

fn gluetun(world: Arc<World>) -> Router {
    Router::new()
        .route(
            "/v1/vpn/status",
            get(|State(world): State<Arc<World>>| async move {
                let up = world.vpn_up.load(Ordering::SeqCst);
                Json(json!({"status": if up { "running" } else { "stopped" }}))
            }),
        )
        .route(
            "/v1/publicip/ip",
            get(|| async { Json(json!({"public_ip": "203.0.113.9"})) }),
        )
        .route(
            "/v1/portforward",
            get(|| async { Json(json!({"port": 51413})) }),
        )
        .layer(axum::middleware::from_fn(gluetun_auth))
        .with_state(world)
}

async fn gluetun_auth(request: Request<Body>, next: axum::middleware::Next) -> Response {
    if request
        .headers()
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        == Some(VPN_KEY)
    {
        next.run(request).await
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

fn indexer() -> Router {
    Router::new().route("/", get(|| async { "ok" })).route(
        "/1337x/:query",
        get(|| async {
            Json(json!([{
                "name": RELEASE,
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

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://127.0.0.1:{}", address.port())
}

struct Cleanup(MediaPaths);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.root());
    }
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {TOKEN}"));
    let body = match body {
        Some(body) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

fn local(url: &str) -> &str {
    url.strip_prefix("/api/media").unwrap_or(url)
}

#[tokio::test]
async fn media_owner_journey_from_search_to_continue_watching() {
    let world = Arc::new(World::default());
    let http = reqwest::Client::new();
    let jf = serve(jellyfin(world.clone())).await;
    let qbt = serve(qbittorrent(world.clone())).await;
    let vpn = serve(gluetun(world.clone())).await;
    let idx = serve(indexer()).await;

    let root =
        std::env::temp_dir().join(format!("sail-media-e2e-{}", uuid::Uuid::new_v4().simple()));
    let paths = MediaPaths::new(&root);
    paths.ensure().unwrap();
    let _cleanup = Cleanup(paths.clone());

    let service = Arc::new(MediaService::with_parts(
        paths,
        Some(JellyfinClient::new(&jf, JF_KEY.into(), http.clone()).unwrap()),
        Some(QbittorrentClient::new(&qbt, "admin".into(), QBT_PASS.into(), http.clone()).unwrap()),
        Some(Arc::new(X1337Indexer::new(&idx, http.clone()).unwrap())),
        Some(
            GluetunClient::new(&vpn, http.clone())
                .unwrap()
                .with_api_key(Some(VPN_KEY.into())),
        ),
    ));
    let app = media_http::router(service.clone(), ApprovalAuthority::new(TOKEN).ok());

    // Search.
    let (status, search) = call(&app, "GET", "/search?q=big%20buck%20bunny&kind=movie", None).await;
    assert_eq!(status, StatusCode::OK, "{search}");
    let result_id = search["results"][0]["id"].as_str().unwrap().to_owned();
    let add = json!({"result_id": result_id, "kind": "movie"});

    // VPN down: refused, nothing reaches qBittorrent.
    let (status, body) = call(&app, "POST", "/downloads", Some(add.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "vpn_down");
    assert!(world.torrent.lock().unwrap().is_none());

    // VPN up: the add goes through.
    world.vpn_up.store(true, Ordering::SeqCst);
    let (status, body) = call(&app, "POST", "/downloads", Some(add)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, downloads) = call(&app, "GET", "/downloads", None).await;
    assert_eq!(downloads["downloads"][0]["state"], "downloading");
    assert_eq!(downloads["guard"], "ok");

    // Nothing in the library yet.
    let (_, recent) = call(&app, "GET", "/recent", None).await;
    assert_eq!(recent["items"].as_array().unwrap().len(), 0);

    // The torrent finishes; one guard tick refreshes Jellyfin and links the item.
    *world.torrent.lock().unwrap() = Some(("uploading", 1.0));
    service.guard_tick().await.unwrap();
    assert!(world.in_library.load(Ordering::SeqCst));
    let (_, downloads) = call(&app, "GET", "/downloads", None).await;
    assert_eq!(downloads["downloads"][0]["library_item_id"], "mov-bbb");

    let (_, recent) = call(&app, "GET", "/recent", None).await;
    assert_eq!(recent["items"][0]["id"], "mov-bbb");
    assert_eq!(recent["items"][0]["title"], "Big Buck Bunny");

    // Play: a ticket, a stream that answers, then progress.
    let (status, play) = call(
        &app,
        "POST",
        "/items/mov-bbb/play",
        Some(json!({"client": "web", "caps": {"video": ["h264"], "audio": ["aac"], "containers": ["mp4"]}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{play}");
    let stream = play["url"].as_str().unwrap();
    let response = app
        .clone()
        .oneshot(Request::get(local(stream)).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let session = play["session"].as_str().unwrap();
    let (status, body) = call(
        &app,
        "POST",
        &format!("/sessions/{session}/progress"),
        Some(json!({"position_s": 1200, "paused": false})),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");

    // Continue watching shows the movie at the reported position.
    let (_, continuing) = call(&app, "GET", "/continue", None).await;
    assert_eq!(continuing["items"][0]["id"], "mov-bbb");
    assert_eq!(continuing["items"][0]["progress"]["position_s"], 1200);
}
