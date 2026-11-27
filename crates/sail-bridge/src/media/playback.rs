//! Stream and HLS tickets. A ticket is random, bound to one session, expires after 12
//! hours and never contains an upstream URL. HLS playlists are rewritten so every URI
//! points back at `/api/media/hls/:ticket/…` and the upstream host never reaches a client.
use crate::media::PlayMode;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use url::Url;

pub const TICKET_TTL: Duration = Duration::from_secs(12 * 60 * 60);
pub const MAX_TICKETS: usize = 256;

/// One live stream or HLS session.
#[derive(Debug, Clone)]
pub struct Ticket {
    pub session: String,
    pub item_id: String,
    pub media_source_id: String,
    pub mode: PlayMode,
    /// The secret upstream URL (a file or the master playlist). Never serialized.
    pub upstream: Url,
    pub start_s: i64,
    created: Instant,
    routes: HashMap<String, Url>,
    by_url: HashMap<String, String>,
    subtitles: HashMap<i32, Url>,
    next_name: usize,
}

impl Ticket {
    pub fn subtitle_url(&self, index: i32) -> Option<Url> {
        self.subtitles.get(&index).cloned()
    }

    pub fn route(&self, name: &str) -> Option<Url> {
        self.routes.get(name).cloned()
    }
}

/// All live tickets; the HTTP layer owns one store per process.
#[derive(Debug)]
pub struct TicketStore {
    tickets: Mutex<HashMap<String, Ticket>>,
    max: usize,
    ttl: Duration,
}

impl Default for TicketStore {
    fn default() -> Self {
        Self::new()
    }
}

impl TicketStore {
    pub fn new() -> Self {
        Self::with_limits(MAX_TICKETS, TICKET_TTL)
    }

    pub fn with_limits(max: usize, ttl: Duration) -> Self {
        Self {
            tickets: Mutex::new(HashMap::new()),
            max: max.max(1),
            ttl,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &self,
        session: &str,
        item_id: &str,
        media_source_id: &str,
        mode: PlayMode,
        upstream: Url,
        start_s: i64,
        subtitles: Vec<(i32, Url)>,
    ) -> String {
        let id = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let mut tickets = self.tickets.lock().expect("ticket store");
        let now = Instant::now();
        tickets.retain(|_, ticket| now.duration_since(ticket.created) < self.ttl);
        if tickets.len() >= self.max
            && let Some(oldest) = tickets
                .iter()
                .min_by_key(|(_, ticket)| ticket.created)
                .map(|(key, _)| key.clone())
        {
            tickets.remove(&oldest);
        }
        tickets.insert(
            id.clone(),
            Ticket {
                session: session.to_owned(),
                item_id: item_id.to_owned(),
                media_source_id: media_source_id.to_owned(),
                mode,
                upstream,
                start_s,
                created: now,
                routes: HashMap::new(),
                by_url: HashMap::new(),
                subtitles: subtitles.into_iter().collect(),
                next_name: 0,
            },
        );
        id
    }

    pub fn get(&self, id: &str) -> Option<Ticket> {
        let tickets = self.tickets.lock().expect("ticket store");
        tickets
            .get(id)
            .filter(|ticket| ticket.created.elapsed() < self.ttl)
            .cloned()
    }

    /// Register an upstream URI for this ticket and return its local name.
    pub fn register(&self, id: &str, upstream: Url) -> Option<String> {
        let mut tickets = self.tickets.lock().expect("ticket store");
        let ticket = tickets.get_mut(id)?;
        if ticket.created.elapsed() >= self.ttl {
            tickets.remove(id);
            return None;
        }
        let key = upstream.as_str().to_owned();
        if let Some(name) = ticket.by_url.get(&key) {
            return Some(name.clone());
        }
        let extension = std::path::Path::new(upstream.path())
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| {
                !extension.is_empty()
                    && extension.len() <= 5
                    && extension.chars().all(|c| c.is_ascii_alphanumeric())
            })
            .map(|extension| format!(".{extension}"))
            .unwrap_or_default();
        let name = format!("part{}{extension}", ticket.next_name);
        ticket.next_name += 1;
        ticket.routes.insert(name.clone(), upstream);
        ticket.by_url.insert(key, name.clone());
        Some(name)
    }

    pub fn revoke_session(&self, session: &str) {
        let mut tickets = self.tickets.lock().expect("ticket store");
        tickets.retain(|_, ticket| ticket.session != session);
    }

