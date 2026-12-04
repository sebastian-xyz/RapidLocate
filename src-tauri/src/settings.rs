//! App settings, the list of recently opened folders and the connected services, kept in
//! `settings.json` in the app data folder. Only the Rust side reads and writes them: the
//! recent list doubles as the set of folders the webview may reopen.
//!
//! The file is one JSON object of these three values. It holds saved places and privacy zones,
//! so it is written atomically and readable by the user only, and a file or value that cannot
//! be read is copied aside before anything overwrites it: settings that silently fell back to
//! defaults would lose the zones, and photos taken there would get their real position.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::Timestamp;
use rapidlocate_core::model::{Place, PrivacyZone};
use rapidlocate_core::privacy;
use rapidlocate_core::processing::TrackProcessing;
use rapidlocate_core::services::ServiceConfig;
use rapidlocate_core::services::immich::Collection;
use rapidlocate_core::sidecar::SidecarNaming;
use rapidlocate_core::{CoreError, ErrorPayload};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tauri::{AppHandle, Manager, Runtime};
use ts_rs::TS;

pub const SETTINGS_FILE: &str = "settings.json";
const SETTINGS_KEY: &str = "settings";
const RECENT_KEY: &str = "recentFolders";
const SERVICES_KEY: &str = "services";
const MAX_RECENT: usize = 8;
pub const LANGUAGES: [&str; 2] = ["en", "de"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum Theme {
    #[default]
    Dark,
    Light,
    System,
}

/// Settings the user changes in the settings screen. Unknown or missing fields fall back to
/// the defaults, so older settings files keep working.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct AppSettings {
    pub theme: Theme,
    /// `None` follows the system language.
    pub language: Option<String>,
    /// Show the welcome screen at start.
    pub show_welcome: bool,
    /// Read subfolders when opening a folder.
    pub recursive: bool,
    pub sidecar_naming: SidecarNaming,
    /// How tracks are cleaned before matching.
    pub track: TrackProcessing,
    /// Write place names (city, region, country) with the position, once the GeoNames data
    /// is loaded.
    pub place_names: bool,
    /// Write the capture time with the zone of the place, for photos without one of their own
    /// or with a corrected clock.
    pub time_zone: bool,
    /// Saved places, some of them privacy zones.
    pub places: Vec<Place>,
    /// Places last used to place photos by hand (search hits, coordinates), newest first.
    pub recent_places: Vec<Place>,
    /// Also write positions into JPEG, HEIC, DNG and TIFF files.
    pub embed: bool,
    /// With `embed`, raw files too: ARW, NEF, NRW, CR2 and CR3 built in, other raw formats
    /// with ExifTool.
    pub embed_raw: bool,
    /// ExifTool chosen by the user, for the files the built-in writer does not take; `None`
    /// searches the usual places.
    pub exiftool_path: Option<PathBuf>,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            theme: Theme::default(),
            language: None,
            show_welcome: true,
            recursive: true,
            sidecar_naming: SidecarNaming::default(),
            track: TrackProcessing::default(),
            place_names: true,
            time_zone: false,
            places: Vec::new(),
            recent_places: Vec::new(),
            embed: false,
            embed_raw: false,
            exiftool_path: None,
        }
    }
}

/// At most this many saved places, recently used places and characters in a place's name.
const MAX_PLACES: usize = 200;
const MAX_RECENT_PLACES: usize = 10;
const MAX_PLACE_NAME: usize = 100;

impl AppSettings {
    /// The privacy zones among the saved places.
    pub fn zones(&self) -> Vec<PrivacyZone> {
        self.places.iter().filter_map(Place::zone).collect()
    }

    /// Gives zones that write a nearby point their stand-in, where they have none yet or the
    /// place moved, with random numbers from the operating system. Without them a zone keeps
    /// none and writes no position.
    pub fn complete_places(&mut self) {
        for place in &mut self.places {
            place.complete(|| match (getrandom::u64(), getrandom::u64()) {
                (Ok(u), Ok(v)) => Some((unit(u), unit(v))),
                (Err(err), _) | (_, Err(err)) => {
                    log::warn!("no random numbers for a privacy zone: {err}");
                    None
                }
            });
        }
    }

