# SAIL Media stack

Jellyfin, qBittorrent and the 1337x indexer for Movies & TV. qBittorrent and the
indexer live inside gluetun's network namespace and have no route without the
ProtonVPN tunnel. SAIL is the only client: browsers and the phone call
`/api/media`, never these services.

## Layout

```
/srv/sail-data/media/
├── library/movies/     finished movies (Jellyfin library)
├── library/tv/         finished shows, one folder per show
├── incomplete/         qBittorrent incomplete downloads
├── config/             jellyfin, qbittorrent, jellyfin-cache
├── secrets/            root-only credentials (0600 files, 0700 dir)
└── state.json          guard and settings state (SAIL writes it)
```

Everything is on the HDD. Nothing is stored on the root SSD.

## Ports (loopback only)

| Service | Host | Inside |
|---|---|---|
| gluetun control | `127.0.0.1:18000` | `18000` |
| qBittorrent WebUI | `127.0.0.1:18090` | `18090` |
| 1337x indexer | `127.0.0.1:18091` | `8000` |
| Jellyfin | `127.0.0.1:18096` | `8096` |

## Secrets (before the first `up`)

Create the directory and files once, then keep them out of the repo:

```sh
install -d -m 0700 /srv/sail-data/media/secrets
install -m 0600 /dev/null /srv/sail-data/media/secrets/protonvpn.key
install -m 0600 /dev/null /srv/sail-data/media/secrets/gluetun.env
install -m 0600 /dev/null /srv/sail-data/media/secrets/jellyfin.key
install -m 0600 /dev/null /srv/sail-data/media/secrets/qbittorrent.key
```

- `protonvpn.key` — the WireGuard private key from a ProtonVPN **P2P** config
  with NAT-PMP (port forwarding) enabled. SAIL uses its presence for first-run
  detection; it is never sent to a client.
- `gluetun.env` — the same key in the form gluetun reads:

  ```sh
  printf 'WIREGUARD_PRIVATE_KEY=%s\nSERVER_COUNTRIES=Netherlands\n' \
    "$(tr -d '\n' < /srv/sail-data/media/secrets/protonvpn.key)" \
    > /srv/sail-data/media/secrets/gluetun.env
  chmod 600 /srv/sail-data/media/secrets/gluetun.env
  ```

  Choose the country that owns the P2P/port-forwarding server you created.
- `jellyfin.key` — Dashboard → API Keys → New, after the Jellyfin wizard.
- `qbittorrent.key` — the qBittorrent WebUI password. The first start prints a
  temporary password in the container log; open the WebUI, set a fixed
  password and save it here (0600). The username is `admin`.
  qBittorrent 5 renamed the API's pause/resume to stop/start; SAIL tries the
  pinned v5 names and falls back to the v4 ones.

## Commands

```sh
scripts/media-stack.sh up        # start gluetun first, then rejoin dependants
scripts/media-stack.sh status    # containers, control server, stale-namespace check
scripts/media-stack.sh down      # stop and remove the stack
scripts/media-stack.sh vpn-down  # stop gluetun only
scripts/media-stack.sh vpn-up    # start gluetun and recreate dependants
scripts/media-stack.sh leak-test # prove L1 + L2
```

`up` and `vpn-up` recreate qBittorrent and the indexer because a restarted
gluetun brings a new namespace. `status` warns when the dependants predate the
current gluetun.

## First run

1. `scripts/media-stack.sh up` (Docker must be usable by the owner; see the
   round's prerequisite about the docker group).
2. Finish Jellyfin's wizard once at `http://127.0.0.1:18096`: create the admin
   user and add two libraries, `/media/movies` (Movies) and `/media/tv`
   (Shows).
3. Add the Jellyfin API key to SAIL's Movies & TV setup card (or save it to
   `secrets/jellyfin.key`).
4. Open qBittorrent at `http://127.0.0.1:18090`, set the fixed password and
   save it to `secrets/qbittorrent.key`. Do not change the WebUI port.
5. In SAIL's Downloads settings, set the seeding limits (default: ratio 1.0 or
   24 h, whichever comes first).

## Leak test

`leak-test` checks both required layers:

- **L2** — `config/qbittorrent/qBittorrent/qBittorrent.conf` must bind
  `Session\Interface` and `Session\InterfaceName` to `tun0`.
- **L1** — with the tunnel up, a request from inside the qBittorrent container
  must return a public IP different from the host's; with gluetun stopped, the
  same request must fail.

It prints PASS/FAIL and exits non-zero on a leak. It cannot run before the
owner can use the Docker socket.

## Data and categories

SAIL creates two qBittorrent categories, `movies` and `tv`, and passes an
explicit save path on every add: `movies` → `/downloads/movies`, `tv` →
`/downloads/tv/<Show>`. Incomplete files stay in `/downloads/incomplete`.
When a torrent reaches 100 %, SAIL refreshes Jellyfin and links the new item;
the UI then offers **Watch now**.
