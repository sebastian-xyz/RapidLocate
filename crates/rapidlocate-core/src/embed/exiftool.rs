//! ExifTool, for the files the built-in writer does not take: other raw formats (Olympus,
//! Panasonic, Pentax, Fujifilm and more) and files laid out in a way it does not write.
//!
//! ExifTool runs without a shell, with its own configuration files switched off and a time
//! limit; what it wrote is read back and checked. Undo puts back the GPS tags it replaced.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use ts_rs::TS;

use super::{EmbedEntry, EmbedFailure, GpsTags, Restored, file_sha256, same_place};
use crate::error::CoreError;
use crate::fsutil;
use crate::media::{self, MediaKind};
use crate::model::{GeoPoint, PhotoId};
use crate::xmp;

/// Formats ExifTool writes for RapidLocate, lower case: those other programs read positions
/// from, as with the built-in writer …
const PLAIN_EXTENSIONS: [&str; 8] = ["jpg", "jpeg", "heic", "heif", "hif", "dng", "tif", "tiff"];
/// … and, when the user allows it, the raw formats RapidLocate reads that ExifTool writes.
const RAW_EXTENSIONS: [&str; 21] = [
    "arw", "cr2", "cr3", "crw", "erf", "fff", "iiq", "mef", "mos", "mrw", "nef", "nrw", "orf",
    "pef", "raf", "raw", "rw2", "rwl", "sr2", "srw", "x3f",
];
/// Oldest ExifTool accepted: 12.38 fixes CVE-2021-22204 (12.24) and CVE-2022-23935 (12.38).
const MIN_VERSION: (u32, u32) = (12, 38);
/// One call may take this long (network drives, large DNGs) before it is stopped.
const TIMEOUT: Duration = Duration::from_secs(60);
/// Cap on stdout/stderr read from ExifTool, preventing OOM on huge binary tags.
const MAX_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;

/// A found and working ExifTool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Exiftool {
    pub path: PathBuf,
    pub version: String,
}

impl Exiftool {
    /// `configured` if given, else the first ExifTool on the `PATH` or in the usual places.
    pub fn find(configured: Option<&Path>) -> Option<Self> {
        if let Some(path) = configured {
            return Self::at(path).ok();
        }
        candidates().into_iter().find_map(|p| Self::at(&p).ok())
    }

    /// The ExifTool at `path`, if it runs and is new enough.
    pub fn at(path: &Path) -> Result<Self, CoreError> {
        let out = run(path, &[OsString::from("-ver")])?;
        let version = out.trim().to_string();
        let parsed = parse_version(&version)
            .ok_or_else(|| tool_failed(format!("unexpected version {version:?}")))?;
        if parsed < MIN_VERSION {
            return Err(tool_failed(format!(
                "version {version} is older than {}.{:02}",
                MIN_VERSION.0, MIN_VERSION.1
            )));
        }
        Ok(Exiftool {
            path: path.to_path_buf(),
            version,
        })
    }

    /// Writes `pos` into `file`. All other GPS tags go – the fix time, speed and precision
    /// belong to the old position – but for the camera direction unless `pos` is a privacy
    /// zone's stand-in, as in sidecars ([`xmp::DIRECTION_PROPERTIES`]). For a stand-in, any
    /// embedded XMP GPS tags are also cleared so the real position cannot leak there.
    pub fn write_position(
        &self,
        file: &Path,
        pos: &GeoPoint,
        stand_in: bool,
    ) -> Result<(), CoreError> {
        let mut args = writing_args();
        args.push("-GPS:all=".into());
        if stand_in {
            args.push("-XMP:GPS*=".into());
        } else {
            args.extend(["-tagsFromFile", "@"].map(OsString::from));
            args.extend(
                xmp::DIRECTION_PROPERTIES.map(|name| OsString::from(format!("-GPS:{name}"))),
            );
        }
        args.extend(position_args(pos));
        self.run_on(file, args)
    }

