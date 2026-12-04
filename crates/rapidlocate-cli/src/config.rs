//! Options of `tag` and `watch`: from the command line, else from a TOML configuration file
//! (`--config`, or the file in `RAPIDLOCATE_CONFIG`), else the defaults.
//! Keys of online services never come from the command line or the file itself, only from a
//! file the configuration points to or an environment variable.

use std::path::{Path, PathBuf};

use rapidlocate_core::clock::{self, ScopedShift, ShiftScope};
use rapidlocate_core::model::{CameraId, GeoPoint, PrivacyZone, ZoneAction};
use rapidlocate_core::privacy;
use rapidlocate_core::processing::TrackProcessing;
use rapidlocate_core::services::{ServiceConfig, ServiceKind};
use rapidlocate_core::sidecar::SidecarNaming;
use serde::Deserialize;

/// The largest configuration file read.
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Options shared by `tag` and `watch`. Everything here can also be set in the configuration
/// file; what is given on the command line wins.
#[derive(Debug, Default, clap::Args)]
pub struct TagArgs {
    /// Photos and folders (else `photos` in the configuration file).
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,
    /// TOML file with these options (see the README); default: $RAPIDLOCATE_CONFIG.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Track file (GPX, KML, KMZ, FIT, GeoJSON, Google location history, NMEA or CSV);
    /// repeat for several.
    #[arg(long = "track", visible_alias = "gpx", value_name = "FILE")]
    pub tracks: Vec<PathBuf>,
    /// Folder of photos with a position (e.g. from a phone); each one is a track point.
    /// Repeat for several.
    #[arg(long = "photos", value_name = "DIR")]
    pub photo_folders: Vec<PathBuf>,
    /// Dawarich server whose points for the photos' time range are a track; the API key is
    /// read from $RAPIDLOCATE_DAWARICH_KEY.
    #[arg(long, value_name = "URL")]
    pub dawarich: Option<String>,
    /// Immich server whose phone photos with a position are a track; the API key is read
    /// from $RAPIDLOCATE_IMMICH_KEY.
    #[arg(long, value_name = "URL")]
    pub immich: Option<String>,
    /// With --immich: only photos from this device ("Google Pixel 9"); repeat for several.
    #[arg(long = "immich-device", value_name = "NAME", requires = "immich")]
    pub immich_devices: Vec<String>,
    /// Work out the camera clock shift from photos taken with both camera and phone, and
    /// use it if the result is clear (added to --shift). Reported in "suggestion".
    #[arg(long)]
    pub auto_shift: bool,
    /// Time zone the camera clock was set to, e.g. +01:00. Without it, the offset stored
    /// in each photo is used; photos without one are reported as "noTimeZone".
    #[arg(long, value_name = "±HH:MM", value_parser = parse_offset, allow_hyphen_values = true)]
    pub tz: Option<i32>,
    /// Seconds to add to the camera time; negative if the camera clock was fast.
    #[arg(long, value_name = "SECONDS", allow_hyphen_values = true)]
    pub shift: Option<i32>,
    /// A shift for one camera, or one camera on one day (its own clock's date):
    /// "MAKE|MODEL[|SERIAL][@YYYY-MM-DD]=SECONDS", as `rapidlocate inspect` names the camera.
    /// Repeat for several.
    #[arg(long = "camera-shift", value_name = "SPEC", value_parser = parse_camera_shift, allow_hyphen_values = true)]
    pub camera_shifts: Vec<ScopedShift>,
    /// Include subfolders.
    #[arg(long, short)]
    pub recursive: bool,
    /// Replace positions that photos or their sidecars already have.
    #[arg(long)]
    pub overwrite: bool,
    /// Sidecar names: "standard" (<name>.xmp for RAW files, as Lightroom and RapidReady)
    /// or "darktable" (<name>.<ext>.xmp).
    #[arg(long, value_enum)]
    pub naming: Option<Naming>,
    /// Use the track points as recorded, without cleaning them up.
    #[arg(long, conflicts_with_all = ["max_accuracy", "max_speed", "smooth", "stay_radius", "stay_min"])]
    pub raw: bool,
    /// Drop track points less accurate than this, in metres (0: keep all). Default 100.
    #[arg(long, value_name = "METRES")]
    pub max_accuracy: Option<u32>,
    /// Drop single points that would need a jump faster than this, in km/h (0: keep all).
    /// Default 300.
    #[arg(long, value_name = "KMH")]
    pub max_speed: Option<u32>,
    /// Average positions over this many seconds (0: off, the default).
    #[arg(long, value_name = "SECONDS")]
    pub smooth: Option<u32>,
    /// Give all points of a stay within this radius one position, in metres (0: off).
    /// Default 25.
    #[arg(long, value_name = "METRES")]
    pub stay_radius: Option<u32>,
    /// Shortest stay, in seconds. Default 180.
    #[arg(long, value_name = "SECONDS")]
    pub stay_min: Option<u32>,
    /// Also write place names (city, region, country, neighbourhood) from GeoNames data in DIR:
    /// cities500.zip, admin1CodesASCII.txt and countryInfo.txt from
    /// https://download.geonames.org/export/dump/ (CC BY 4.0).
    #[arg(long, value_name = "DIR")]
    pub place_names: Option<PathBuf>,
    /// Also write the capture time with the time zone of the place, for photos that store no
    /// zone or whose camera clock was corrected (--shift, --auto-shift).
    #[arg(long)]
    pub time_zone: bool,
    /// A privacy zone: photos taken within RADIUS metres (default 500) of LAT,LON get no
    /// position. Can be given several times. (A zone with a point nearby: configuration file.)
    #[arg(long, value_name = "LAT,LON[,RADIUS]", value_parser = parse_zone, allow_hyphen_values = true)]
    pub privacy_zone: Vec<PrivacyZone>,
    /// Also write the position into JPEG, HEIC, DNG and TIFF files themselves (raw files only
    /// get the sidecar, unless --embed-raw).
    #[arg(long)]
    pub embed: bool,
    /// With --embed, also into raw files: Sony ARW, Nikon NEF/NRW and Canon CR2/CR3, and with
    /// ExifTool the other raw formats (ORF, RW2, PEF, RAF, …).
    #[arg(long)]
    pub embed_raw: bool,
    /// ExifTool for the files the built-in writer does not take (other raw formats, unusual
    /// layouts); by default the one on the PATH, if any.
    #[arg(long, value_name = "PATH")]
    pub exiftool: Option<PathBuf>,
    /// Longest gap between two track points to interpolate across, in seconds.
    #[arg(long, value_name = "SECONDS")]
    pub max_gap: Option<u32>,
    /// Report what would be written without writing anything.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Naming {
    Standard,
    Darktable,
}

