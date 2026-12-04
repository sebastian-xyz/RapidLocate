//! Logging with `log` + `fern`, as in RapidRAW: to stderr and to `rapidlocate.log` in the app
//! log folder. Log messages never contain coordinates.

use std::fs;
use std::path::PathBuf;

/// Start over when the log grows beyond this, so it never fills the disk.
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

pub fn init(dir: Option<PathBuf>) {
    let level = if cfg!(debug_assertions) {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    };
    let mut dispatch = fern::Dispatch::new()
        .format(|out, message, record| {
            out.finish(format_args!(
                "{} {:<5} {}: {}",
                jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ"),
                record.level(),
                record.target(),
                message
            ));
        })
        .level(log::LevelFilter::Warn)
        .level_for("rapidlocate_app_lib", level)
        .level_for("rapidlocate_core", level)
        .chain(std::io::stderr());
    if let Some(file) = dir.and_then(|d| log_file(&d)) {
        dispatch = dispatch.chain(file);
    }
    if let Err(err) = dispatch.apply() {
        eprintln!("logging unavailable: {err}");
    }
}

fn log_file(dir: &std::path::Path) -> Option<fs::File> {
    fs::create_dir_all(dir).ok()?;
    let path = dir.join("rapidlocate.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let _ = fs::remove_file(&path);
    }
    fern::log_file(&path).ok()
}
