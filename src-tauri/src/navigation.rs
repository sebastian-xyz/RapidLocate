//! The window shows only the app itself (SECURITY.md). Should anything try
//! to navigate it elsewhere – a link, a script, a redirect – the navigation is refused, so no
//! other page ever runs where the app's IPC would be reachable.

use tauri::plugin::{Builder, TauriPlugin};
use tauri::{Runtime, Url};

/// A plugin that refuses every navigation away from the app.
pub fn guard<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("navigation-guard")
        .on_navigation(|_, url| {
            let allowed = is_app(url);
            if !allowed {
                log::warn!("navigation away from the app refused ({})", url.scheme());
            }
            allowed
        })
        .build()
}

/// The app's own pages: `tauri://localhost` (Linux, macOS), `http(s)://tauri.localhost`
/// (Windows), and the Vite server in development builds.
fn is_app(url: &Url) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match (url.scheme(), url.host_str()) {
        ("tauri", Some("localhost")) => cfg!(not(target_os = "windows")) && url.port().is_none(),
        ("http" | "https", Some("tauri.localhost")) => {
            cfg!(target_os = "windows") && url.port().is_none()
        }
        ("http", Some("localhost")) => cfg!(debug_assertions) && url.port() == Some(1420),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn only_the_app_itself() {
        assert_eq!(
            is_app(&url("tauri://localhost/index.html")),
            !cfg!(target_os = "windows")
        );
        assert_eq!(
            is_app(&url("http://tauri.localhost/")),
            cfg!(target_os = "windows")
        );
        assert!(!is_app(&url("http://tauri.localhost:8080/")));
        assert!(!is_app(&url("tauri://user@localhost/index.html")));
        assert!(!is_app(&url("https://www.openstreetmap.org/copyright")));
        assert!(!is_app(&url("http://tauri.localhost.evil.example/")));
        assert!(!is_app(&url("file:///etc/passwd")));
        assert!(!is_app(&url("data:text/html,<script>alert(1)</script>")));
        assert!(!is_app(&url("http://localhost:8080/")));
    }
}