    /// The GPS tags in `file`, as ExifTool names and stores them (`-n`, binary as base64).
    /// When `include_xmp` is true, embedded XMP GPS tags are captured as well so undo restores
    /// what a privacy-zone stand-in cleared.
    fn read_gps_tags(&self, file: &Path, include_xmp: bool) -> Result<GpsTags, CoreError> {
        let mut args = ["-j", "-n", "-b", "-G1", "-GPS:all"]
            .map(OsString::from)
            .to_vec();
        if include_xmp {
            args.push("-XMP:GPS*".into());
        }
        args.push("--".into());
        args.push(absolute(file)?.into_os_string());
        let out = run(&self.path, &args)?;
        let mut objects: Vec<GpsTags> = serde_json::from_str(&out)
            .map_err(|e| tool_failed(format!("unexpected answer: {e}")))?;
        let mut tags = objects.pop().unwrap_or_default();
        tags.remove("SourceFile");
        Ok(tags)
    }

    /// Replaces all GPS tags in `file` with `tags` (none if empty).
    fn write_gps_tags(&self, file: &Path, tags: &GpsTags) -> Result<(), CoreError> {
        let mut args = writing_args();
        args.push("-GPS:all=".into());
        // Kept until ExifTool has run. "*" applies the tags to the file named below.
        let mut json = None;
        if !tags.is_empty() {
            let mut object = tags.clone();
            object.insert("SourceFile".into(), "*".into());
            let io = |e| CoreError::from_io(file, e);
            let mut tmp = tempfile::Builder::new()
                .prefix("rapidlocate-gps-")
                .suffix(".json")
                .tempfile()
                .map_err(io)?;
            serde_json::to_writer(&mut tmp, &[object])
                .map_err(|e| tool_failed(format!("cannot pass the tags: {e}")))?;
            tmp.flush().map_err(io)?;
            let mut arg = OsString::from("-j=");
            arg.push(tmp.path());
            args.push(arg);
            json = Some(tmp);
        }
        let done = self.run_on(file, args);
        drop(json);
        done
    }

    /// Runs ExifTool with `args` on `file`. After `--` nothing is read as an option; the path is
    /// resolved through [`fsutil::writable_photo`] (following symlinks, refusing read-only,
    /// non-regular and hard-linked files) and made absolute. ExifTool replaces the file with a
    /// new one, so its extended attributes (Finder tags), owner and group are put back
    /// afterwards.
    fn run_on(&self, file: &Path, mut args: Vec<OsString>) -> Result<(), CoreError> {
        let target = fsutil::writable_photo(file)?;
        let kept = fsutil::Kept::of(&target);
        args.push("--".into());
        args.push(absolute(&target)?.into_os_string());
        run(&self.path, &args)?;
        if let Ok(written) = std::fs::File::open(&target) {
            kept.apply(&written);
        }
        Ok(())
    }
}

/// Rewrite in place (ExifTool writes a temporary file and renames it), raw values, quiet.
fn writing_args() -> Vec<OsString> {
    ["-overwrite_original", "-n", "-q", "-q"]
        .map(OsString::from)
        .to_vec()
}

/// Latitude, longitude and, if known, altitude of `p`, as ExifTool assignments.
fn position_args(p: &GeoPoint) -> Vec<OsString> {
    let tag = |name: &str, value: String| OsString::from(format!("-GPS:{name}={value}"));
    let hemisphere =
        |negative: bool, yes: &str, no: &str| (if negative { yes } else { no }).to_string();
    let mut args = vec![
        tag("GPSLatitude", format!("{:.8}", p.lat.abs())),
        tag("GPSLatitudeRef", hemisphere(p.lat < 0.0, "S", "N")),
        tag("GPSLongitude", format!("{:.8}", p.lon.abs())),
        tag("GPSLongitudeRef", hemisphere(p.lon < 0.0, "W", "E")),
    ];
    if let Some(ele) = p.ele {
        args.push(tag("GPSAltitude", format!("{:.2}", ele.abs())));
        args.push(tag("GPSAltitudeRef", hemisphere(ele < 0.0, "1", "0")));
    }
    args
}

