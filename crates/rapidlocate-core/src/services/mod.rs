//! Online services as track sources: Dawarich (location history) and Immich (phone photos).
//!
//! The one HTTP setup for all of them:
//! - HTTPS for public servers; plain HTTP is allowed on localhost and private/local networks.
//! - Same-host redirects without HTTPS-to-HTTP downgrade are followed (up to 5 hops); cross-host
//!   redirects are blocked so API keys never leak.
//! - Certificates are checked against the system's trust store. A server the system does not
//!   trust (a home server with its own certificate) is refused with its SHA-256 fingerprint;
//!   once the user confirms that fingerprint, exactly that certificate is accepted.
//!   Verification is never switched off.
//! - API keys go in headers, never in URLs (which end up in logs), and never in the log.
//! - Timeouts on connecting and on every request; answers are size-limited.

pub mod dawarich;
pub mod immich;
mod tls;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::civil::DateTime;
use jiff::{SignedDuration, Timestamp};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use tls::Fingerprint;

use crate::error::CoreError;

/// How the app connects to one service; the API key lives in the system keychain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ServiceConfig {
    /// Stable id, also the keychain entry's name.
    pub id: String,
    pub kind: ServiceKind,
    /// Base URL as entered, e.g. `https://dawarich.example.org`.
    pub url: String,
    /// A certificate the user confirmed although the system does not trust it.
    pub pinned_certificate: Option<String>,
    /// Immich: the devices (camera make and model) whose photos count as track points; empty
    /// for all with a position.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
}

pub use crate::model::ServiceKind;

/// A checked service address and an HTTP client for it.
#[derive(Debug)]
pub struct Connection {
    pub kind: ServiceKind,
    pub base: Url,
    client: reqwest::Client,
    /// The certificate the server last presented, and whether the system rejected it.
    seen: Arc<Mutex<tls::Seen>>,
}

