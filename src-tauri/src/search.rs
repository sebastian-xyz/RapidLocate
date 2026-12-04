//! Place search through OpenStreetMap's Nominatim, made by Rust so that the webview stays
//! offline. Follows the Nominatim usage policy: only when the user submits a query (no
//! search-as-you-type), at most one request per second, identifying User-Agent, results
//! kept for repeated queries. The search field tells the user that the query leaves the
//! computer; coordinates are recognised locally and never sent.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rapidlocate_core::places::{self, PlaceHit};
use rapidlocate_core::{CoreError, ErrorPayload};
use tauri::State;

const NOMINATIM: &str = "https://nominatim.openstreetmap.org/search";
const SERVICE: &str = "OpenStreetMap Nominatim";
/// The usage policy allows one request per second.
const MIN_INTERVAL: Duration = Duration::from_secs(1);
/// Remembered queries; the cache is simply emptied when full.
const CACHE_ENTRIES: usize = 64;

#[derive(Debug)]
pub struct PlaceSearch {
    client: reqwest::Client,
    endpoint: String,
    /// When the next request may go out.
    next_slot: Mutex<Instant>,
    cache: Mutex<HashMap<(String, String), Vec<PlaceHit>>>,
}

impl PlaceSearch {
    pub fn new() -> Result<Self, reqwest::Error> {
        Ok(PlaceSearch {
            client: crate::http::client(Duration::from_secs(10))?,
            endpoint: NOMINATIM.to_string(),
            next_slot: Mutex::new(Instant::now()),
            cache: Mutex::new(HashMap::new()),
        })
    }

    #[cfg(test)]
    fn with_endpoint(endpoint: String) -> Result<Self, reqwest::Error> {
        Ok(PlaceSearch {
            client: crate::http::test_client(Duration::from_secs(10))?,
            endpoint,
            next_slot: Mutex::new(Instant::now()),
            cache: Mutex::new(HashMap::new()),
        })
    }

    pub async fn search(&self, query: &str, language: &str) -> Result<Vec<PlaceHit>, CoreError> {
        let query = places::check_query(query)?;
        let language = if is_language_tag(language) {
            language
        } else {
            "en"
        };
        let key = (query.to_lowercase(), language.to_string());
        if let Some(hits) = lock(&self.cache).get(&key) {
            return Ok(hits.clone());
        }
        self.wait_for_slot().await;
        let hits = self.fetch(query, language).await.map_err(|detail| {
            log::warn!("place search failed: {detail}");
            CoreError::ServiceUnavailable {
                service: SERVICE,
                detail,
            }
        })?;
        let mut cache = lock(&self.cache);
        if cache.len() >= CACHE_ENTRIES {
            cache.clear();
        }
        cache.insert(key, hits.clone());
        Ok(hits)
    }

    /// Reserves the next free one-second slot and waits for it; queries in quick succession
    /// line up instead of hammering the server.
    async fn wait_for_slot(&self) {
        let wait = {
            let mut next = lock(&self.next_slot);
            let now = Instant::now();
            let slot = (*next).max(now);
            *next = slot + MIN_INTERVAL;
            slot - now
        };
        if !wait.is_zero() {
            let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(wait)).await;
        }
    }

    async fn fetch(&self, query: &str, language: &str) -> Result<Vec<PlaceHit>, String> {
        let url = reqwest::Url::parse_with_params(
            &self.endpoint,
            places::nominatim_params(query, language),
        )
        .map_err(|_| "invalid search URL".to_string())?;
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| crate::http::error_without_url(&e))?;
        if !response.status().is_success() {
            return Err(format!("server answered {}", response.status()));
        }
        let bytes = crate::http::read_limited(response, places::MAX_RESPONSE_BYTES).await?;
        places::parse_nominatim(&bytes)
    }
}

/// Looks up places by name or address. Only call on an explicit search by the user.
#[tauri::command]
pub async fn search_places(
    search: State<'_, PlaceSearch>,
    query: String,
    language: String,
) -> Result<Vec<PlaceHit>, ErrorPayload> {
    Ok(search.search(&query, &language).await?)
}

/// "de", "en-GB": what Nominatim's accept-language takes; anything else is not passed on.
fn is_language_tag(tag: &str) -> bool {
    (2..=12).contains(&tag.len()) && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Answers every request with one place and records the request lines.
    fn server() -> (String, Arc<Mutex<Vec<String>>>, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/search", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let hits = Arc::new(AtomicUsize::new(0));
        let (log, count) = (seen.clone(), hits.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0u8; 4096];
                let n = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..n]).to_string();
                assert!(request.to_lowercase().contains("user-agent: rapidlocate/"));
                assert!(!request.to_lowercase().contains("referer"));
                log.lock()
                    .unwrap()
                    .push(request.lines().next().unwrap().to_string());
                count.fetch_add(1, Ordering::SeqCst);
                let body = r#"[{"lat":"38.7077","lon":"-9.1366","name":"Lisboa","display_name":"Lisboa, Portugal"}]"#;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(body.as_bytes()).unwrap();
            }
        });
        (url, seen, hits)
    }

    #[test]
    fn searches_once_per_query_and_spaces_requests() {
        let (url, seen, hits) = server();
        let search = PlaceSearch::with_endpoint(url).unwrap();
        let start = Instant::now();
        let first = tauri::async_runtime::block_on(search.search("Lisboa", "de")).unwrap();
        assert_eq!(first[0].name, "Lisboa");
        tauri::async_runtime::block_on(search.search(" lisboa ", "de")).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1, "same query from the cache");

        tauri::async_runtime::block_on(search.search("Porto & Gaia", "xx; drop")).unwrap();
        assert!(start.elapsed() >= MIN_INTERVAL, "the second request waited");
        let requests = seen.lock().unwrap();
        assert!(requests[0].contains("q=Lisboa") && requests[0].contains("accept-language=de"));
        assert!(requests[1].contains("q=Porto+%26+Gaia"), "{}", requests[1]);
        assert!(
            requests[1].contains("accept-language=en"),
            "odd language tags are not sent"
        );
    }

    #[test]
    fn reports_an_unreachable_service() {
        // Nothing listens on this port.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/search", listener.local_addr().unwrap());
        drop(listener);
        let search = PlaceSearch::with_endpoint(url).unwrap();
        let err = tauri::async_runtime::block_on(search.search("Lisboa", "en")).unwrap_err();
        assert_eq!(err.code(), rapidlocate_core::ErrorCode::ServiceUnavailable);
    }
}