/// Whether ExifTool writes positions into `file` (by extension); raw files only with `raw`.
pub fn takes(file: &Path, raw: bool) -> bool {
    file.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|e| {
            PLAIN_EXTENSIONS.contains(&e.as_str()) || raw && RAW_EXTENSIONS.contains(&e.as_str())
        })
}

/// Writes `pos` into `file` and checks it by reading it back; if it does not read back, the
/// earlier GPS tags are put back at once. `stand_in` as in [`Exiftool::write_position`].
/// `before_writing` gets the entry (without the hash) before anything is written, for the
/// journal's notes; if it fails, nothing is written.
pub fn embed(
    tool: &Exiftool,
    photo: &PhotoId,
    file: &Path,
    pos: &GeoPoint,
    stand_in: bool,
    before_writing: &dyn Fn(&EmbedEntry) -> Result<(), CoreError>,
) -> Result<EmbedEntry, EmbedFailure> {
    let is_raw = raw(file);
    let before = match media::read_metadata(file) {
        Ok(m) => m.gps,
        Err(CoreError::UnreadableMetadata { .. }) if is_raw => None,
        Err(e) => return Err(e.into()),
    };
    // Asking ExifTool costs a process; most files to tag have no GPS tags at all. For raw
    // formats (whose GPS RapidLocate's reader may not see) or privacy-zone stand-ins (where
    // embedded XMP GPS tags are also cleared), read existing tags through ExifTool.
    let gps_before = if stand_in || is_raw || before.is_some() || media::has_gps_tags(file) {
        tool.read_gps_tags(file, stand_in)?
    } else {
        GpsTags::new()
    };
    // Raw formats whose GPS block RapidLocate's reader does not see: as ExifTool reads it.
    let before = before.or_else(|| is_raw.then(|| position(&gps_before)).flatten());
    let mut entry = EmbedEntry {
        photo: photo.clone(),
        file: file.to_path_buf(),
        before,
        gps_before,
        written: Some(*pos),
        after_sha256: None,
        patch: None,
    };
    before_writing(&entry)?;
    // ExifTool replaces the file only once it has written it completely: on an error the
    // file is as it was.
    tool.write_position(file, pos, stand_in)?;
    let now = position_in(tool, file).ok().flatten();
    if now.is_some_and(|w| same_place(&w, pos)) {
        match file_sha256(file) {
            Ok(hash) => {
                entry.after_sha256 = Some(hash);
                return Ok(entry);
            }
            Err(error) => {
                return Err(EmbedFailure {
                    error,
                    entry: Some(Box::new(entry)),
                });
            }
        }
    }
    // Never include coordinates or full paths in error details that reach logs or IPC.
    let error = tool_failed("written position did not read back".into());
    match tool.write_gps_tags(file, &entry.gps_before) {
        Ok(()) => Err(EmbedFailure { error, entry: None }),
        Err(_) => {
            entry.after_sha256 = file_sha256(file).ok();
            Err(EmbedFailure {
                error,
                entry: Some(Box::new(entry)),
            })
        }
    }
}

/// Puts back what `entry` replaced, if the file is still as written.
pub fn restore(tool: &Exiftool, entry: &EmbedEntry) -> Result<Restored, CoreError> {
    match &entry.after_sha256 {
        Some(hash) if file_sha256(&entry.file)? != *hash => return Ok(Restored::ChangedSince),
        Some(_) => {}
        // Noted before writing by a run cut short: the file is ours if it holds the position
        // that was to be written.
        None => {
            let now = position_in(tool, &entry.file)?;
            let holds = |p: Option<&GeoPoint>| match (now.as_ref(), p) {
                (Some(a), Some(b)) => same_place(a, b),
                (None, None) => true,
                _ => false,
            };
            if !holds(entry.written.as_ref()) {
                return Ok(if holds(entry.before.as_ref()) {
                    Restored::NeverWritten
                } else {
                    Restored::ChangedSince
                });
            }
        }
    }
    tool.write_gps_tags(&entry.file, &entry.gps_before)?;
    Ok(Restored::Done)
}

fn raw(file: &Path) -> bool {
    matches!(media::media_kind(file), Some(MediaKind::Raw))
}