impl Connection {
    /// Checks the URL and prepares a client; nothing is sent yet.
    pub fn new(config: &ServiceConfig) -> Result<Self, CoreError> {
        let base = check_url(&config.url)?;
        let pinned = match &config.pinned_certificate {
            Some(text) => {
                Some(
                    text.parse::<Fingerprint>()
                        .map_err(|_| CoreError::InvalidInput {
                            field: "certificate",
                            reason: "not a SHA-256 fingerprint".into(),
                        })?,
                )
            }
            None => None,
        };
        let seen = Arc::new(Mutex::new(tls::Seen::default()));
        let tls = tls::client_config(pinned, seen.clone()).map_err(|e| CoreError::Internal {
            detail: format!("TLS setup: {e}"),
        })?;
        // Follow same-host redirects without HTTPS downgrade (e.g. reverse-proxy normalisation),
        // while blocking cross-host redirects so API keys can never leak to another host.
        const MAX_REDIRECTS: usize = 5;
        let allowed_host = base.host_str().unwrap_or_default().to_ascii_lowercase();
        let allowed_port = base.port_or_known_default();
        let base_is_https = base.scheme() == "https";
        let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                return attempt.error("too many redirects");
            }
            let target = attempt.url();
            let valid_scheme = matches!(target.scheme(), "http" | "https");
            let no_credentials = target.username().is_empty() && target.password().is_none();
            let same_host = target
                .host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case(&allowed_host));
            let ever_https =
                base_is_https || attempt.previous().iter().any(|u| u.scheme() == "https");
            let downgrade = ever_https && target.scheme() != "https";
            let same_port_or_https_upgrade = target.port_or_known_default() == allowed_port
                || (!ever_https
                    && target.scheme() == "https"
                    && target.port_or_known_default() == Some(443));
            if !valid_scheme
                || !no_credentials
                || !same_host
                || downgrade
                || !same_port_or_https_upgrade
            {
                return attempt.error("redirect to another host or insecure protocol blocked");
            }
            attempt.follow()
        });
        let client = reqwest::Client::builder()
            .user_agent(format!(
                "RapidLocate/{} (+https://github.com/sebastian-xyz/RapidLocate)",
                crate::VERSION
            ))
            .referer(false)
            .redirect(redirect_policy)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .tls_backend_preconfigured(tls)
            .build()
            .map_err(|e| CoreError::Internal {
                detail: e.to_string(),
            })?;
        Ok(Connection {
            kind: config.kind,
            base,
            client,
            seen,
        })
    }

    /// `base` + `path` (e.g. `api/v1/points`), keeping a path the base may have.
    fn url(&self, path: &str) -> Result<Url, CoreError> {
        self.base.join(path).map_err(|e| CoreError::InvalidInput {
            field: "url",
            reason: e.to_string(),
        })
    }

    /// GET with the key in the service's header; the body, at most `limit` bytes.
    async fn get(
        &self,
        url: Url,
        key: Option<&str>,
        limit: usize,
    ) -> Result<(reqwest::header::HeaderMap, Vec<u8>), CoreError> {
        self.send(self.client.get(url), key, limit).await
    }

    /// POST of a JSON body, otherwise as [`Self::get`].
    async fn post_json(
        &self,
        url: Url,
        key: Option<&str>,
        body: &serde_json::Value,
        limit: usize,
    ) -> Result<(reqwest::header::HeaderMap, Vec<u8>), CoreError> {
        self.send_json(reqwest::Method::POST, url, key, body, limit)
            .await
    }

    /// PUT of a JSON body, otherwise as [`Self::get`].
    async fn put_json(
        &self,
        url: Url,
        key: Option<&str>,
        body: &serde_json::Value,
        limit: usize,
    ) -> Result<(reqwest::header::HeaderMap, Vec<u8>), CoreError> {
        self.send_json(reqwest::Method::PUT, url, key, body, limit)
            .await
    }

    async fn send_json(
        &self,
        method: reqwest::Method,
        url: Url,
        key: Option<&str>,
        body: &serde_json::Value,
        limit: usize,
    ) -> Result<(reqwest::header::HeaderMap, Vec<u8>), CoreError> {
        let request = self
            .client
            .request(method, url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string());
        self.send(request, key, limit).await
    }

    async fn send(
        &self,
        mut request: reqwest::RequestBuilder,
        key: Option<&str>,
        limit: usize,
    ) -> Result<(reqwest::header::HeaderMap, Vec<u8>), CoreError> {
        if let Some(key) = key {
            request = match self.kind {
                ServiceKind::Dawarich => request.bearer_auth(key),
                ServiceKind::Immich => {
                    let mut val = reqwest::header::HeaderValue::from_str(key).map_err(|_| {
                        CoreError::InvalidInput {
                            field: "key",
                            reason: "contains invalid characters".into(),
                        }
                    })?;
                    val.set_sensitive(true);
                    request.header("x-api-key", val)
                }
            };
        }
        if let Ok(mut seen) = self.seen.lock() {
            *seen = tls::Seen::default();
        }
        let mut response = request
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::ACCEPT_ENCODING, "gzip")
            .send()
            .await
            .map_err(|e| self.failure(&e))?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(CoreError::ServiceRejected {
                service: self.kind.name(),
            });
        }
        if !status.is_success() {
            return Err(self.unavailable(format!("server answered {status}")));
        }
        let declared = response.content_length();
        if declared.is_some_and(|n| n > limit as u64) {
            return Err(self.unavailable("answer too large".into()));
        }
        let headers = response.headers().clone();
        let initial = declared
            .and_then(|n| usize::try_from(n).ok())
            .map_or(0, |n| n.min(limit).min(64 * 1024));
        let mut body = Vec::with_capacity(initial);
        while let Some(chunk) = response.chunk().await.map_err(|e| self.failure(&e))? {
            if body.len().saturating_add(chunk.len()) > limit {
                return Err(self.unavailable("answer too large".into()));
            }
            body.extend_from_slice(&chunk);
        }
        let is_gzip = !body.is_empty()
            && headers
                .get(reqwest::header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.split(',').any(|p| p.trim().eq_ignore_ascii_case("gzip")));
        let body = if is_gzip {
            use std::io::Read as _;
            let mut decoder =
                flate2::read::GzDecoder::new(body.as_slice()).take((limit + 1) as u64);
            let mut decoded = Vec::new();
            decoder
                .read_to_end(&mut decoded)
                .map_err(|_| self.unavailable("corrupt gzip response".into()))?;
            if decoded.len() > limit {
                return Err(self.unavailable("answer too large".into()));
            }
            decoded
        } else {
            body
        };
        Ok((headers, body))
    }

    /// Turns a transport error into what the user can act on: a certificate to confirm, or
    /// a service that cannot be reached. The error text never contains the key or request URL.
    fn failure(&self, error: &reqwest::Error) -> CoreError {
        let seen = self.seen.lock().map(|s| s.clone()).unwrap_or_default();
        if let (true, Some(fingerprint)) = (seen.rejected, seen.fingerprint) {
            return CoreError::UntrustedCertificate {
                service: self.kind.name(),
                fingerprint: fingerprint.to_string(),
            };
        }
        let detail = if error.is_timeout() {
            "no answer in time".to_string()
        } else {
            error_detail(error)
        };
        self.unavailable(detail)
    }

    fn unavailable(&self, detail: String) -> CoreError {
        CoreError::ServiceUnavailable {
            service: self.kind.name(),
            detail,
        }
    }
}

