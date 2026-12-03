"""Exercise the shipped Movies & TV page against the media contract fixtures.

Run with the project's Playwright/PyAV Python environment. During parallel
development use --fixtures to point at the backend worktree's K0 directory.
"""
import argparse
import io
import json
import mimetypes
from pathlib import Path
from urllib.parse import parse_qs, urlparse

import av
from playwright.sync_api import expect, sync_playwright

ROOT = Path(__file__).resolve().parents[2]
WEB = ROOT / "crates/sail-dialogue/web"
SIZES = [(1440, 900), (768, 1024), (390, 844), (360, 800)]


def clip(container):
    output = io.BytesIO()
    with av.open(output, "w", format=container) as movie:
        video = movie.add_stream("libx264", rate=12)
        video.width = 256
        video.height = 144
        video.pix_fmt = "yuv420p"
        for i in range(96):
            frame = av.VideoFrame(256, 144, "yuv420p")
            for plane, value in zip(frame.planes, (32 + i, 140, 110)):
                plane.update(bytes([value]) * plane.buffer_size)
            for packet in video.encode(frame):
                movie.mux(packet)
        for packet in video.encode():
            movie.mux(packet)
    return output.getvalue()


class Backend:
    def __init__(self, directory):
        self.directory = directory
        self.data = {p.stem: json.loads(p.read_text()) for p in directory.glob("*.json")}
        self.status = "status_ok"
        self.downloads_broken = False
        self.mode = "direct"
        self.calls = []
        self.mp4 = clip("mp4")
        self.ts = clip("mpegts")

    def serve(self, route):
        req = route.request
        url = urlparse(req.url)
        path = url.path
        query = parse_qs(url.query)
        if path == "/api/guardian/token":
            return route.fulfill(json={"token": "fixture-owner"})
        if path.startswith("/api/media/"):
            path = path.removeprefix("/api/media")
            if path.startswith("/stream/"):
                start, end = 0, len(self.mp4) - 1
                headers = {"Accept-Ranges": "bytes"}
                if header := req.headers.get("range"):
                    a, b = header.removeprefix("bytes=").split("-")
                    start, end = int(a), int(b) if b else end
                    headers["Content-Range"] = f"bytes {start}-{end}/{len(self.mp4)}"
                return route.fulfill(status=206 if "Content-Range" in headers else 200, headers=headers,
                                     content_type="video/mp4", body=self.mp4[start:end + 1])
            if path.endswith(".m3u8"):
                return route.fulfill(content_type="application/vnd.apple.mpegurl", body=(
                    "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:8\n"
                    "#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:8,\nclip.ts\n#EXT-X-ENDLIST\n"))
            if path.endswith(".ts"):
                return route.fulfill(body=self.ts, content_type="video/mp2t")
            if path.endswith(".vtt"):
                return route.fulfill(body="WEBVTT\n\n00:00.000 --> 00:07.000\nSAIL cinema\n", content_type="text/vtt")
            assert req.headers.get("authorization") == "Bearer fixture-owner", path
            self.calls.append((req.method, path, req.post_data_json if req.post_data else None))
            name = path.strip("/")
            if name.startswith("images/"):
                asset = "backdrop.png" if query.get("type") == ["backdrop"] else "poster.png"
                return route.fulfill(path=self.directory / asset, content_type="image/png")
            if name == "status":
                name = self.status
            if name == "downloads" and req.method == "GET" and self.downloads_broken:
                return route.fulfill(status=502, json={"error": "upstream", "detail": "qBittorrent is unavailable."})
            if name == "downloads" and req.method == "GET" and self.status != "status_ok":
                name = "downloads_guard_paused"
            if name.startswith("items/") and name.endswith("/play"):
                # The generated clip is eight seconds long.
                data = dict(self.data["play_" + self.mode], start_s=min(2, req.post_data_json["start_s"]), duration_s=8)
                return route.fulfill(json=data)
            if req.method != "GET":
                return route.fulfill(status=201, json={}) if name == "downloads" else route.fulfill(status=204)
            if name.startswith("items/"):
                name = "item_series" if name.endswith("ser-1") else "item_movie"
            if name == "library":
                items = [i for i in self.data[name]["items"] if i["kind"] == query["kind"][0]]
                return route.fulfill(json={"items": items, "next": None})
            return route.fulfill(json=self.data[name])
        aliases = {"/media": "media.html", "/vendor/paper-shaders.js": "vendor/paper-shaders/paper-shaders.js",
                   "/vendor/liquidglass.js": "vendor/liquidglass/liquidglass.js"}
        file = WEB / aliases.get(path, path.lstrip("/"))
        if file.is_file():
            return route.fulfill(path=file, content_type=mimetypes.guess_type(file)[0] or "application/octet-stream")
        return route.fulfill(status=404)