/// The position in `file` as RapidLocate reads it. Raw formats whose GPS block RapidLocate's
/// reader does not see (Fujifilm RAF, for one) are read by ExifTool instead – the program that
/// wrote it – so writing them is still checked and a run cut short can still be undone.
fn position_in(tool: &Exiftool, file: &Path) -> Result<Option<GeoPoint>, CoreError> {
    let is_raw = raw(file);
    let read = match media::read_metadata(file) {
        Ok(m) => m.gps,
        Err(CoreError::UnreadableMetadata { .. }) if is_raw => None,
        Err(e) => return Err(e),
    };
    if read.is_some() || !is_raw {
        return Ok(read);
    }
    Ok(position(&tool.read_gps_tags(file, false)?))
}

/// Latitude, longitude and altitude from GPS tags as ExifTool gives them (`-n`).
fn position(tags: &GpsTags) -> Option<GeoPoint> {
    let number = |key: &str| tags.get(key).and_then(serde_json::Value::as_f64);
    let negative = |key: &str, yes: &str| tags.get(key).and_then(|v| v.as_str()) == Some(yes);
    let signed = |v: f64, neg: bool| if neg { -v.abs() } else { v.abs() };
    let lat = signed(
        number("GPS:GPSLatitude")?,
        negative("GPS:GPSLatitudeRef", "S"),
    );
    let lon = signed(
        number("GPS:GPSLongitude")?,
        negative("GPS:GPSLongitudeRef", "W"),
    );
    let below = number("GPS:GPSAltitudeRef") == Some(1.0);
    let ele = number("GPS:GPSAltitude").map(|a| signed(a, below));
    GeoPoint::new(lat, lon, ele)
}

/// Parses an ExifTool version such as `"12.76"` strictly as `(major, minor)`.
fn parse_version(text: &str) -> Option<(u32, u32)> {
    let (major, minor) = text.split_once('.')?;
    if major.is_empty()
        || minor.is_empty()
        || !major.bytes().all(|b| b.is_ascii_digit())
        || !minor.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Runs ExifTool with `args` after `-config ""` (no user configuration: it is Perl code),
/// without a shell, with a minimal allowlisted environment (never passing API keys or Perl
/// hooks), draining stdout/stderr concurrently with a byte cap within [`TIMEOUT`].
fn run(tool: &Path, args: &[OsString]) -> Result<String, CoreError> {
    let mut cmd = Command::new(tool);
    cmd.arg("-config")
        .arg("")
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in [
        "PATH",
        "HOME",
        "TMPDIR",
        "TEMP",
        "TMP",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "SystemRoot",
        "SYSTEMROOT",
        "WINDIR",
    ] {
        if let Some(val) = std::env::var_os(var) {
            cmd.env(var, val);
        }
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| tool_failed(format!("cannot start {}: {e}", tool.display())))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let read_pipe = |pipe: Option<std::process::ChildStdout>| {
        std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            if let Some(p) = pipe {
                p.take(MAX_OUTPUT_BYTES + 1).read_to_end(&mut buf)?;
            }
            Ok(buf)
        })
    };
    let read_err = |pipe: Option<std::process::ChildStderr>| {
        std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            if let Some(p) = pipe {
                p.take(MAX_OUTPUT_BYTES + 1).read_to_end(&mut buf)?;
            }
            Ok(buf)
        })
    };
    let out_thread = read_pipe(stdout);
    let err_thread = read_err(stderr);

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(tool_failed(format!(
                    "no answer within {} s",
                    TIMEOUT.as_secs()
                )));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(tool_failed(e.to_string()));
            }
        }
    };
    let out_bytes = out_thread
        .join()
        .map_err(|_| tool_failed("stdout reader panicked".into()))?
        .map_err(|e| tool_failed(e.to_string()))?;
    let err_bytes = err_thread
        .join()
        .map_err(|_| tool_failed("stderr reader panicked".into()))?
        .map_err(|e| tool_failed(e.to_string()))?;
    if out_bytes.len() as u64 > MAX_OUTPUT_BYTES || err_bytes.len() as u64 > MAX_OUTPUT_BYTES {
        return Err(tool_failed("output exceeded size limit".into()));
    }
    if !status.success() {
        let detail = String::from_utf8_lossy(&err_bytes);
        return Err(tool_failed(detail.trim().chars().take(500).collect()));
    }
    Ok(String::from_utf8_lossy(&out_bytes).into_owned())
}

