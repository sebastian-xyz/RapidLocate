//! Error model shared by the core, the desktop app and the CLI.
//!
//! The core never produces user-facing sentences. Every error maps to a stable
//! [`ErrorCode`] plus named parameters; the frontend translates `errors.<code>`
//! with those parameters (see `locales/*/common.json`).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use ts_rs::TS;

/// Stable, translatable error codes. Adding a variant requires an entry in
/// [`ErrorCode::ALL`] and a translation in every locale (checked in CI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ErrorCode {
    FileNotFound,
    PermissionDenied,
    Io,
    InvalidInput,
    UnsupportedFormat,
    UnsupportedLayout,
    UnreadableMetadata,
    UnreadableTrack,
    UnreadableSidecar,
    ChangedMeanwhile,
    HardLinked,
    UnreadableSession,
    UnreadableJournal,
    FileTooLarge,
    ServiceUnavailable,
    ServiceRejected,
    ServiceTooOld,
    UntrustedCertificate,
    InsecureUrl,
    KeychainUnavailable,
    ToolFailed,
    Internal,
}

impl ErrorCode {
    /// Every code, in declaration order.
    pub const ALL: [ErrorCode; 22] = [
        ErrorCode::FileNotFound,
        ErrorCode::PermissionDenied,
        ErrorCode::Io,
        ErrorCode::InvalidInput,
        ErrorCode::UnsupportedFormat,
        ErrorCode::UnsupportedLayout,
        ErrorCode::UnreadableMetadata,
        ErrorCode::UnreadableTrack,
        ErrorCode::UnreadableSidecar,
        ErrorCode::ChangedMeanwhile,
        ErrorCode::HardLinked,
        ErrorCode::UnreadableSession,
        ErrorCode::UnreadableJournal,
        ErrorCode::FileTooLarge,
        ErrorCode::ServiceUnavailable,
        ErrorCode::ServiceRejected,
        ErrorCode::ServiceTooOld,
        ErrorCode::UntrustedCertificate,
        ErrorCode::InsecureUrl,
        ErrorCode::KeychainUnavailable,
        ErrorCode::ToolFailed,
        ErrorCode::Internal,
    ];

    /// The code as it appears on the wire and in translation keys.
    pub const fn as_str(self) -> &'static str {
        // Exhaustive on purpose: a new variant fails to compile until it is named here.
        match self {
            ErrorCode::FileNotFound => "fileNotFound",
            ErrorCode::PermissionDenied => "permissionDenied",
            ErrorCode::Io => "io",
            ErrorCode::InvalidInput => "invalidInput",
            ErrorCode::UnsupportedFormat => "unsupportedFormat",
            ErrorCode::UnsupportedLayout => "unsupportedLayout",
            ErrorCode::UnreadableMetadata => "unreadableMetadata",
            ErrorCode::UnreadableTrack => "unreadableTrack",
            ErrorCode::UnreadableSidecar => "unreadableSidecar",
            ErrorCode::ChangedMeanwhile => "changedMeanwhile",
            ErrorCode::HardLinked => "hardLinked",
            ErrorCode::UnreadableSession => "unreadableSession",
            ErrorCode::UnreadableJournal => "unreadableJournal",
            ErrorCode::FileTooLarge => "fileTooLarge",
            ErrorCode::ServiceUnavailable => "serviceUnavailable",
            ErrorCode::ServiceRejected => "serviceRejected",
            ErrorCode::ServiceTooOld => "serviceTooOld",
            ErrorCode::UntrustedCertificate => "untrustedCertificate",
            ErrorCode::InsecureUrl => "insecureUrl",
            ErrorCode::KeychainUnavailable => "keychainUnavailable",
            ErrorCode::ToolFailed => "toolFailed",
            ErrorCode::Internal => "internal",
        }
    }
}

