//! The §4 fixtures deserialize into the shared contract and keep the wire spelling.
use sail_bridge::media::*;

fn json(name: &str) -> &'static str {
    match name {
        "status_ok" => include_str!("../../../scripts/ui/fixtures/media/status_ok.json"),
        "status_first_run" => {
            include_str!("../../../scripts/ui/fixtures/media/status_first_run.json")
        }
        "status_vpn_down" => {
            include_str!("../../../scripts/ui/fixtures/media/status_vpn_down.json")
        }
        "library" => include_str!("../../../scripts/ui/fixtures/media/library.json"),
        "continue" => include_str!("../../../scripts/ui/fixtures/media/continue.json"),
        "recent" => include_str!("../../../scripts/ui/fixtures/media/recent.json"),
        "item_movie" => include_str!("../../../scripts/ui/fixtures/media/item_movie.json"),
        "item_series" => include_str!("../../../scripts/ui/fixtures/media/item_series.json"),
        "play_direct" => include_str!("../../../scripts/ui/fixtures/media/play_direct.json"),
        "play_hls" => include_str!("../../../scripts/ui/fixtures/media/play_hls.json"),
        "search" => include_str!("../../../scripts/ui/fixtures/media/search.json"),
        "downloads" => include_str!("../../../scripts/ui/fixtures/media/downloads.json"),
        "downloads_guard_paused" => {
            include_str!("../../../scripts/ui/fixtures/media/downloads_guard_paused.json")
        }
        "settings" => include_str!("../../../scripts/ui/fixtures/media/settings.json"),
        other => panic!("unknown fixture {other}"),
    }
}

#[test]
fn media_every_fixture_matches_the_contract() {
    let ok: StatusResponse = serde_json::from_str(json("status_ok")).unwrap();
    assert_eq!(ok.jellyfin.state, HealthState::Ok);
    assert_eq!(ok.vpn.state, VpnStatus::Connected);
    assert_eq!(ok.vpn.port_forwarded, Some(51413));

    let first: StatusResponse = serde_json::from_str(json("status_first_run")).unwrap();
    assert_eq!(first.jellyfin.state, HealthState::NotConfigured);
    assert_eq!(first.downloader.state, HealthState::NotConfigured);
    assert_eq!(first.indexer.state, HealthState::NotConfigured);
    assert_eq!(first.vpn.state, VpnStatus::NotConfigured);

    let down: StatusResponse = serde_json::from_str(json("status_vpn_down")).unwrap();
    assert_eq!(down.vpn.state, VpnStatus::Down);

    let library: LibraryResponse = serde_json::from_str(json("library")).unwrap();
    assert!(library.items.len() >= 12, "12+ titles");
    assert!(library.next.is_none());
    let series = library
        .items
        .iter()
        .find(|item| item.kind == ItemKind::Series)
        .expect("a series in the library");
    assert!(series.poster.is_some() && series.backdrop.is_some());

    let continue_items: ItemsResponse = serde_json::from_str(json("continue")).unwrap();
    assert!(
        continue_items
            .items
            .iter()
            .any(|item| item.progress.is_some())
    );
    let recent: ItemsResponse = serde_json::from_str(json("recent")).unwrap();
    assert!(recent.items.len() <= 20);

    let movie: ItemDetail = serde_json::from_str(json("item_movie")).unwrap();
    assert_eq!(movie.item.kind, ItemKind::Movie);
    assert_eq!(movie.audio.len(), 2);
    assert_eq!(movie.subtitles.len(), 2);
    assert!(movie.seasons.is_none());

    let series: ItemDetail = serde_json::from_str(json("item_series")).unwrap();
    assert_eq!(series.item.kind, ItemKind::Series);
    let seasons = series.seasons.expect("seasons");
    assert_eq!(seasons.len(), 2, "a series with two seasons");
    assert_eq!(seasons[0].episodes.len(), 3);
    assert_eq!(seasons[1].episodes.len(), 3);
    assert_eq!(seasons[0].episodes[0].kind, ItemKind::Episode);

    let direct: PlayResponse = serde_json::from_str(json("play_direct")).unwrap();
    assert_eq!(direct.mode, PlayMode::Direct);
    assert_eq!(direct.start_s, 2400);
    let hls: PlayResponse = serde_json::from_str(json("play_hls")).unwrap();
    assert_eq!(hls.mode, PlayMode::Hls);
    assert!(hls.url.contains("/api/media/hls/"));

    let search: SearchResponse = serde_json::from_str(json("search")).unwrap();
    assert_eq!(search.source, "1337x");
    assert!(!search.results.is_empty());
    assert!(search.results[0].seeders >= search.results[1].seeders);

    let downloads: DownloadsResponse = serde_json::from_str(json("downloads")).unwrap();
    assert_eq!(downloads.guard, GuardState::Ok);
    let states: Vec<DownloadState> = downloads.downloads.iter().map(|d| d.state).collect();
    for state in [
        DownloadState::Queued,
        DownloadState::Downloading,
        DownloadState::Stalled,
        DownloadState::Paused,
        DownloadState::GuardPaused,
        DownloadState::Seeding,
        DownloadState::Done,
        DownloadState::Error,
    ] {
        assert!(states.contains(&state), "every download state: {state:?}");
    }

    let paused: DownloadsResponse = serde_json::from_str(json("downloads_guard_paused")).unwrap();
    assert_eq!(paused.vpn.state, VpnStatus::Down);
    assert_eq!(paused.guard, GuardState::Paused);
    assert!(
        paused
            .downloads
            .iter()
            .all(|download| download.state == DownloadState::GuardPaused)
    );

    let settings: Settings = serde_json::from_str(json("settings")).unwrap();
    assert!(settings.jellyfin_key_set);
}