/// Reaches the service and checks the key, without loading anything.
pub async fn check(connection: &Connection, key: &str) -> Result<(), CoreError> {
    match connection.kind {
        ServiceKind::Dawarich => dawarich::check(connection, key).await,
        ServiceKind::Immich => immich::check(connection, key).await,
    }
}

/// The track points a service has between `start` and `end`.
pub async fn fetch_points(
    connection: &Connection,
    config: &ServiceConfig,
    key: &str,
    (start, end): (Timestamp, Timestamp),
    source: crate::model::SourceId,
) -> Result<Vec<crate::model::TrackPoint>, CoreError> {
    match connection.kind {
        ServiceKind::Dawarich => dawarich::fetch_points(connection, key, start, end, source).await,
        ServiceKind::Immich => {
            let photos = immich::fetch_photos(connection, key, start, end).await?;
            Ok(immich::track_points(&photos, &config.devices, source))
        }
    }
}

/// The time range to load from a service for `photos`: their capture times, widened by 14 h
/// on both sides. That covers every time zone (the camera's is often unknown) and the clock
/// errors the shift suggestion looks for. `None` without a single capture time.
pub fn photo_time_range(photos: &[crate::model::Photo]) -> Option<(Timestamp, Timestamp)> {
    let times = photos.iter().filter_map(|p| p.metadata.captured_local);
    let (min, max) = times.fold(None, |range: Option<(DateTime, DateTime)>, t| {
        Some(range.map_or((t, t), |(a, b)| (a.min(t), b.max(t))))
    })?;
    let margin = SignedDuration::from_hours(14);
    Some((
        crate::time::shifted(crate::time::as_utc(min)?, -margin)?,
        crate::time::shifted(crate::time::as_utc(max)?, margin)?,
    ))
}

/// Clustered time windows for `photos`: each photo is widened by ±14 h, and overlapping or
/// nearby windows (within 6 h) are merged so folders spanning multiple trips or containing a
/// date outlier do not fetch months of empty history in between.
pub fn photo_time_ranges(photos: &[crate::model::Photo]) -> Vec<(Timestamp, Timestamp)> {
    let margin = SignedDuration::from_hours(14);
    let merge_gap = SignedDuration::from_hours(6);
    let mut windows: Vec<(Timestamp, Timestamp)> = photos
        .iter()
        .filter_map(|p| {
            let utc = crate::time::as_utc(p.metadata.captured_local?)?;
            Some((
                crate::time::shifted(utc, -margin)?,
                crate::time::shifted(utc, margin)?,
            ))
        })
        .collect();
    windows.sort_by_key(|(start, _)| *start);
    let mut merged: Vec<(Timestamp, Timestamp)> = Vec::new();
    for (start, end) in windows {
        if let Some((_, prev_end)) = merged.last_mut()
            && crate::time::shifted(*prev_end, merge_gap).is_some_and(|limit| start <= limit)
        {
            if end > *prev_end {
                *prev_end = end;
            }
        } else {
            merged.push((start, end));
        }
    }
    merged
}

/// Collects the error chain without URLs so hostnames, asset IDs or query parameters never reach
/// logs or the UI.
fn error_detail(error: &reqwest::Error) -> String {
    let mut parts = Vec::new();
    let mut current: Option<&dyn std::error::Error> = Some(error);
    while let Some(err) = current {
        let text = err.to_string();
        let clean = text
            .split(" for url (")
            .next()
            .unwrap_or(&text)
            .trim()
            .to_string();
        if !clean.is_empty() && parts.last() != Some(&clean) {
            parts.push(clean);
        }
        current = err.source();
    }
    if parts.is_empty() {
        "request failed".to_string()
    } else {
        parts.join(": ")
    }
}

/// True for localhost, RFC 1918 / ULA / link-local / CGNAT (Tailscale) IPs, and local-network
/// hostnames where self-hosted servers often run without TLS.
fn is_local_or_private_host(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
            }
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
            }
        };
    }
    let lower = bare.trim_end_matches('.').to_ascii_lowercase();
    !lower.is_empty()
        && (lower == "localhost"
            || !lower.contains('.')
            || [
                ".localhost",
                ".local",
                ".lan",
                ".home",
                ".home.arpa",
                ".internal",
                ".localdomain",
                ".ts.net",
            ]
            .iter()
            .any(|suffix| lower.ends_with(suffix)))
}

