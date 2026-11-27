//! Torrent search. The owner's indexer is the pinned 1337x-API container; the magnet
//! is used only when the owner presses Download, never by a watchlist or a timer.
use crate::media::{DownloadKind, Health, MediaError, SearchResult};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use url::Url;

const CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const CACHE_MAX: usize = 512;

/// A search backend.
#[async_trait]
pub trait Indexer: Send + Sync {
    async fn search(
        &self,
        query: &str,
        kind: Option<DownloadKind>,
    ) -> Result<Vec<SearchResult>, MediaError>;
    async fn magnet(&self, id: &str) -> Result<String, MediaError>;
    async fn health(&self) -> Health;
    /// The result cached by a prior search, for the add response.
    fn cached(&self, _id: &str) -> Option<SearchResult> {
        None
    }
}

struct Entry {
    result: SearchResult,
    magnet: String,
    at: Instant,
}

/// The self-hosted 1337x search API. Search results are cached by id for ten minutes
/// so `POST /downloads` can resolve the `result_id` without trusting the client with a
/// magnet.
pub struct X1337Indexer {
    base: Url,
    http: reqwest::Client,
    cache: Mutex<HashMap<String, Entry>>,
}

impl X1337Indexer {
    pub fn new(base: &str, http: reqwest::Client) -> Result<Self, MediaError> {
        let base = Url::parse(&format!("{}/", base.trim_end_matches('/')))
            .map_err(|_| MediaError::BadRequest("The indexer URL is not valid.".into()))?;
        Ok(Self {
            base,
            http,
            cache: Mutex::new(HashMap::new()),
        })
    }

    fn cache_result(&self, result: SearchResult, magnet: String) -> SearchResult {
        let mut cache = self.cache.lock().expect("indexer cache");
        cache.retain(|_, entry| entry.at.elapsed() < CACHE_TTL);
        if cache.len() >= CACHE_MAX
            && let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, entry)| entry.at)
                .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest);
        }
        cache.insert(
            result.id.clone(),
            Entry {
                result: result.clone(),
                magnet,
                at: Instant::now(),
            },
        );
        result
    }
}

#[async_trait]
impl Indexer for X1337Indexer {
    async fn search(
        &self,
        query: &str,
        kind: Option<DownloadKind>,
    ) -> Result<Vec<SearchResult>, MediaError> {
        let mut url = self.base.clone();
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|_| MediaError::Upstream("The indexer URL cannot take a path.".into()))?;
            segments.pop_if_empty();
            segments.push("1337x");
            segments.push(query);
        }
        if let Some(kind) = kind {
            url.query_pairs_mut().append_pair(
                "category",
                match kind {
                    DownloadKind::Movie => "Movies",
                    DownloadKind::Tv => "TV",
                },
            );
        }
        let response = self.http.get(url).send().await.map_err(|error| {
            if error.is_connect() || error.is_timeout() {
                MediaError::Unreachable("The indexer did not answer.".into())
            } else {
                MediaError::Upstream("The indexer request failed.".into())
            }
        })?;
        if !response.status().is_success() {
            return Err(MediaError::Upstream(format!(
                "The indexer answered {}.",
                response.status()
            )));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|_| MediaError::Upstream("The indexer returned unreadable JSON.".into()))?;
        let rows = body
            .get("results")
            .and_then(Value::as_array)
            .or_else(|| body.as_array())
            .ok_or_else(|| {
                MediaError::Upstream(
                    body.get("Message")
                        .and_then(Value::as_str)
                        .unwrap_or("The indexer returned no results list.")
                        .to_owned(),
                )
            })?;
        let mut results = Vec::new();
        for row in rows {
            let Some(name) = field(row, "name").and_then(Value::as_str) else {
                continue;
            };
            let magnet = field(row, "magnet")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if magnet.is_empty() {
                continue;
            }
            let id = torrent_id(&magnet, name);
            let result = SearchResult {
                id,
                title: name.to_owned(),
                size_bytes: field(row, "Size")
                    .and_then(|value| value.as_str())
                    .and_then(parse_size),
                seeders: number(field(row, "Seeders")),
                leechers: number(field(row, "Leechers")),
                uploaded: field(row, "Date")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                category: row
                    .get("otherDetails")
                    .and_then(|details| details.get("category"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            results.push(self.cache_result(result, magnet));
        }
        results.sort_by_key(|result| std::cmp::Reverse(result.seeders));
        Ok(results)
    }

    async fn magnet(&self, id: &str) -> Result<String, MediaError> {
        let cache = self.cache.lock().expect("indexer cache");
        cache
            .get(id)
            .filter(|entry| entry.at.elapsed() < CACHE_TTL)
            .map(|entry| entry.magnet.clone())
            .ok_or(MediaError::NotFound)
    }

    fn cached(&self, id: &str) -> Option<SearchResult> {
        let cache = self.cache.lock().ok()?;
        cache
            .get(id)
            .filter(|entry| entry.at.elapsed() < CACHE_TTL)
            .map(|entry| entry.result.clone())
    }

    async fn health(&self) -> Health {
        match self.http.get(self.base.clone()).send().await {
            Ok(_) => Health::ok(),
            Err(error) if error.is_connect() || error.is_timeout() => {
                Health::unreachable("The indexer did not answer; start the media stack.")
            }
            Err(_) => Health::error("The indexer is not reachable."),
        }
    }
}

fn field<'a>(row: &'a Value, name: &str) -> Option<&'a Value> {
    row.get(name).or_else(|| {
        row.as_object().and_then(|object| {
            object
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
        })
    })
}

fn number(value: Option<&Value>) -> i32 {
    value
        .and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
        })
        .unwrap_or(0)
        .clamp(0, i64::from(i32::MAX)) as i32
}

fn torrent_id(magnet: &str, name: &str) -> String {
    if let Some(hash) = magnet
        .split("btih:")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .filter(|hash| hash.len() >= 32)
    {
        return format!("1337x:{}", hash.to_ascii_lowercase());
    }
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    magnet.hash(&mut hasher);
    format!("1337x:{:016x}", hasher.finish())
}

/// Parse the indexer's human size ("1.4 GB", "700 MB", "1,024 MiB") into bytes.
pub fn parse_size(text: &str) -> Option<i64> {
    let text = text.trim().replace(',', "");
    let mut parts = text.split_whitespace();
    let number: f64 = parts.next()?.parse().ok()?;
    let unit = parts.next().unwrap_or("B").to_ascii_uppercase();
    let multiplier: f64 = match unit.as_str() {
        "B" => 1.0,
        "KB" | "KIB" => 1024.0,
        "MB" | "MIB" => 1024.0 * 1024.0,
        "GB" | "GIB" => 1024.0 * 1024.0 * 1024.0,
        "TB" | "TIB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let bytes = number * multiplier;
    (bytes.is_finite() && bytes >= 0.0 && bytes <= i64::MAX as f64).then_some(bytes.round() as i64)
}

#[cfg(test)]
mod tests {
    use super::parse_size;

    #[test]
    fn media_parses_human_sizes() {
        assert_eq!(parse_size("1.4 GB"), Some(1_503_238_554));
        assert_eq!(parse_size("700 MB"), Some(734_003_200));
        assert_eq!(parse_size("1,024 MiB"), Some(1_073_741_824));
        assert_eq!(parse_size("512 B"), Some(512));
        assert_eq!(parse_size("nonsense"), None);
        assert_eq!(parse_size("-1 GB"), None);
    }
}