#[test]
fn media_enums_are_plain_lowercase_strings() {
    let download = Download {
        id: "h".into(),
        name: "A film".into(),
        kind: DownloadKind::Movie,
        state: DownloadState::GuardPaused,
        progress: 0.5,
        size_bytes: 1,
        down_bps: 0,
        up_bps: 0,
        eta_s: None,
        peers: 0,
        ratio: 0.0,
        added_at: now_rfc3339(),
        error: None,
        library_item_id: None,
    };
    let text = serde_json::to_string(&download).unwrap();
    assert!(text.contains(r#""state":"guard_paused""#), "{text}");
    assert!(text.contains(r#""kind":"movie""#), "{text}");

    let error = ApiError {
        error: ErrorCode::VpnDown,
        detail: Some("Downloads are paused.".into()),
    };
    assert_eq!(
        serde_json::to_string(&error).unwrap(),
        r#"{"error":"vpn_down","detail":"Downloads are paused."}"#
    );

    let track = Track {
        index: 3,
        label: "English".into(),
        lang: Some("eng".into()),
        is_default: true,
    };
    assert!(
        serde_json::to_string(&track)
            .unwrap()
            .contains(r#""default":true"#)
    );
}

#[test]
fn media_fixtures_and_images_hold_no_secrets() {
    for name in [
        "status_ok",
        "status_first_run",
        "status_vpn_down",
        "library",
        "continue",
        "recent",
        "item_movie",
        "item_series",
        "play_direct",
        "play_hls",
        "search",
        "downloads",
        "downloads_guard_paused",
        "settings",
    ] {
        let text = json(name);
        for needle in [
            "api_key",
            "apiKey",
            "password",
            "Authorization",
            "\"secret\"",
        ] {
            assert!(!text.contains(needle), "{name} contains {needle:?}");
        }
        assert!(
            !text.contains("127.0.0.1:18096/Items"),
            "{name} has an upstream URL"
        );
    }

    let poster = include_bytes!("../../../scripts/ui/fixtures/media/poster.png");
    let backdrop = include_bytes!("../../../scripts/ui/fixtures/media/backdrop.png");
    assert_eq!(&poster[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&backdrop[..8], b"\x89PNG\r\n\x1a\n");
}