def exercise(page, backend, shots, width, height):
    def snap(name):
        assert page.evaluate("document.documentElement.scrollWidth <= window.innerWidth"), name
        page.screenshot(path=shots / f"{name}-{width}x{height}.png", animations="disabled")

    page.route("**/*", backend.serve)
    page.goto("http://sail.test/media#home")
    expect(page.get_by_text("Protected · Netherlands")).to_be_visible()
    expect(page.get_by_role("heading", name="Continue watching")).to_be_visible()
    snap("home")
    # A broken downloader must not read as a VPN outage: polls keep failing, badge holds.
    backend.downloads_broken = True
    polls = sum(1 for _, p, _ in backend.calls if p == "/downloads")
    page.wait_for_timeout(4500)
    assert sum(1 for _, p, _ in backend.calls if p == "/downloads") > polls
    expect(page.locator("#vpn")).to_have_text("Protected · Netherlands")
    backend.downloads_broken = False
    for tab in ("Movies", "Shows"):
        page.get_by_role("link", name=tab, exact=True).click()
        page.reload()
        expect(page.locator(".poster").first).to_be_visible()
        snap(tab.lower())
    page.locator(".poster").first.click()
    expect(page.get_by_role("tablist", name="Season")).to_be_visible()
    page.get_by_role("tab", name="Season 2").click()
    snap("series")
    page.goto("http://sail.test/media#item/mov-1")
    resume = page.get_by_role("button", name="Resume from 40:00")
    expect(resume).to_be_visible()
    snap("detail")
    for mode in ("direct", "hls"):
        backend.mode = mode
        if mode == "hls":
            page.evaluate("""() => {
                const supported = HTMLMediaElement.prototype.canPlayType;
                HTMLMediaElement.prototype.canPlayType = function(type) {
                    return type.includes('mpegurl') ? '' : supported.call(this, type);
                };
            }""")
        resume.click()
        page.wait_for_function("document.querySelector('video')?.currentTime > 2.1")
        if mode == "hls":
            assert page.evaluate("typeof window.Hls === 'function'")
        page.get_by_role("dialog").get_by_label("Subtitle track").select_option(index=1)
        page.wait_for_function("document.querySelector('video').textTracks[0].mode === 'showing'")
        if mode == "direct":
            page.get_by_role("button", name="Fullscreen").click()
            page.wait_for_function("!!document.fullscreenElement")
            page.get_by_role("button", name="Fullscreen").click()
            page.wait_for_function("!document.fullscreenElement")
        snap("player-" + mode)
        page.get_by_role("button", name="Close player").click()
        page.wait_for_function("!document.querySelector('video')")
        assert any(p.endswith("/progress") for _, p, _ in backend.calls)
        assert any(p.endswith("/stop") for _, p, _ in backend.calls)
    page.get_by_role("link", name="Get", exact=True).click()
    page.get_by_role("searchbox").fill("Big Buck Bunny")
    page.get_by_role("button", name="Search", exact=True).click()
    add = page.get_by_role("button", name="Download", exact=True).first
    expect(add).to_be_enabled()
    page.get_by_label("Download category").select_option("tv")
    expect(page.get_by_label("Show name")).to_have_value("Big Buck Bunny")
    page.get_by_role("button", name="Search", exact=True).click()
    snap("get")
    add.click()
    expect(page.get_by_text("Watch now").first).to_be_visible()
    assert any(data.get("show") == "Big Buck Bunny" and data["kind"] == "tv"
               for verb, path, data in backend.calls if verb == "POST" and path == "/downloads")
    snap("downloads")
    # A pasted magnet: the page refuses a non-magnet, then sends a real one as-is.
    magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Sintel"
    page.get_by_role("link", name="Get", exact=True).click()
    page.get_by_label("Paste a magnet link").fill("https://example.com/a.torrent")
    page.get_by_role("button", name="Add magnet").click()
    assert not any(data and "magnet" in data for verb, path, data in backend.calls if path == "/downloads")
    page.get_by_label("Paste a magnet link").fill(magnet)
    snap("get-magnet")
    page.get_by_role("button", name="Add magnet").click()
    expect(page.get_by_text("Watch now").first).to_be_visible()
    assert any(data.get("magnet") == magnet and data["kind"] == "movie" and "result_id" not in data
               for verb, path, data in backend.calls if verb == "POST" and path == "/downloads")
    page.get_by_role("button", name="Remove").first.click()
    expect(page.get_by_role("button", name="Keep files")).to_be_visible()
    page.get_by_role("button", name="Close", exact=True).click()
    backend.status = "status_vpn_down"
    expect(page.locator("#vpn")).to_have_text("VPN down — downloads paused")
    snap("guard-paused")
    page.get_by_role("link", name="Get", exact=True).click()
    page.get_by_role("searchbox").fill("Big Buck Bunny")
    page.get_by_role("button", name="Search", exact=True).click()
    expect(page.locator("[data-guarded]").first).to_be_disabled()
    expect(page.get_by_role("button", name="Add magnet")).to_be_disabled()
    page.get_by_role("button", name="Settings").click()
    expect(page.get_by_label("Maximum active downloads")).to_be_visible()
    snap("settings")
    page.get_by_label("Maximum active downloads").fill("2")
    page.get_by_role("button", name="Save", exact=True).click()
    expect(page.get_by_role("dialog")).to_have_count(0)
    assert any(data["max_active"] == 2 for verb, path, data in backend.calls if verb == "PUT" and path == "/settings")
    backend.status = "status_first_run"
    page.goto("http://sail.test/media#home")
    expect(page.get_by_role("heading", name="Connect Jellyfin")).to_be_visible()
    expect(page.get_by_role("heading", name="Set up Proton VPN")).to_be_visible()
    snap("first-run")
    page.get_by_role("button", name="Connect Jellyfin").click()
    page.get_by_label("Jellyfin API key").fill("fixture-key")
    page.get_by_role("button", name="Connect", exact=True).click()
    expect(page.get_by_role("dialog")).to_have_count(0)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--fixtures", type=Path, default=ROOT / "scripts/ui/fixtures/media")
    parser.add_argument("--shots", type=Path, default=Path("/tmp/r30-media-screenshots"))
    args = parser.parse_args()
    args.shots.mkdir(parents=True, exist_ok=True)
    backend = Backend(args.fixtures)
    with sync_playwright() as pw:
        browser = pw.chromium.launch(args=["--disable-dev-shm-usage"])
        for width, height in SIZES:
            backend.status = "status_ok"
            backend.calls.clear()
            page = browser.new_page(viewport={"width": width, "height": height})
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            exercise(page, backend, args.shots, width, height)
            assert not errors, errors
            page.close()
            print(f"PASS {width}×{height}", flush=True)
        browser.close()


if __name__ == "__main__":
    main()
