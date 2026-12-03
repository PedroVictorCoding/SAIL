# SAIL Media — Movies & TV

**Status:** Implemented in r30 (backend, web, Android); live bring-up pending the owner prerequisites below · **Parent:** [SAIL_ENTERTAINMENT.md](SAIL_ENTERTAINMENT.md) · **Stack:** [deploy/media/README.md](../deploy/media/README.md)

## 1. What it is

A home cinema inside SAIL Entertainment:

- **Library and player.** The owner's Jellyfin library, with posters, seasons, audio and subtitle tracks. It plays in the web page (direct file or HLS via the vendored `hls.js`) and in the Android app (Media3, with background audio). Resume position is stored in Jellyfin, so playback continues on any device, Jellyfin's own apps included.
- **Owner-directed downloads.** The owner searches a pinned 1337x indexer ([dhimanparas20/1337x-API](https://github.com/dhimanparas20/1337x-API)) from the **Get** view and presses **Download**, or pastes a magnet link they already have and presses **Add magnet**. qBittorrent fetches the file into the library and SAIL links it to the new Jellyfin item (**Watch now**).
- **VPN-only.** Downloads only ever leave the host through a ProtonVPN WireGuard tunnel (gluetun), enforced by three independent layers (§3).

## 2. Boundaries

- **Owner-directed only:** no RSS, auto-grab or self-downloading watchlists. A magnet is fetched only when the owner presses Download. The owner is responsible for what they download, and Get's empty state says so in one sentence.
- No DRM bypass, and no scraping of streaming services.
- Everything except SAIL itself listens on `127.0.0.1`. Browsers and the phone only ever talk to `/api/media`. The Jellyfin key, qBittorrent password, VPN key and control-server key never reach a client, a log, a fixture or an error message.

## 3. Kill switch (three layers)

| Layer | Mechanism | Where |
|---|---|---|
| L1 namespace | qBittorrent and the indexer run with `network_mode: service:gluetun`; gluetun's firewall drops anything outside the tunnel. | `deploy/media/compose.yml` |
| L2 interface | qBittorrent is bound to `tun0` (`VPN_INTERFACE=tun0` pinned in compose). On every green tick SAIL's guard reads qBittorrent's live interface preference and re-binds it if it has drifted. | `media/guard.rs`, `media/qbittorrent.rs` |
| L3 SAIL guard | Add and resume require gluetun to report `running` **and** a public IP (409 `vpn_down` otherwise). A 10 s watchdog stops active torrents on a red VPN and records only those, then resumes only those once the VPN is green and qBittorrent has accepted the start. The set is kept in `state.json`. | `media/guard.rs`, `media/vpn.rs` |

gluetun 3.41 makes every control-server route private. `scripts/media-stack.sh up` generates an API key and a role file that allows only the read routes SAIL needs. If the key is missing or wrong, the VPN reads as **down**, so the guard fails closed.

`scripts/media-stack.sh leak-test` proves L1 and L2 on the real host.

## 4. Flow

```
Browser /media  ─┐                        ┌──── gluetun network namespace ────────────┐
Android Media3  ─┼─▶ SAIL /api/media ─────┤ gluetun (ProtonVPN WG, firewall, NAT-PMP) │
                 │   owner token,         │   ├─ qBittorrent  127.0.0.1:18090         │
                 │   stream tickets,      │   └─ 1337x API    127.0.0.1:18091         │
                 │   HLS rewrite proxy    │ control server    127.0.0.1:18000 (key)   │
                 │        └─────────────▶ └───────────────────────────────────────────┘
                 │                        owner's Jellyfin (or bundled, 127.0.0.1:18096)
/srv/sail-data/media/{library/movies, library/tv, incomplete, config, secrets, state.json}
```

- Categories: `movies` → `library/movies/`, `tv` → `library/tv/<Show>/`; incomplete files in `incomplete/`.
- Completion: the guard refreshes Jellyfin, turns the release name into a title (`Big.Buck.Bunny.2008.1080p.BluRay` → `Big Buck Bunny`) and searches the library for it. It retries for about a minute and then links the download (`library_item_id`).
- Playback: SAIL sends the client's codec capabilities to Jellyfin's `PlaybackInfo` and returns a ticket URL: `direct` (Range stream) or `hls` (the playlist is rewritten so every URI goes through `/api/media/hls/:ticket/…`). Tickets are random, bound to one session, last 12 h, and at most 256 are live.
- Seeding defaults: stop at ratio 1.0 or after 24 h, whichever comes first (owner setting).

## 5. API

`/api/media` needs the owner token everywhere except `/stream`, `/hls` and `/subs`, which take a ticket. The full contract (shapes, routes, status codes) is in `crates/sail-bridge/src/media/mod.rs`, and fixtures for every response are in `scripts/ui/fixtures/media/`.

| Route | Purpose |
|---|---|
| `GET /status` | Jellyfin, downloader, indexer health and VPN state |
| `GET /library`, `/continue`, `/recent`, `/items/:id`, `/images/:id` | Browse the library |
| `POST /items/:id/play`, `/sessions/:s/progress`, `/sessions/:s/stop`, `/items/:id/played` | Play and report position |
| `GET /search`, `POST /downloads`, `GET /downloads`, pause / resume / delete | Owner-directed downloads. `POST /downloads` takes either `result_id` (a search result) or `magnet` (a pasted `magnet:?xt=urn:btih:` link, hex or base32); both go through the same VPN guard. |
| `GET/PUT /settings`, `POST /settings/jellyfin` | Seeding limits and the Jellyfin connection |

## 6. Owner setup

1. **Docker access.** Docker is Ubuntu's `docker.io` package, with its data root on the HDD. `main` must be in the `docker` group; reconnect the VS Code server afterwards. Strip the inherited ACL from the data root (see `deploy/media/README.md` → Docker on the host).
2. **Proton VPN** (a paid plan). Create a WireGuard config on a P2P server with NAT-PMP on, and save its private key to `/srv/sail-data/media/secrets/protonvpn.key` (0600).
3. Start the stack with `scripts/media-stack.sh up`. Set `SAIL_MEDIA_VPN_COUNTRY=<country>` to pin a server country.
4. **Jellyfin.** SAIL uses the owner's own Jellyfin: enter its URL and an API key in SAIL's Movies & TV setup card. The bundled one is opt-in (`SAIL_MEDIA_WITH_JELLYFIN=1`).
5. **qBittorrent.** Set a fixed WebUI password and save it to `secrets/qbittorrent.key`.
6. Run `scripts/media-stack.sh leak-test`. It must print `LEAK TEST PASSED` before the first real download.

## 7. Tests

- `cargo test -p sail-bridge media`: contract fixtures, HLS rewrite, release-title cleaning.
- `cargo test -p sail-dialogue --test media_http`: routes, auth, guard (failed resume keeps its set, re-binding after a reset, keyless control server reads as down), ticket bounds, secret leaks.
- `cargo test -p sail-dialogue --test media_e2e`: the owner journey from search through VPN-down 409, add, completion, link, `/recent`, play and progress to `/continue`.
- `scripts/ui/media_browser_test.py`: four viewport journeys over the fixtures.
- Android: `./gradlew :app:testDebugUnitTest`.