/// A service base URL: HTTPS, or plain HTTP on localhost / private local networks.
/// No credentials, query or fragment; accidental trailing `/api` or `/api/v1` is stripped.
pub fn check_url(text: &str) -> Result<Url, CoreError> {
    let invalid = |reason: &str| CoreError::InvalidInput {
        field: "url",
        reason: reason.into(),
    };
    let mut url = Url::parse(text.trim()).map_err(|_| invalid("not a URL"))?;
    // Check credentials, query and fragment before scheme so they can never leak into
    // `CoreError::InsecureUrl`.
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("must not contain a user name or password"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("must not contain ? or #"));
    }
    let host = url.host_str().ok_or_else(|| invalid("missing host"))?;
    let local_or_private = is_local_or_private_host(host);
    match url.scheme() {
        "https" => {}
        "http" if local_or_private => {}
        "http" => {
            return Err(CoreError::InsecureUrl {
                url: url.to_string(),
            });
        }
        _ => return Err(invalid("must start with https://")),
    }
    // Strip accidental `/api` or `/api/v1` suffix and keep a trailing slash so `Url::join`
    // never drops the last path segment.
    let trimmed = url.path().trim_end_matches('/');
    let stripped = trimmed
        .strip_suffix("/api/v1")
        .or_else(|| trimmed.strip_suffix("/api"))
        .unwrap_or(trimmed);
    let normalized = format!("{stripped}/");
    url.set_path(&normalized);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;

    #[test]
    fn accepts_https_and_local_http_only() {
        assert_eq!(
            check_url("https://dawarich.example.org").unwrap().as_str(),
            "https://dawarich.example.org/"
        );
        assert_eq!(
            check_url(" https://home.lan:8443/dawarich ")
                .unwrap()
                .as_str(),
            "https://home.lan:8443/dawarich/"
        );
        assert_eq!(
            check_url("https://photos.example.org/api/")
                .unwrap()
                .as_str(),
            "https://photos.example.org/"
        );
        assert_eq!(
            check_url("http://192.168.1.10:2283/immich/api")
                .unwrap()
                .as_str(),
            "http://192.168.1.10:2283/immich/"
        );
        assert_eq!(
            check_url("http://192.168.1.10:3000/api/v1/")
                .unwrap()
                .as_str(),
            "http://192.168.1.10:3000/"
        );
        for ok in [
            "http://localhost:3000",
            "http://127.0.0.1:3000",
            "http://[::1]:2283",
            "http://192.168.1.10:3000",
            "http://10.0.0.5:2283",
            "http://172.16.0.4:2283",
            "http://100.64.1.2:2283",
            "http://nas.local:2283",
            "http://immich:2283",
        ] {
            assert!(check_url(ok).is_ok(), "{ok}");
        }
        for insecure in ["http://example.org", "http://8.8.8.8:2283"] {
            assert_eq!(
                check_url(insecure).unwrap_err().code(),
                ErrorCode::InsecureUrl,
                "{insecure}"
            );
        }
        for bad in [
            "ftp://x",
            "dawarich.lan",
            "https://user:pw@x.org",
            "https://x.org/?api_key=1",
            "",
        ] {
            assert_eq!(
                check_url(bad).unwrap_err().code(),
                ErrorCode::InvalidInput,
                "{bad}"
            );
        }
    }

    #[test]
    fn clusters_photo_time_ranges_across_distant_trips() {
        let photo_at = |id: &str, ts: &str| crate::model::Photo {
            id: crate::model::PhotoId(id.into()),
            source: crate::model::PhotoRef::File {
                path: format!("/tmp/{id}.jpg").into(),
            },
            metadata: crate::media::PhotoMetadata {
                captured_local: Some(ts.parse().unwrap()),
                utc_offset_minutes: None,
                camera: None,
                gps: None,
                gps_time: None,
            },
            sidecar_gps: None,
        };
        let photos = vec![
            photo_at("a", "2026-01-10T10:00:00"),
            photo_at("b", "2026-01-11T12:00:00"),
            photo_at("c", "2026-06-20T09:00:00"),
        ];
        let ranges = photo_time_ranges(&photos);
        assert_eq!(
            ranges.len(),
            2,
            "separate trips must not merge across months"
        );
        assert!(ranges[0].1 < ranges[1].0);
    }
}