    /// Rejects values the frontend cannot have produced, e.g. an unknown language.
    pub fn validate(&self) -> Result<(), CoreError> {
        let invalid = |field, reason: &str| {
            Err(CoreError::InvalidInput {
                field,
                reason: reason.into(),
            })
        };
        if self.places.len() > MAX_PLACES || self.recent_places.len() > MAX_RECENT_PLACES {
            return invalid("places", "too many places");
        }
        for place in self.places.iter().chain(&self.recent_places) {
            let name = place.name.trim();
            if name.is_empty() || name.chars().count() > MAX_PLACE_NAME {
                return invalid("places", "a place needs a name of up to 100 characters");
            }
            if let Some(privacy) = &place.privacy {
                let radius = privacy::MIN_RADIUS_M..=privacy::MAX_RADIUS_M;
                if !radius.contains(&privacy.radius_m) {
                    return invalid("places", "zone radius out of range");
                }
            }
        }
        if self.recent_places.iter().any(|p| p.privacy.is_some()) {
            return invalid("places", "recently used places are no zones");
        }
        if !self.track.is_valid() {
            return Err(CoreError::InvalidInput {
                field: "track",
                reason: "cleaning values out of range".into(),
            });
        }
        match &self.language {
            Some(lang) if !LANGUAGES.contains(&lang.as_str()) => Err(CoreError::InvalidInput {
                field: "language",
                reason: format!("unsupported language {lang}"),
            }),
            _ => Ok(()),
        }
    }
}

/// A random `u64` as a number in `[0, 1)`.
fn unit(random: u64) -> f64 {
    (random >> 11) as f64 / (1u64 << 53) as f64
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RecentFolder {
    pub path: PathBuf,
    pub name: String,
    pub photos: u32,
    pub without_gps: u32,
    pub opened_at: Timestamp,
    /// Set for photos opened from Immich; `path` is then the collection's key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub immich: Option<Collection>,
}

/// `entry` first, without older entries for the same folder, at most [`MAX_RECENT`].
pub fn remember(mut list: Vec<RecentFolder>, entry: RecentFolder) -> Vec<RecentFolder> {
    list.retain(|r| r.path != entry.path);
    list.insert(0, entry);
    list.truncate(MAX_RECENT);
    list
}

pub fn load_settings<R: Runtime>(app: &AppHandle<R>) -> AppSettings {
    read(app, SETTINGS_KEY).unwrap_or_default()
}

pub fn save_settings<R: Runtime>(
    app: &AppHandle<R>,
    settings: &AppSettings,
) -> Result<(), ErrorPayload> {
    write(app, SETTINGS_KEY, settings)
}

pub fn load_recent<R: Runtime>(app: &AppHandle<R>) -> Vec<RecentFolder> {
    read(app, RECENT_KEY).unwrap_or_default()
}

pub fn save_recent<R: Runtime>(
    app: &AppHandle<R>,
    list: &[RecentFolder],
) -> Result<(), ErrorPayload> {
    write(app, RECENT_KEY, list)
}

/// Connected online services, without their keys (those are in the keychain).
pub fn load_services<R: Runtime>(app: &AppHandle<R>) -> Vec<ServiceConfig> {
    read(app, SERVICES_KEY).unwrap_or_default()
}

pub fn save_services<R: Runtime>(
    app: &AppHandle<R>,
    list: &[ServiceConfig],
) -> Result<(), ErrorPayload> {
    write(app, SERVICES_KEY, list)
}

pub fn is_recent<R: Runtime>(app: &AppHandle<R>, path: &Path) -> bool {
    load_recent(app).iter().any(|r| r.path == path)
}

/// True if the settings file (or its `settings` entry, which holds privacy zones) could not be
/// read on load and has not been saved cleanly since.
pub fn is_damaged<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.state::<SettingsFile>().is_damaged()
}

