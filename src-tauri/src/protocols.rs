//! Custom URL schemes the webview loads images from. The webview itself has no network or
//! file access (CSP); these handlers decide what it may see.
//!
//! - `preview://localhost/<encoded path>?size=256` – a photo preview, only inside folders the
//!   user opened (`AppState::is_allowed`).
//! - `tiles://localhost/osm/<z>/<x>/<y>.png` – an OpenStreetMap tile through [`crate::tiles`].
//! - `immich://localhost/<asset id>?size=256` – a preview of a photo opened from Immich.
//!
//! On Windows and Android the same URLs read `http://preview.localhost/…`.

use std::path::PathBuf;

use percent_encoding::percent_decode_str;
use rapidlocate_core::CoreError;
use rapidlocate_core::preview::PreviewCache;
use tauri::http::{Request, Response, StatusCode, header};
use tauri::{AppHandle, Manager, Runtime};

use crate::state::AppState;
use crate::tiles::TileProxy;

pub const PREVIEW: &str = "preview";
pub const TILES: &str = "tiles";
/// Previews of photos opened from Immich ([`crate::library::preview`]).
pub const IMMICH: &str = "immich";

pub fn preview<R: Runtime>(app: &AppHandle<R>, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let Some((path, size)) = parse_preview(request.uri().path(), request.uri().query()) else {
        return status(StatusCode::BAD_REQUEST);
    };
    if !app.state::<AppState>().is_allowed(&path) {
        log::warn!("preview refused outside the opened folders");
        return status(StatusCode::FORBIDDEN);
    }
    match app.state::<PreviewCache>().get(&path, size) {
        Ok(Some(jpeg)) => image(jpeg, "image/jpeg"),
        Ok(None) | Err(CoreError::FileNotFound { .. }) => status(StatusCode::NOT_FOUND),
        Err(CoreError::InvalidInput { .. } | CoreError::UnsupportedFormat { .. }) => {
            status(StatusCode::BAD_REQUEST)
        }
        Err(err) => {
            log::warn!("preview failed: {:?}", err.code());
            status(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

pub async fn tile(proxy: &TileProxy, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let Some(tile) = crate::tiles::parse_tile_path(request.uri().path()) else {
        return status(StatusCode::BAD_REQUEST);
    };
    match proxy.get(tile).await {
        Ok(png) => image(png, "image/png"),
        Err(err) => {
            log::debug!("tile unavailable: {err}");
            status(StatusCode::BAD_GATEWAY)
        }
    }
}

/// `/<percent-encoded absolute path>` and `size=<n>`.
fn parse_preview(path: &str, query: Option<&str>) -> Option<(PathBuf, u32)> {
    let encoded = path.strip_prefix('/')?;
    let decoded = percent_decode_str(encoded).decode_utf8().ok()?;
    let file = PathBuf::from(decoded.as_ref());
    if !file.is_absolute() {
        return None;
    }
    let size = query?
        .split('&')
        .find_map(|pair| pair.strip_prefix("size="))?
        .parse()
        .ok()?;
    Some((file, size))
}

fn image(body: Vec<u8>, content_type: &str) -> Response<Vec<u8>> {
    Response::builder()
        .header(header::CONTENT_TYPE, content_type)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "private, max-age=86400")
        // MapLibre loads tiles and pin images with fetch() from the app origin.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(body)
        .unwrap_or_else(|_| status(StatusCode::INTERNAL_SERVER_ERROR))
}

fn status(code: StatusCode) -> Response<Vec<u8>> {
    let mut response = Response::new(Vec::new());
    *response.status_mut() = code;
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_preview_urls_as_the_frontend_builds_them() {
        // convertFileSrc encodes the whole path with encodeURIComponent.
        let (path, size) = parse_preview(
            "/%2Fphotos%2FLisboa%202026%2FDSCF0001.RAF",
            Some("size=256"),
        )
        .unwrap();
        assert_eq!(path, PathBuf::from("/photos/Lisboa 2026/DSCF0001.RAF"));
        assert_eq!(size, 256);
        assert!(parse_preview("/relative.jpg", Some("size=256")).is_none());
        assert!(parse_preview("/%2Fa.jpg", None).is_none());
        assert!(parse_preview("/%2Fa.jpg", Some("size=big")).is_none());
    }
}