fn tool_failed(detail: String) -> CoreError {
    CoreError::ToolFailed {
        tool: "ExifTool",
        detail,
    }
}

/// An absolute path, so a file name can never be taken for an option.
fn absolute(path: &Path) -> Result<PathBuf, CoreError> {
    std::path::absolute(path).map_err(|e| CoreError::from_io(path, e))
}

/// Where ExifTool usually is: each `PATH` entry, then the common install places.
fn candidates() -> Vec<PathBuf> {
    let name = if cfg!(windows) {
        "exiftool.exe"
    } else {
        "exiftool"
    };
    let mut out: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .filter(|d| d.is_absolute())
                .map(|d| d.join(name))
                .collect()
        })
        .unwrap_or_default();
    let usual: &[&str] = if cfg!(windows) {
        &[
            r"C:\Program Files\ExifTool\exiftool.exe",
            r"C:\Windows\exiftool.exe",
        ]
    } else {
        &[
            "/opt/homebrew/bin/exiftool",
            "/usr/local/bin/exiftool",
            "/usr/bin/exiftool",
        ]
    };
    out.extend(usual.iter().map(PathBuf::from));
    out.retain(|p| p.is_file());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_files_only_when_allowed() {
        for name in ["a.JPG", "b.jpeg", "c.heic", "d.DNG", "e.tif", "f.tiff"] {
            assert!(takes(Path::new(name), false), "{name}");
        }
        for name in [
            "a.RAF", "b.cr3", "c.ARW", "d.nef", "e.ORF", "f.rw2", "g.pef",
        ] {
            assert!(!takes(Path::new(name), false), "{name}");
            assert!(takes(Path::new(name), true), "{name}");
        }
        // Raw formats ExifTool cannot write, and files that are no photos.
        for name in ["a.kdc", "b.dcr", "c.3fr", "e.xmp", "noext"] {
            assert!(!takes(Path::new(name), true), "{name}");
        }
    }

    #[test]
    fn positions_from_exiftool_tags() {
        let tags: GpsTags = serde_json::from_str(
            r#"{"GPS:GPSLatitude":33.8568,"GPS:GPSLatitudeRef":"S","GPS:GPSLongitude":151.2153,
                "GPS:GPSLongitudeRef":"E","GPS:GPSAltitude":4.5,"GPS:GPSAltitudeRef":1}"#,
        )
        .unwrap();
        let p = position(&tags).unwrap();
        assert_eq!((p.lat, p.lon, p.ele), (-33.8568, 151.2153, Some(-4.5)));

        // Already-signed numeric values must not be double-negated.
        let signed_tags: GpsTags = serde_json::from_str(
            r#"{"GPS:GPSLatitude":-33.8568,"GPS:GPSLatitudeRef":"S","GPS:GPSLongitude":-70.6693,
                "GPS:GPSLongitudeRef":"W","GPS:GPSAltitude":-4.5,"GPS:GPSAltitudeRef":1}"#,
        )
        .unwrap();
        let p2 = position(&signed_tags).unwrap();
        assert_eq!((p2.lat, p2.lon, p2.ele), (-33.8568, -70.6693, Some(-4.5)));

        assert_eq!(position(&GpsTags::new()), None);
        let version_only: GpsTags =
            serde_json::from_str(r#"{"GPS:GPSVersionID":"2 3 0 0"}"#).unwrap();
        assert_eq!(position(&version_only), None);
    }

    #[test]
    fn a_missing_tool_is_reported_not_run() {
        let err = Exiftool::at(Path::new("/nonexistent/exiftool")).unwrap_err();
        assert_eq!(err.code(), crate::ErrorCode::ToolFailed);
    }
}