/// A missing or damaged value reads as `None`; the caller falls back to defaults.
fn read<R: Runtime, T: DeserializeOwned>(app: &AppHandle<R>, key: &str) -> Option<T> {
    app.state::<SettingsFile>().get(key)
}

fn write<R: Runtime, T: Serialize + ?Sized>(
    app: &AppHandle<R>,
    key: &str,
    value: &T,
) -> Result<(), ErrorPayload> {
    app.state::<SettingsFile>().set(key, value)
}

/// The settings file, read once and kept in memory.
#[derive(Debug)]
pub struct SettingsFile {
    path: PathBuf,
    values: Mutex<Option<Map<String, Value>>>,
    /// The damaged file has been copied aside already (once per start is enough).
    copied: AtomicBool,
    /// Set when the file or `settings` value (holding privacy zones) failed to load; cleared
    /// once valid settings are saved.
    damaged: AtomicBool,
}

impl SettingsFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        SettingsFile {
            path: path.into(),
            values: Mutex::new(None),
            copied: AtomicBool::new(false),
            damaged: AtomicBool::new(false),
        }
    }

    pub fn is_damaged(&self) -> bool {
        // Ensure the file has been loaded at least once so a damaged file is noticed before
        // writing even if no setting was read yet.
        self.with_values(|_| ());
        self.damaged.load(Ordering::Acquire)
    }

    /// The value of `key`; `None` if missing or not readable (then the file is kept aside).
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let value = self.with_values(|values| values.get(key).cloned())?;
        serde_json::from_value(value)
            .map_err(|_| {
                log::warn!("stored {key} not readable, using defaults");
                if key == SETTINGS_KEY {
                    self.damaged.store(true, Ordering::Release);
                }
                self.keep_copy();
            })
            .ok()
    }

    /// Stores `value` under `key` and writes the file.
    pub fn set<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> Result<(), ErrorPayload> {
        let value =
            serde_json::to_value(value).map_err(|e| ErrorPayload::internal(e.to_string()))?;
        let bytes = self.with_values(|values| {
            values.insert(key.to_string(), value);
            serde_json::to_vec_pretty(values)
        });
        let bytes = bytes.map_err(|e| ErrorPayload::internal(e.to_string()))?;
        rapidlocate_core::write_private_file(&self.path, &bytes).map_err(ErrorPayload::from)?;
        if key == SETTINGS_KEY {
            self.damaged.store(false, Ordering::Release);
        }
        Ok(())
    }

    fn with_values<T>(&self, use_values: impl FnOnce(&mut Map<String, Value>) -> T) -> T {
        let mut guard = self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let values = guard.get_or_insert_with(|| self.load());
        use_values(values)
    }

    fn load(&self) -> Map<String, Value> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Map::new(),
            Err(e) => {
                log::warn!("settings not readable, using defaults ({:?})", e.kind());
                self.damaged.store(true, Ordering::Release);
                return Map::new();
            }
        };
        match serde_json::from_slice(&bytes) {
            Ok(Value::Object(values)) => values,
            _ => {
                log::warn!("settings file damaged, using defaults");
                self.damaged.store(true, Ordering::Release);
                self.keep_copy();
                Map::new()
            }
        }
    }

    /// Copies the settings file aside before it is overwritten, so nothing is lost for good.
    fn keep_copy(&self) {
        if self.copied.swap(true, Ordering::Relaxed) {
            return;
        }
        let stamp = Timestamp::now().as_second();
        let copy = self
            .path
            .with_file_name(format!("settings.damaged-{stamp}.json"));
        let backup = std::fs::read(&self.path)
            .map_err(|e| CoreError::from_io(&self.path, e))
            .and_then(|bytes| rapidlocate_core::write_private_file(&copy, &bytes));
        match backup {
            Ok(()) => log::warn!("kept a private backup of the damaged settings"),
            Err(e) => log::warn!("could not keep the damaged settings: {:?}", e.code()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_file_round_trips_and_keeps_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SETTINGS_FILE);
        std::fs::write(
            &path,
            r#"{"settings":{"theme":"light","embed":true},"other":1}"#,
        )
        .unwrap();
        let file = SettingsFile::new(&path);
        let settings: AppSettings = file.get(SETTINGS_KEY).unwrap();
        assert_eq!((settings.theme, settings.embed), (Theme::Light, true));
        file.set(RECENT_KEY, &vec![entry("/a")]).unwrap();

        let again = SettingsFile::new(&path);
        let recent: Vec<RecentFolder> = again.get(RECENT_KEY).unwrap();
        assert_eq!(recent[0].path, Path::new("/a"));
        assert_eq!(again.get::<u32>("other"), Some(1), "unknown keys are kept");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn a_damaged_settings_file_is_kept_aside_before_it_is_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SETTINGS_FILE);
        std::fs::write(&path, b"{\"settings\": {\"places\": [").unwrap();
        let file = SettingsFile::new(&path);
        assert_eq!(file.get::<AppSettings>(SETTINGS_KEY), None);
        file.set(SETTINGS_KEY, &AppSettings::default()).unwrap();
        let copies: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with("settings.damaged-"))
            .collect();
        assert_eq!(copies.len(), 1);
        let kept = std::fs::read(dir.path().join(&copies[0])).unwrap();
        assert_eq!(kept, b"{\"settings\": {\"places\": [");
    }

    fn entry(path: &str) -> RecentFolder {
        RecentFolder {
            path: path.into(),
            name: path.into(),
            photos: 1,
            without_gps: 0,
            opened_at: Timestamp::now(),
            immich: None,
        }
    }

    #[test]
    fn recent_list_moves_reopened_folder_to_front_and_is_capped() {
        let mut list = Vec::new();
        for i in 0..10 {
            list = remember(list, entry(&format!("/p/{i}")));
        }
        assert_eq!(list.len(), MAX_RECENT);
        assert_eq!(list[0].path, Path::new("/p/9"));
        list = remember(list, entry("/p/5"));
        assert_eq!(list[0].path, Path::new("/p/5"));
        assert_eq!(
            list.iter().filter(|r| r.path == Path::new("/p/5")).count(),
            1
        );
    }

    #[test]
    fn settings_tolerate_old_files_and_reject_unknown_languages() {
        let old: AppSettings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(old.theme, Theme::Light);
        assert!(old.show_welcome);
        let bad = AppSettings {
            language: Some("xx".into()),
            ..Default::default()
        };
        assert!(bad.validate().is_err());
        assert!(AppSettings::default().validate().is_ok());
    }

    #[test]
    fn places_are_checked_and_zones_get_their_stand_in() {
        use rapidlocate_core::model::{GeoPoint, PlacePrivacy, PrivacyMode, ZoneAction};
        let place = |name: &str, radius_m: f64| Place {
            name: name.into(),
            pos: GeoPoint::new(38.72, -9.14, None).unwrap(),
            privacy: Some(PlacePrivacy {
                radius_m,
                mode: PrivacyMode::Nearby,
                stand_in: None,
            }),
        };
        let mut settings = AppSettings {
            places: vec![place("Home", 400.0)],
            ..AppSettings::default()
        };
        assert!(settings.validate().is_ok());
        settings.complete_places();
        let zone = settings.zones()[0];
        assert!(matches!(zone.action, ZoneAction::Replace { .. }));

        for bad in [place(" ", 400.0), place("Home", 10.0)] {
            let settings = AppSettings {
                places: vec![bad],
                ..AppSettings::default()
            };
            assert!(settings.validate().is_err());
        }
        let recent_zone = AppSettings {
            recent_places: vec![place("Café", 400.0)],
            ..AppSettings::default()
        };
        assert!(recent_zone.validate().is_err());
    }
}