/// The configuration file. Field names as the command-line options, with `_` for `-`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    photos: Vec<PathBuf>,
    #[serde(default)]
    tracks: Vec<PathBuf>,
    #[serde(default)]
    photo_folders: Vec<PathBuf>,
    dawarich: Option<ServiceSection>,
    immich: Option<ServiceSection>,
    auto_shift: Option<bool>,
    tz: Option<String>,
    shift: Option<i32>,
    #[serde(default)]
    camera_shift: Vec<CameraShiftSection>,
    recursive: Option<bool>,
    overwrite: Option<bool>,
    naming: Option<Naming>,
    raw: Option<bool>,
    max_accuracy: Option<u32>,
    max_speed: Option<u32>,
    smooth: Option<u32>,
    stay_radius: Option<u32>,
    stay_min: Option<u32>,
    place_names: Option<PathBuf>,
    time_zone: Option<bool>,
    #[serde(default)]
    privacy_zone: Vec<ZoneSection>,
    embed: Option<bool>,
    embed_raw: Option<bool>,
    exiftool: Option<PathBuf>,
    max_gap: Option<u32>,
    dry_run: Option<bool>,
}

/// `[dawarich]` / `[immich]`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServiceSection {
    url: String,
    /// File holding the API key (e.g. a Docker secret).
    key_file: Option<PathBuf>,
    /// Environment variable holding the API key.
    key_env: Option<String>,
    /// SHA-256 fingerprint of a certificate the system does not trust but you do.
    pinned_certificate: Option<String>,
    /// Immich: devices whose photos count.
    #[serde(default)]
    devices: Vec<String>,
}

/// `[[camera_shift]]`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CameraShiftSection {
    make: String,
    model: String,
    serial: Option<String>,
    day: Option<jiff::civil::Date>,
    shift: i32,
}

/// `[[privacy_zone]]`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ZoneSection {
    lat: f64,
    lon: f64,
    #[serde(default = "default_radius")]
    radius: f64,
    /// A point within the zone written instead; without it, photos there get no position.
    stand_in: Option<[f64; 2]>,
}

fn default_radius() -> f64 {
    500.0
}

