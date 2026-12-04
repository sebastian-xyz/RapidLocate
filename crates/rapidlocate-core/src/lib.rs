//! RapidLocate core: all domain logic, without any UI.
//!
//! The desktop app (`src-tauri`) and the CLI (`rapidlocate-cli`) are thin shells
//! around this crate, so every rule exists exactly once and is testable on its own.

pub mod clock;
pub mod coverage;
mod digest;
pub mod edits;
pub mod embed;
mod error;
mod folder_files;
mod fsutil;
pub mod geo;
pub mod geonames;
mod guard;
pub mod heic;
pub mod journal;
pub mod location_text;
pub mod matching;
pub mod media;
pub mod model;
pub mod places;
pub mod preview;
pub mod privacy;
pub mod processing;
pub mod scan;
#[cfg(feature = "services")]
pub mod services;
pub mod session;
pub mod shift_suggest;
pub mod sidecar;
pub mod tagging;
mod tiff_check;
pub mod time;
pub mod timezone;
pub mod track;
pub mod track_io;
pub mod xmp;
mod zip;

pub use error::{CoreError, ErrorCode, ErrorPayload};
pub use fsutil::write_private_file;

use serde::Serialize;
use ts_rs::TS;

/// Version of the core, identical to the app version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Basic facts about the core; also the IPC smoke test of the app shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CoreInfo {
    pub version: String,
}

pub fn core_info() -> CoreInfo {
    CoreInfo {
        version: VERSION.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_info_reports_crate_version() {
        assert_eq!(core_info().version, env!("CARGO_PKG_VERSION"));
    }
}