    pub fn len(&self) -> usize {
        self.tickets
            .lock()
            .map(|tickets| tickets.len())
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The client-facing prefix for one ticket's rewritten HLS URIs.
pub fn hls_prefix(ticket: &str) -> String {
    format!("/api/media/hls/{ticket}/")
}

/// Rewrite a playlist: every relative or absolute URI goes through `register`, which
/// returns the local name. Unknown schemes are left alone; an HTTP URI that cannot be
/// registered is removed rather than leaked.
pub fn rewrite_hls(
    playlist: &str,
    base: &Url,
    prefix: &str,
    mut register: impl FnMut(Url) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(playlist.len() + 64);
    for line in playlist.lines() {
        if line.starts_with('#') {
            out.push_str(&rewrite_uri_attributes(line, base, prefix, &mut register));
        } else if line.trim().is_empty() {
            out.push_str(line);
        } else {
            match resolve(base, line.trim()) {
                Some(url) if matches!(url.scheme(), "http" | "https") => {
                    if let Some(name) = register(url) {
                        out.push_str(prefix);
                        out.push_str(&name);
                    }
                }
                Some(_) => out.push_str(line),
                None => out.push_str(line),
            }
        }
        out.push('\n');
    }
    out
}

fn resolve(base: &Url, uri: &str) -> Option<Url> {
    if let Ok(url) = Url::parse(uri) {
        return Some(url);
    }
    base.join(uri).ok()
}

fn rewrite_uri_attributes(
    line: &str,
    base: &Url,
    prefix: &str,
    register: &mut impl FnMut(Url) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find("URI=\"") {
        out.push_str(&rest[..start]);
        out.push_str("URI=\"");
        let after = &rest[start + 5..];
        let Some(end) = after.find('"') else {
            out.push_str(after);
            return out;
        };
        let uri = &after[..end];
        match resolve(base, uri) {
            Some(url) if matches!(url.scheme(), "http" | "https") => {
                if let Some(name) = register(url) {
                    out.push_str(prefix);
                    out.push_str(&name);
                }
            }
            _ => out.push_str(uri),
        }
        out.push('"');
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_variants_segments_and_keys_are_local() {
        let base =
            Url::parse("http://127.0.0.1:18096/videos/abc/master.m3u8?api_key=secret").unwrap();
        let playlist = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",URI=\"audio/main.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=800000,AUDIO=\"aac\"
v0/main.m3u8
#EXT-X-KEY:METHOD=AES-128,URI=\"https://upstream.example/key.bin?token=1\"
#EXTINF:6.0,
seg0.ts
";
        let mut names = 0;
        let rewritten = rewrite_hls(playlist, &base, "/api/media/hls/tkt/", |_url| {
            names += 1;
            Some(format!("part{names}.m3u8"))
        });
        assert!(!rewritten.contains("127.0.0.1"));
        assert!(!rewritten.contains("upstream.example"));
        assert!(!rewritten.contains("api_key"));
        assert!(rewritten.contains("URI=\"/api/media/hls/tkt/part1.m3u8\""));
        assert!(rewritten.contains("/api/media/hls/tkt/part2.m3u8"));
        assert!(rewritten.contains("URI=\"/api/media/hls/tkt/part3.m3u8\""));
        assert!(rewritten.contains("/api/media/hls/tkt/part4.m3u8"));
    }

    #[test]
    fn tickets_are_bounded_and_bound_to_one_session() {
        let store = TicketStore::with_limits(2, Duration::from_secs(60));
        let url = Url::parse("http://127.0.0.1/file.mp4").unwrap();
        let a = store.create("s1", "i1", "m1", PlayMode::Direct, url.clone(), 0, vec![]);
        let b = store.create("s2", "i2", "m2", PlayMode::Direct, url, 0, vec![]);
        let c = store.create(
            "s3",
            "i3",
            "m3",
            PlayMode::Direct,
            Url::parse("http://127.0.0.1/x").unwrap(),
            0,
            vec![],
        );
        assert_eq!(store.len(), 2);
        assert!(store.get(&a).is_none(), "the oldest ticket is evicted");
        assert!(store.get(&b).is_some() && store.get(&c).is_some());
        store.revoke_session("s2");
        assert!(store.get(&b).is_none());
        assert!(store.get(&c).is_some());
    }
}
