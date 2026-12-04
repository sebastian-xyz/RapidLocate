//! The one way the app talks to the internet. Every request identifies the app (as the
//! OpenStreetMap usage policies ask), uses HTTPS without following redirects, and never sends
//! a Referer; the webview itself has no network access at all (CSP).

use std::time::Duration;

use rapidlocate_core::VERSION;

pub fn client(timeout: Duration) -> Result<reqwest::Client, reqwest::Error> {
    builder(timeout).https_only(true).build()
}

/// Like [`client`], but allows plaintext `http://` for local mock servers in unit tests.
#[cfg(test)]
pub fn test_client(timeout: Duration) -> Result<reqwest::Client, reqwest::Error> {
    builder(timeout).build()
}

fn builder(timeout: Duration) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(format!(
            "RapidLocate/{VERSION} (+https://github.com/sebastian-xyz/RapidLocate)"
        ))
        .referer(false)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(timeout)
}

/// Streams a response body up to `limit` bytes, rejecting larger bodies before allocating
/// unbounded memory (including chunked responses without `Content-Length`).
pub async fn read_limited(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let declared = response.content_length();
    if declared.is_some_and(|n| n > limit as u64) {
        return Err("answer too large".into());
    }
    let initial = declared
        .and_then(|n| usize::try_from(n).ok())
        .map_or(0, |n| n.min(limit).min(64 * 1024));
    let mut bytes = Vec::with_capacity(initial);
    while let Some(chunk) = response.chunk().await.map_err(|e| error_without_url(&e))? {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err("answer too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Formats a `reqwest::Error` without its request URL, so search queries and tile coordinates
/// never end up in logs or error payloads.
pub fn error_without_url(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "no answer in time".into()
    } else if err.is_connect() {
        "cannot connect".into()
    } else {
        err.to_string()
            .split(" for url (")
            .next()
            .unwrap_or("request failed")
            .to_string()
    }
}
