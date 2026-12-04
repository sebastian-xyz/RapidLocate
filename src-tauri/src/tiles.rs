//! Map tiles through Rust: the webview never talks to a tile server itself.
//!
//! Follows the OpenStreetMap tile usage policy: an identifying User-Agent, no Referer, tiles
//! kept for at least seven days, only tiles the user actually looks at (no bulk download).
//! A tile that cannot be fetched is served from an older copy if there is one, so the map
//! keeps working offline for places seen before.

use std::path::{Path, PathBuf};
use std::time::Duration;

const OSM: &str = "https://tile.openstreetmap.org";
/// Keep tiles this long before asking the server again.
const FRESH_FOR: Duration = Duration::from_secs(7 * 24 * 3600);
/// Highest zoom the OSM tile servers offer.
const MAX_ZOOM: u8 = 19;
/// A tile larger than this is not a tile.
const MAX_TILE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

/// `/osm/<z>/<x>/<y>.png` with coordinates that exist at that zoom.
pub fn parse_tile_path(path: &str) -> Option<Tile> {
    let rest = path.strip_prefix("/osm/")?.strip_suffix(".png")?;
    let mut parts = rest.split('/');
    let z: u8 = parts.next()?.parse().ok()?;
    let x: u32 = parts.next()?.parse().ok()?;
    let y: u32 = parts.next()?.parse().ok()?;
    let side = 1u32 << z.min(MAX_ZOOM);
    (parts.next().is_none() && z <= MAX_ZOOM && x < side && y < side).then_some(Tile { z, x, y })
}

#[derive(Debug)]
pub struct TileProxy {
    client: reqwest::Client,
    upstream: String,
    cache_dir: PathBuf,
}

impl TileProxy {
    pub fn new(cache_dir: PathBuf) -> Result<Self, reqwest::Error> {
        let client = crate::http::client(Duration::from_secs(15))?;
        Ok(TileProxy {
            client,
            upstream: OSM.to_string(),
            cache_dir,
        })
    }

    #[cfg(test)]
    fn with_upstream(cache_dir: PathBuf, upstream: String) -> Result<Self, reqwest::Error> {
        let client = crate::http::test_client(Duration::from_secs(15))?;
        Ok(TileProxy {
            client,
            upstream,
            cache_dir,
        })
    }

    pub async fn get(&self, tile: Tile) -> Result<Vec<u8>, String> {
        let file = self.file_for(tile);
        let cached = read_cached(&file);
        if let Some((bytes, true)) = &cached {
            return Ok(bytes.clone());
        }
        match self.fetch(tile).await {
            Ok(bytes) => {
                store(&file, &bytes);
                Ok(bytes)
            }
            // Offline or server trouble: an old tile beats an empty map.
            Err(err) => cached.map(|(bytes, _)| bytes).ok_or(err),
        }
    }

    async fn fetch(&self, tile: Tile) -> Result<Vec<u8>, String> {
        let url = format!("{}/{}/{}/{}.png", self.upstream, tile.z, tile.x, tile.y);
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| crate::http::error_without_url(&e))?;
        if !response.status().is_success() {
            return Err(format!("server answered {}", response.status()));
        }
        let bytes = crate::http::read_limited(response, MAX_TILE_BYTES).await?;
        if !bytes.starts_with(b"\x89PNG") {
            return Err("not a PNG tile".into());
        }
        Ok(bytes)
    }

    fn file_for(&self, t: Tile) -> PathBuf {
        self.cache_dir
            .join("osm")
            .join(t.z.to_string())
            .join(t.x.to_string())
            .join(format!("{}.png", t.y))
    }
}

/// The cached tile and whether it is still fresh.
fn read_cached(file: &Path) -> Option<(Vec<u8>, bool)> {
    let meta = std::fs::metadata(file).ok()?;
    if meta.len() > MAX_TILE_BYTES as u64 {
        return None;
    }
    let age = meta.modified().ok()?.elapsed().unwrap_or_default();
    let bytes = std::fs::read(file).ok()?;
    if !bytes.starts_with(b"\x89PNG") {
        return None;
    }
    Some((bytes, age < FRESH_FOR))
}

fn store(file: &Path, bytes: &[u8]) {
    let written = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .map_err(|e| rapidlocate_core::CoreError::from_io(file, e))
        .and_then(|()| rapidlocate_core::write_private_file(file, bytes));
    if let Err(err) = written {
        log::warn!("tile cache: {:?}", err.code());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::SystemTime;

    #[test]
    fn accepts_only_existing_tiles() {
        assert_eq!(
            parse_tile_path("/osm/3/7/0.png"),
            Some(Tile { z: 3, x: 7, y: 0 })
        );
        assert_eq!(
            parse_tile_path("/osm/3/8/0.png"),
            None,
            "x beyond the zoom level"
        );
        assert_eq!(parse_tile_path("/osm/20/0/0.png"), None, "zoom beyond OSM");
        assert_eq!(parse_tile_path("/osm/1/0/0/1.png"), None);
        assert_eq!(parse_tile_path("/osm/../../etc/passwd.png"), None);
        assert_eq!(parse_tile_path("/other/1/0/0.png"), None);
    }

    /// A one-tile HTTP server that counts requests and checks the headers.
    fn tile_server() -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0u8; 2048];
                let n = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..n]).to_lowercase();
                assert!(request.contains("user-agent: rapidlocate/"));
                assert!(!request.contains("referer"));
                counter.fetch_add(1, Ordering::SeqCst);
                let body = b"\x89PNG\r\n\x1a\nfake";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(body).unwrap();
            }
        });
        (url, hits)
    }

    #[test]
    fn fetches_once_then_serves_from_cache() {
        let (url, hits) = tile_server();
        let dir = tempfile::tempdir().unwrap();
        let proxy = TileProxy::with_upstream(dir.path().to_path_buf(), url).unwrap();
        let tile = Tile { z: 2, x: 1, y: 3 };
        let first = tauri::async_runtime::block_on(proxy.get(tile)).unwrap();
        let second = tauri::async_runtime::block_on(proxy.get(tile)).unwrap();
        assert!(first.starts_with(b"\x89PNG"));
        assert_eq!(first, second);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(dir.path().join("osm/2/1/3.png").exists());
    }

    #[test]
    fn serves_a_stale_tile_when_offline() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("osm/2/1/3.png");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"\x89PNGold").unwrap();
        let old = SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(old)
            .unwrap();
        // Nothing listens on port 9 (discard) of localhost.
        let proxy = TileProxy::with_upstream(dir.path().to_path_buf(), "http://127.0.0.1:9".into())
            .unwrap();
        let tile = Tile { z: 2, x: 1, y: 3 };
        assert_eq!(
            tauri::async_runtime::block_on(proxy.get(tile)).unwrap(),
            b"\x89PNGold"
        );
        let missing = Tile { z: 2, x: 0, y: 0 };
        assert!(tauri::async_runtime::block_on(proxy.get(missing)).is_err());
    }
}