/// Errors raised by the core.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("file not found: {}", path.display())]
    FileNotFound { path: PathBuf },

    #[error("permission denied: {}", path.display())]
    PermissionDenied { path: PathBuf },

    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("invalid {field}: {reason}")]
    InvalidInput { field: &'static str, reason: String },

    #[error("unsupported file format: {}", path.display())]
    UnsupportedFormat { path: PathBuf },

    /// Known format, but laid out in a way the built-in writer does not touch (left to ExifTool).
    #[error("unsupported file layout {}: {detail}", path.display())]
    UnsupportedLayout { path: PathBuf, detail: String },

    #[error("cannot read metadata of {}: {detail}", path.display())]
    UnreadableMetadata { path: PathBuf, detail: String },

    #[error("cannot read track {}: {detail}", path.display())]
    UnreadableTrack { path: PathBuf, detail: String },

    /// An existing sidecar that cannot be parsed is never overwritten.
    #[error("cannot update sidecar {}: {detail}", path.display())]
    UnreadableSidecar { path: PathBuf, detail: String },

    /// Another program changed the file between reading and replacing it; its version is kept.
    #[error("changed by another program while being written: {}", path.display())]
    ChangedMeanwhile { path: PathBuf },

    /// The file has more than one name (hard links); replacing it would split them.
    #[error("has several names (hard links), left alone: {}", path.display())]
    HardLinked { path: PathBuf },

    #[error("cannot read session {}: {detail}", path.display())]
    UnreadableSession { path: PathBuf, detail: String },

    #[error("cannot read write journal {}: {detail}", path.display())]
    UnreadableJournal { path: PathBuf, detail: String },

    /// An online service (place search, Dawarich, Immich) did not answer usefully.
    #[error("{service} unavailable: {detail}")]
    ServiceUnavailable {
        service: &'static str,
        detail: String,
    },

    /// The service refused the API key (401/403).
    #[error("{service} refused the API key")]
    ServiceRejected { service: &'static str },

    /// The server runs a version older than RapidLocate supports.
    #[error("{service} {version} is too old; {minimum} or newer is needed")]
    ServiceTooOld {
        service: &'static str,
        version: String,
        minimum: String,
    },

    /// The system does not trust the server's certificate; the user may confirm it.
    #[error("{service} presented a certificate the system does not trust ({fingerprint})")]
    UntrustedCertificate {
        service: &'static str,
        fingerprint: String,
    },

    /// Plain HTTP across a network: keys and positions would travel readable.
    #[error("refusing unencrypted connection to {url}")]
    InsecureUrl { url: String },

    #[error("system keychain unavailable: {detail}")]
    KeychainUnavailable { detail: String },

    /// An external program (ExifTool) is missing, too old or reported an error.
    #[error("{tool} failed: {detail}")]
    ToolFailed { tool: &'static str, detail: String },

    #[error("internal error: {detail}")]
    Internal { detail: String },

    #[error("{} is larger than {limit_mib} MiB", path.display())]
    FileTooLarge { path: PathBuf, limit_mib: u64 },
}

impl CoreError {
    /// Classifies an I/O error for `path` so the user gets a specific message.
    pub fn from_io(path: impl AsRef<Path>, source: io::Error) -> Self {
        let path = path.as_ref().to_path_buf();
        match source.kind() {
            io::ErrorKind::NotFound => CoreError::FileNotFound { path },
            io::ErrorKind::PermissionDenied => CoreError::PermissionDenied { path },
            _ => CoreError::Io { path, source },
        }
    }

    pub fn code(&self) -> ErrorCode {
        match self {
            CoreError::FileNotFound { .. } => ErrorCode::FileNotFound,
            CoreError::PermissionDenied { .. } => ErrorCode::PermissionDenied,
            CoreError::Io { .. } => ErrorCode::Io,
            CoreError::InvalidInput { .. } => ErrorCode::InvalidInput,
            CoreError::UnsupportedFormat { .. } => ErrorCode::UnsupportedFormat,
            CoreError::UnsupportedLayout { .. } => ErrorCode::UnsupportedLayout,
            CoreError::UnreadableMetadata { .. } => ErrorCode::UnreadableMetadata,
            CoreError::UnreadableTrack { .. } => ErrorCode::UnreadableTrack,
            CoreError::UnreadableSidecar { .. } => ErrorCode::UnreadableSidecar,
            CoreError::ChangedMeanwhile { .. } => ErrorCode::ChangedMeanwhile,
            CoreError::HardLinked { .. } => ErrorCode::HardLinked,
            CoreError::UnreadableSession { .. } => ErrorCode::UnreadableSession,
            CoreError::UnreadableJournal { .. } => ErrorCode::UnreadableJournal,
            CoreError::FileTooLarge { .. } => ErrorCode::FileTooLarge,
            CoreError::ServiceUnavailable { .. } => ErrorCode::ServiceUnavailable,
            CoreError::ServiceRejected { .. } => ErrorCode::ServiceRejected,
            CoreError::ServiceTooOld { .. } => ErrorCode::ServiceTooOld,
            CoreError::UntrustedCertificate { .. } => ErrorCode::UntrustedCertificate,
            CoreError::InsecureUrl { .. } => ErrorCode::InsecureUrl,
            CoreError::KeychainUnavailable { .. } => ErrorCode::KeychainUnavailable,
            CoreError::ToolFailed { .. } => ErrorCode::ToolFailed,
            CoreError::Internal { .. } => ErrorCode::Internal,
        }
    }

    /// Parameters the translation may use, e.g. `{{path}}`.
    pub fn params(&self) -> BTreeMap<String, String> {
        let mut params = BTreeMap::new();
        match self {
            CoreError::FileNotFound { path }
            | CoreError::PermissionDenied { path }
            | CoreError::ChangedMeanwhile { path }
            | CoreError::HardLinked { path }
            | CoreError::UnsupportedFormat { path } => {
                params.insert("path".into(), path.display().to_string());
            }
            CoreError::Io { path, source } => {
                params.insert("path".into(), path.display().to_string());
                params.insert("detail".into(), source.to_string());
            }
            CoreError::UnreadableMetadata { path, detail }
            | CoreError::UnsupportedLayout { path, detail }
            | CoreError::UnreadableTrack { path, detail }
            | CoreError::UnreadableSidecar { path, detail }
            | CoreError::UnreadableSession { path, detail }
            | CoreError::UnreadableJournal { path, detail } => {
                params.insert("path".into(), path.display().to_string());
                params.insert("detail".into(), detail.clone());
            }
            CoreError::FileTooLarge { path, limit_mib } => {
                params.insert("path".into(), path.display().to_string());
                params.insert("limit".into(), limit_mib.to_string());
            }
            CoreError::ServiceRejected { service } => {
                params.insert("service".into(), (*service).to_string());
            }
            CoreError::ServiceTooOld {
                service,
                version,
                minimum,
            } => {
                params.insert("service".into(), (*service).to_string());
                params.insert("version".into(), version.clone());
                params.insert("minimum".into(), minimum.clone());
            }
            CoreError::UntrustedCertificate {
                service,
                fingerprint,
            } => {
                params.insert("service".into(), (*service).to_string());
                params.insert("fingerprint".into(), fingerprint.clone());
            }
            CoreError::ToolFailed { tool, detail } => {
                params.insert("tool".into(), (*tool).to_string());
                params.insert("detail".into(), detail.clone());
            }
            CoreError::InsecureUrl { url } => {
                params.insert("url".into(), url.clone());
            }
            CoreError::KeychainUnavailable { detail } | CoreError::Internal { detail } => {
                params.insert("detail".into(), detail.clone());
            }
            CoreError::ServiceUnavailable { service, detail } => {
                params.insert("service".into(), (*service).to_string());
                params.insert("detail".into(), detail.clone());
            }
            CoreError::InvalidInput { field, reason } => {
                params.insert("field".into(), (*field).to_string());
                params.insert("reason".into(), reason.clone());
            }
        }
        params
    }
}

/// What crosses the IPC boundary: a code plus parameters, never a finished sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ErrorPayload {
    pub code: ErrorCode,
    pub params: BTreeMap<String, String>,
}

impl ErrorPayload {
    /// For failures outside the core (e.g. in the app shell); the detail is kept for logs.
    pub fn internal(detail: impl Into<String>) -> Self {
        let mut params = BTreeMap::new();
        params.insert("detail".into(), detail.into());
        ErrorPayload {
            code: ErrorCode::Internal,
            params,
        }
    }
}

impl From<&CoreError> for ErrorPayload {
    fn from(err: &CoreError) -> Self {
        ErrorPayload {
            code: err.code(),
            params: err.params(),
        }
    }
}

impl From<CoreError> for ErrorPayload {
    fn from(err: CoreError) -> Self {
        ErrorPayload::from(&err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::fs;

    #[test]
    fn io_errors_are_classified() {
        let not_found = CoreError::from_io("/x", io::Error::from(io::ErrorKind::NotFound));
        assert_eq!(not_found.code(), ErrorCode::FileNotFound);

        let denied = CoreError::from_io("/x", io::Error::from(io::ErrorKind::PermissionDenied));
        assert_eq!(denied.code(), ErrorCode::PermissionDenied);

        let other = CoreError::from_io("/x", io::Error::other("disk on fire"));
        assert_eq!(other.code(), ErrorCode::Io);
        assert_eq!(other.params()["detail"], "disk on fire");
    }

    #[test]
    fn payload_carries_code_and_params_not_sentences() {
        let err = CoreError::InvalidInput {
            field: "offset",
            reason: "out of range".into(),
        };
        let json = serde_json::to_value(ErrorPayload::from(err)).unwrap();
        assert_eq!(json["code"], "invalidInput");
        assert_eq!(json["params"]["field"], "offset");
    }

    #[test]
    fn wire_names_match_as_str_and_are_unique() {
        let mut seen = HashSet::new();
        for code in ErrorCode::ALL {
            let wire = serde_json::to_value(code).unwrap();
            assert_eq!(wire, code.as_str());
            assert!(
                seen.insert(code.as_str()),
                "duplicate code {}",
                code.as_str()
            );
        }
    }

    /// Writes the list of codes for the frontend's translation check
    /// (`scripts/check-i18n.mjs`). CI fails if the committed file is stale.
    #[test]
    fn export_error_code_list() {
        let codes: Vec<&str> = ErrorCode::ALL.iter().map(|c| c.as_str()).collect();
        let dir = std::env::var("TS_RS_EXPORT_DIR").unwrap_or_else(|_| "bindings".into());
        fs::create_dir_all(&dir).unwrap();
        let json = serde_json::to_string_pretty(&codes).unwrap() + "\n";
        fs::write(Path::new(&dir).join("errorCodes.json"), json).unwrap();
    }
}