/// An online service to read, with its key.
#[derive(Clone)]
pub struct Service {
    pub config: ServiceConfig,
    pub key: String,
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("config", &self.config)
            .field("key", &"<redacted>")
            .finish()
    }
}

/// Everything `tag` and `watch` need, merged and checked.
#[derive(Debug, Clone)]
pub struct Job {
    pub paths: Vec<PathBuf>,
    pub tracks: Vec<PathBuf>,
    pub photo_folders: Vec<PathBuf>,
    pub services: Vec<Service>,
    pub auto_shift: bool,
    pub tz: Option<i32>,
    pub shifts: Vec<ScopedShift>,
    pub recursive: bool,
    pub overwrite: bool,
    pub naming: SidecarNaming,
    pub cleaning: TrackProcessing,
    pub place_names: Option<PathBuf>,
    pub time_zone: bool,
    pub zones: Vec<PrivacyZone>,
    pub embed: bool,
    pub embed_raw: bool,
    pub exiftool: Option<PathBuf>,
    pub max_gap: Option<u32>,
    pub dry_run: bool,
}

impl Job {
    /// The command line over the configuration file (if any) over the defaults.
    pub fn resolve(args: &TagArgs) -> Result<Self, String> {
        let config_path = args
            .config
            .clone()
            .or_else(|| std::env::var_os("RAPIDLOCATE_CONFIG").map(PathBuf::from));
        let config = match &config_path {
            Some(path) => load(path)?,
            None => Config::default(),
        };
        Self::merge(args, config, config_path.as_deref())
    }

    fn merge(args: &TagArgs, config: Config, from: Option<&Path>) -> Result<Self, String> {
        // Relative paths in the file are relative to the file.
        let base = from.and_then(Path::parent).unwrap_or(Path::new(""));
        let rel = |p: PathBuf| if p.is_relative() { base.join(p) } else { p };
        let rel_all = |v: Vec<PathBuf>| v.into_iter().map(rel).collect::<Vec<_>>();
        let or_config = |cli: &Vec<PathBuf>, file: Vec<PathBuf>| {
            if cli.is_empty() {
                rel_all(file)
            } else {
                cli.clone()
            }
        };

        let paths = or_config(&args.paths, config.photos);
        if paths.is_empty() {
            return Err("no photos given (PATH or `photos` in the configuration file)".into());
        }
        let tracks = or_config(&args.tracks, config.tracks);
        let photo_folders = or_config(&args.photo_folders, config.photo_folders);

        let mut services = Vec::new();
        let dawarich = match &args.dawarich {
            Some(url) => Some(cli_service(url, "RAPIDLOCATE_DAWARICH_KEY", Vec::new())),
            None => config.dawarich,
        };
        let immich = match &args.immich {
            Some(url) => Some(cli_service(
                url,
                "RAPIDLOCATE_IMMICH_KEY",
                args.immich_devices.clone(),
            )),
            None => config.immich,
        };
        for (kind, section) in [
            (ServiceKind::Dawarich, dawarich),
            (ServiceKind::Immich, immich),
        ] {
            if let Some(section) = section {
                services.push(service(kind, section, &rel)?);
            }
        }
        if tracks.is_empty() && photo_folders.is_empty() && services.is_empty() {
            return Err(
                "no track: give --track, --photos, --dawarich or --immich (or them in the configuration file)".into(),
            );
        }

        let tz = match (args.tz, config.tz) {
            (Some(tz), _) => Some(tz),
            (None, Some(text)) => Some(parse_offset(&text)?),
            (None, None) => None,
        };
        let mut shifts = vec![ScopedShift {
            scope: ShiftScope::All,
            shift_s: args.shift.or(config.shift).unwrap_or(0),
        }];
        if args.camera_shifts.is_empty() {
            for s in config.camera_shift {
                let camera = CameraId::new(Some(&s.make), Some(&s.model), s.serial.as_deref())
                    .ok_or("a camera shift needs make or model")?;
                let scope = match s.day {
                    Some(day) => ShiftScope::Day { camera, day },
                    None => ShiftScope::Camera { camera },
                };
                shifts.push(ScopedShift {
                    scope,
                    shift_s: s.shift,
                });
            }
        } else {
            shifts.extend(args.camera_shifts.iter().cloned());
        }

        let raw = args.raw || config.raw.unwrap_or(false);
        let d = TrackProcessing::default();
        let cleaning = if raw {
            TrackProcessing::RAW
        } else {
            TrackProcessing {
                max_accuracy_m: args
                    .max_accuracy
                    .or(config.max_accuracy)
                    .unwrap_or(d.max_accuracy_m),
                max_speed_kmh: args
                    .max_speed
                    .or(config.max_speed)
                    .unwrap_or(d.max_speed_kmh),
                smoothing_s: args.smooth.or(config.smooth).unwrap_or(d.smoothing_s),
                stay_radius_m: args
                    .stay_radius
                    .or(config.stay_radius)
                    .unwrap_or(d.stay_radius_m),
                stay_min_s: args.stay_min.or(config.stay_min).unwrap_or(d.stay_min_s),
            }
        };
        if !cleaning.is_valid() {
            return Err("track cleaning values out of range".into());
        }

        // Merge CLI zones with config zones (CLI first so it takes precedence on overlaps).
        // Passing a one-off --privacy-zone never drops home/work zones from rapidlocate.toml.
        let mut zones = args.privacy_zone.clone();
        for z in config.privacy_zone {
            zones.push(zone(z)?);
        }
        let exiftool = args.exiftool.clone().or(config.exiftool.map(rel));
        let embed = args.embed || config.embed.unwrap_or(false);
        let embed_raw = args.embed_raw || config.embed_raw.unwrap_or(false);
        if exiftool.is_some() && !embed {
            return Err("--exiftool is only used with --embed".into());
        }
        if embed_raw && !embed {
            return Err("--embed-raw is only used with --embed".into());
        }
        let naming = match args.naming.or(config.naming).unwrap_or(Naming::Standard) {
            Naming::Standard => SidecarNaming::Standard,
            Naming::Darktable => SidecarNaming::Darktable,
        };
        Ok(Job {
            paths,
            tracks,
            photo_folders,
            services,
            auto_shift: args.auto_shift || config.auto_shift.unwrap_or(false),
            tz,
            shifts,
            recursive: args.recursive || config.recursive.unwrap_or(false),
            overwrite: args.overwrite || config.overwrite.unwrap_or(false),
            naming,
            cleaning,
            place_names: args.place_names.clone().or(config.place_names.map(rel)),
            time_zone: args.time_zone || config.time_zone.unwrap_or(false),
            zones,
            embed,
            embed_raw,
            exiftool,
            max_gap: args.max_gap.or(config.max_gap),
            dry_run: args.dry_run || config.dry_run.unwrap_or(false),
        })
    }
}

