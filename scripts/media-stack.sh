#!/usr/bin/env bash
# SAIL Media stack control. See deploy/media/README.md.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
COMPOSE_FILE="$HERE/../deploy/media/compose.yml"
MEDIA_DIR="${SAIL_MEDIA_DIR:-/srv/sail-data/media}"
COMPOSE=(docker compose -f "$COMPOSE_FILE")

usage() {
    cat <<'EOF'
usage: scripts/media-stack.sh <command>

  up        start gluetun, wait for its control server, recreate dependants
  down      stop and remove the stack
  status    containers, VPN control state and stale-namespace warning
  vpn-down  stop gluetun only (dependants keep running without a tunnel)
  vpn-up    start gluetun and recreate the dependants in its new namespace
  leak-test prove L2 interface binding and L1 network isolation
EOF
}

require_docker() {
    if ! command -v docker >/dev/null 2>&1 || ! docker info >/dev/null 2>&1; then
        echo "Docker is not accessible to $(id -un)." >&2
        echo "Ask the owner to add this user to the docker group, then log in again." >&2
        exit 2
    fi
}

wait_for_control() {
    local tries="${1:-30}"
    local i
    for ((i = 1; i <= tries; i++)); do
        if curl -fsS --max-time 1 "http://127.0.0.1:18000/v1/vpn/status" >/dev/null 2>&1; then
            return 0
        fi
        sleep 1
    done
    echo "gluetun's control server did not answer within ${tries}s." >&2
    return 1
}

recreate_dependants() {
    # A restarted gluetun has a new network namespace; qBittorrent and the
    # indexer must be recreated to join it.
    "${COMPOSE[@]}" up -d --no-deps --force-recreate qbittorrent indexer
}

start_jellyfin() {
    "${COMPOSE[@]}" up -d --no-deps jellyfin
}

up() {
    "${COMPOSE[@]}" up -d --no-deps gluetun
    wait_for_control
    recreate_dependants
    start_jellyfin
    "${COMPOSE[@]}" ps
}

vpn_down() {
    "${COMPOSE[@]}" stop gluetun
    echo "gluetun stopped; downloads are paused by SAIL's guard."
}

vpn_up() {
    "${COMPOSE[@]}" start gluetun
    wait_for_control
    recreate_dependants
    echo "gluetun is back; qBittorrent and the indexer rejoined its namespace."
}

status() {
    "${COMPOSE[@]}" ps
    echo
    if curl -fsS --max-time 2 "http://127.0.0.1:18000/v1/vpn/status" 2>/dev/null; then
        echo
    else
        echo "VPN control server: unreachable"
    fi
    if curl -fsS --max-time 2 "http://127.0.0.1:18000/v1/publicip/ip" 2>/dev/null; then
        echo
    else
        echo "Public IP: unavailable (VPN down or not configured)"
    fi

    local glue qbt
    glue="$(docker inspect -f '{{.State.StartedAt}}' sail-media-gluetun 2>/dev/null || true)"
    qbt="$(docker inspect -f '{{.State.StartedAt}}' sail-media-qbittorrent 2>/dev/null || true)"
    if [[ -n "$glue" && -n "$qbt" && "$glue" > "$qbt" ]]; then
        echo
        echo "WARNING: gluetun restarted after qBittorrent; they are on different" >&2
        echo "namespaces. Run '$0 up' so the dependants rejoin the tunnel." >&2
    fi
}

leak_test() {
    local config="$MEDIA_DIR/config/qbittorrent/qBittorrent/qBittorrent.conf"
    local failed=0

    echo "== L2: qBittorrent binds tun0"
    if [[ -r "$config" ]] && grep -Eq '^Session\\(Interface|InterfaceName)=tun0$' "$config"; then
        echo "PASS L2 interface binding"
    else
        echo "FAIL L2: $config does not bind Session\\Interface and Session\\InterfaceName to tun0" >&2
        failed=1
    fi

    echo "== L1: traffic cannot leave without the tunnel"
    if ! "${COMPOSE[@]}" ps --status running --services | grep -qx qbittorrent; then
        echo "FAIL L1: qBittorrent is not running; run '$0 up' first." >&2
        return 1
    fi

    local host_ip container_ip
    host_ip="$(curl -fsS --max-time 10 https://api.ipify.org 2>/dev/null || true)"

    # Make sure the tunnel is up for the first half of the check.
    "${COMPOSE[@]}" start gluetun >/dev/null 2>&1 || true
    if ! wait_for_control 30; then
        echo "FAIL L1: gluetun control server did not come back." >&2
        return 1
    fi

    container_ip="$(docker exec sail-media-qbittorrent curl -fsS --max-time 10 https://api.ipify.org 2>/dev/null || true)"
    if [[ -z "$container_ip" ]]; then
        echo "FAIL L1: a request from the qBittorrent container failed while the VPN was up." >&2
        failed=1
    elif [[ -n "$host_ip" && "$container_ip" == "$host_ip" ]]; then
        echo "FAIL L1: qBittorrent egress equals the host public IP ($container_ip)." >&2
        failed=1
    else
        echo "PASS L1 tunnel egress: ${container_ip:-unknown} (host ${host_ip:-unknown})"
    fi

    echo "== L1: stop gluetun; qBittorrent must lose egress"
    "${COMPOSE[@]}" stop gluetun >/dev/null
    sleep 2
    if docker exec sail-media-qbittorrent sh -c 'curl -fsS --max-time 10 https://api.ipify.org' >/dev/null 2>&1; then
        echo "FAIL L1: qBittorrent still reached the internet with gluetun stopped." >&2
        failed=1
    else
        echo "PASS L1 leak blocked while the VPN is down"
    fi

    echo "== restoring the stack"
    "${COMPOSE[@]}" start gluetun >/dev/null
    if wait_for_control 30; then
        recreate_dependants >/dev/null
    else
        echo "WARNING: gluetun did not return; run '$0 vpn-up' when it does." >&2
        failed=1
    fi

    if [[ "$failed" -ne 0 ]]; then
        echo "LEAK TEST FAILED" >&2
        return 1
    fi
    echo "LEAK TEST PASSED"
}

case "${1:-}" in
    up) require_docker; up ;;
    down) require_docker; "${COMPOSE[@]}" down ;;
    status) require_docker; status ;;
    vpn-down) require_docker; vpn_down ;;
    vpn-up) require_docker; vpn_up ;;
    leak-test) require_docker; leak_test ;;
    -h | --help | "") usage ;;
    *) usage >&2; exit 2 ;;
esac