/// Maximum size of a service API key file (16 KiB).
const MAX_KEY_BYTES: u64 = 16 * 1024;

/// Reads a UTF-8 regular file up to `limit` bytes without following FIFOs/devices unboundedly.
fn read_text_limited(path: &Path, limit: u64) -> Result<String, String> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() > limit {
        return Err(format!("larger than {limit} bytes"));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!("larger than {limit} bytes"));
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

fn load(path: &Path) -> Result<Config, String> {
    let fail = |e: &dyn std::fmt::Display| format!("configuration {}: {e}", path.display());
    let text = read_text_limited(path, MAX_CONFIG_BYTES).map_err(|e| fail(&e))?;
    toml::from_str(&text).map_err(|e| fail(&e))
}

fn cli_service(url: &str, key_env: &str, devices: Vec<String>) -> ServiceSection {
    ServiceSection {
        url: url.to_string(),
        key_file: None,
        key_env: Some(key_env.to_string()),
        pinned_certificate: None,
        devices,
    }
}

fn service(
    kind: ServiceKind,
    section: ServiceSection,
    rel: &impl Fn(PathBuf) -> PathBuf,
) -> Result<Service, String> {
    let name = kind.name();
    let key = match (section.key_file, section.key_env) {
        (Some(file), None) => {
            let file = rel(file);
            read_text_limited(&file, MAX_KEY_BYTES)
                .map_err(|e| format!("{name} key file {}: {e}", file.display()))?
        }
        (None, Some(var)) => {
            std::env::var(&var).map_err(|_| format!("{name}: the API key is expected in ${var}"))?
        }
        _ => {
            return Err(format!(
                "{name}: give either key_file or key_env (never the key itself)"
            ));
        }
    };
    let key = key.trim().to_string();
    if key.is_empty() {
        return Err(format!("{name}: the API key is empty"));
    }
    if key.bytes().any(|b| b.is_ascii_control()) {
        return Err(format!("{name}: the API key contains control characters"));
    }
    Ok(Service {
        config: ServiceConfig {
            id: name.to_lowercase(),
            kind,
            url: section.url,
            pinned_certificate: section.pinned_certificate,
            devices: section.devices,
        },
        key,
    })
}

fn zone(section: ZoneSection) -> Result<PrivacyZone, String> {
    let center = GeoPoint::new(section.lat, section.lon, None)
        .ok_or("a privacy zone has an invalid centre")?;
    check_radius(section.radius)?;
    let action = match section.stand_in {
        None => ZoneAction::Omit,
        Some([lat, lon]) => {
            let pos =
                GeoPoint::new(lat, lon, None).ok_or("a privacy zone has an invalid stand_in")?;
            if !privacy::is_stand_in(&center, section.radius, &pos) {
                return Err("a privacy zone's stand_in must lie between half the radius and the radius from its centre".into());
            }
            ZoneAction::Replace { pos }
        }
    };
    Ok(PrivacyZone {
        center,
        radius_m: section.radius,
        action,
    })
}

fn check_radius(radius_m: f64) -> Result<(), String> {
    if (privacy::MIN_RADIUS_M..=privacy::MAX_RADIUS_M).contains(&radius_m) {
        Ok(())
    } else {
        Err(format!(
            "the radius must be between {} and {} metres",
            privacy::MIN_RADIUS_M,
            privacy::MAX_RADIUS_M
        ))
    }
}

/// `LAT,LON[,RADIUS]`; the radius in metres, 500 when left out.
fn parse_zone(text: &str) -> Result<PrivacyZone, String> {
    let fail = || format!("expected LAT,LON or LAT,LON,RADIUS (metres), got {text}");
    let numbers: Vec<f64> = text
        .split(',')
        .map(|n| n.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .map_err(|_| fail())?;
    let (lat, lon, radius) = match numbers[..] {
        [lat, lon] => (lat, lon, default_radius()),
        [lat, lon, radius] => (lat, lon, radius),
        _ => return Err(fail()),
    };
    zone(ZoneSection {
        lat,
        lon,
        radius,
        stand_in: None,
    })
}

/// `MAKE|MODEL[|SERIAL][@YYYY-MM-DD]=SECONDS`.
fn parse_camera_shift(text: &str) -> Result<ScopedShift, String> {
    let fail = || format!("expected MAKE|MODEL[|SERIAL][@YYYY-MM-DD]=SECONDS, got {text}");
    let (who, shift) = text.rsplit_once('=').ok_or_else(fail)?;
    let shift_s: i32 = shift.trim().parse().map_err(|_| fail())?;
    let (camera, day) = match who.rsplit_once('@') {
        Some((camera, day)) => (
            camera,
            Some(
                day.trim()
                    .parse::<jiff::civil::Date>()
                    .map_err(|_| fail())?,
            ),
        ),
        None => (who, None),
    };
    let mut parts = camera.split('|');
    let (make, model, serial) = (parts.next(), parts.next(), parts.next());
    if parts.next().is_some() || model.is_none() {
        return Err(fail());
    }
    let camera = CameraId::new(make, model, serial).ok_or_else(fail)?;
    let scope = match day {
        Some(day) => ShiftScope::Day { camera, day },
        None => ShiftScope::Camera { camera },
    };
    Ok(ScopedShift { scope, shift_s })
}

fn parse_offset(text: &str) -> Result<i32, String> {
    clock::parse_utc_offset(text)
        .ok_or_else(|| format!("expected an offset like +01:00 or -05:30, got {text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(paths: &[&str]) -> TagArgs {
        TagArgs {
            paths: paths.iter().map(PathBuf::from).collect(),
            ..TagArgs::default()
        }
    }

    #[test]
    fn the_command_line_wins_over_the_file() {
        let config: Config = toml::from_str(
            r#"
            photos = ["photos"]
            tracks = ["day1.gpx"]
            tz = "+01:00"
            shift = -37
            naming = "darktable"
            stay_radius = 40

            [[camera_shift]]
            make = "FUJIFILM"
            model = "X-T5"
            day = "2026-11-15"
            shift = 3600

            [[privacy_zone]]
            lat = 38.7223
            lon = -9.1393
            radius = 300
            "#,
        )
        .unwrap();
        let mut cli = args(&[]);
        cli.shift = Some(5);
        let job = Job::merge(
            &cli,
            config,
            Some(Path::new("/etc/rapidlocate/config.toml")),
        )
        .unwrap();
        assert_eq!(
            job.paths,
            [PathBuf::from("/etc/rapidlocate/photos")],
            "relative to the file"
        );
        assert_eq!(job.tz, Some(60));
        assert_eq!(job.shifts[0].shift_s, 5);
        assert!(matches!(job.shifts[1].scope, ShiftScope::Day { .. }));
        assert_eq!(job.naming, SidecarNaming::Darktable);
        assert_eq!(job.cleaning.stay_radius_m, 40);
        assert_eq!(job.zones[0].action, ZoneAction::Omit);
    }

    #[test]
    fn keys_only_from_a_file_or_the_environment() {
        let inline: Result<Config, _> =
            toml::from_str("[dawarich]\nurl = \"https://d\"\nkey = \"secret\"\n");
        assert!(inline.is_err(), "unknown field `key`");
        let config: Config =
            toml::from_str("photos = [\"p\"]\n[dawarich]\nurl = \"https://d\"\nkey_env = \"RL_TEST_NO_SUCH_VAR\"\n").unwrap();
        let err = Job::merge(&args(&[]), config, None).unwrap_err();
        assert!(err.contains("$RL_TEST_NO_SUCH_VAR"), "{err}");

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("key"), "abc\n").unwrap();
        let config: Config =
            toml::from_str("photos = [\"p\"]\n[immich]\nurl = \"https://i\"\nkey_file = \"key\"\ndevices = [\"Pixel\"]\n").unwrap();
        let job = Job::merge(&args(&[]), config, Some(&dir.path().join("c.toml"))).unwrap();
        assert_eq!(job.services[0].key, "abc");
        assert_eq!(job.services[0].config.devices, ["Pixel"]);
    }

    #[test]
    fn reads_camera_shifts_and_zones_from_the_command_line() {
        let s = parse_camera_shift("FUJIFILM|X-T5|1234@2026-11-15=-90").unwrap();
        assert_eq!(s.shift_s, -90);
        assert!(
            matches!(&s.scope, ShiftScope::Day { camera, .. } if camera.serial.as_deref() == Some("1234"))
        );
        assert!(matches!(
            parse_camera_shift("Canon|EOS R6=10").unwrap().scope,
            ShiftScope::Camera { .. }
        ));
        assert!(parse_camera_shift("X-T5=10").is_err());
        assert!(parse_zone("38.7,-9.1,5").is_err());
        assert_eq!(parse_zone("38.7,-9.1").unwrap().radius_m, 500.0);
    }

    #[test]
    fn a_stand_in_must_fit_its_zone() {
        let zone = |stand_in| {
            super::zone(ZoneSection {
                lat: 38.7223,
                lon: -9.1393,
                radius: 500.0,
                stand_in: Some(stand_in),
            })
        };
        assert!(zone([38.7223, -9.1393]).is_err(), "the centre itself");
        assert!(matches!(
            zone([38.7253, -9.1393]).unwrap().action,
            ZoneAction::Replace { .. }
        ));
    }

    #[test]
    fn the_example_configuration_is_valid() {
        let example: Config =
            toml::from_str(include_str!("../../../docker/rapidlocate.example.toml")).unwrap();
        assert_eq!(example.photos, [PathBuf::from("/photos")]);
        assert!(example.dawarich.is_some_and(|d| d.key_file.is_some()));
        assert_eq!(
            example.auto_shift,
            Some(true),
            "plain keys stay outside the sections"
        );
        let zones: Vec<_> = example.privacy_zone.into_iter().map(zone).collect();
        assert!(matches!(
            zones[0],
            Ok(PrivacyZone {
                action: ZoneAction::Replace { .. },
                ..
            })
        ));
    }

    #[test]
    fn cli_privacy_zone_merges_with_config_zones_and_debug_redacts_key() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("key"), "super-secret-token\n").unwrap();
        let config: Config = toml::from_str(
            r#"
            photos = ["p"]
            [dawarich]
            url = "https://d.example"
            key_file = "key"
            [[privacy_zone]]
            lat = 52.52
            lon = 13.405
            radius = 500
            "#,
        )
        .unwrap();
        let mut cli = args(&[]);
        cli.privacy_zone
            .push(parse_zone("38.72,-9.14,300").unwrap());
        let job = Job::merge(&cli, config, Some(&dir.path().join("c.toml"))).unwrap();
        assert_eq!(job.zones.len(), 2, "CLI zone must not drop config zones");
        assert_eq!(job.zones[0].radius_m, 300.0);
        assert_eq!(job.zones[1].radius_m, 500.0);
        let debug = format!("{:?}", job.services[0]);
        assert!(
            !debug.contains("super-secret-token"),
            "Debug must redact API key: {debug}"
        );
    }
}
