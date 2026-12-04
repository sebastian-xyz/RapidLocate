//! `rapidlocate watch`: tag photos as they arrive, for a NAS.
//!
//! The folders are looked at every `--interval` seconds rather than through file-system
//! events: on network shares (SMB, NFS) and in many Docker volume setups those events never
//! arrive, and looking is cheap (names, sizes and times only). A file is tagged once it has
//! not changed for `--settle` seconds, so half-copied files are left for later. Photos without
//! a match are tried again every hour for `--retry-hours`: the track often arrives after the
//! photos.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime};

use rapidlocate_core::media;
use rapidlocate_core::tagging::Outcome;
use walkdir::{DirEntry, WalkDir};

use crate::config::{Job, TagArgs};
use crate::job::{self, Prepared};

/// Watch folders and tag new photos as they arrive.
///
/// Takes the same options as `tag` (or a --config file). Prints one JSON report per run on
/// stdout, one line each. Runs until stopped.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(flatten)]
    pub tag: TagArgs,
    /// Seconds between two looks at the folders.
    #[arg(long, value_name = "SECONDS", default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..))]
    pub interval: u64,
    /// Seconds a file must stay unchanged before it is tagged (still being copied).
    #[arg(long, value_name = "SECONDS", default_value_t = 30)]
    pub settle: u64,
    /// Hours to try photos without a match again (once an hour).
    #[arg(long, value_name = "HOURS", default_value_t = 48)]
    pub retry_hours: u64,
    /// Look once, tag what is ready and stop (for cron and tests).
    #[arg(long)]
    pub once: bool,
}

const RETRY_EVERY: Duration = Duration::from_secs(3600);

/// What a file looked like when it was last tagged.
type Stamp = (u64, SystemTime);

struct Retry {
    first: Instant,
    last: Instant,
}

pub fn run(args: &Args) -> ExitCode {
    let prepared = Job::resolve(&args.tag).and_then(|job| Ok((Prepared::new(&job)?, job)));
    let (prepared, job) = match prepared {
        Ok(p) => p,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let settle = Duration::from_secs(args.settle);
    let retry_for = Duration::from_secs(args.retry_hours.saturating_mul(3600));
    let mut done: HashMap<PathBuf, Stamp> = HashMap::new();
    let mut retries: HashMap<PathBuf, Retry> = HashMap::new();
    eprintln!(
        "watching {} folder(s) every {} s",
        job.paths.len(),
        args.interval
    );
    loop {
        let now = Instant::now();
        let files = list(&job.paths, job.recursive);
        let present: HashSet<&Path> = files.iter().map(|(p, _)| p.as_path()).collect();
        // Drop entries for files that were removed or renamed so memory stays bounded and
        // deleted files are never retried.
        done.retain(|path, _| present.contains(path.as_path()));
        retries.retain(|path, r| {
            present.contains(path.as_path()) && now.duration_since(r.first) < retry_for
        });
        let mut batch: Vec<PathBuf> = files
            .iter()
            .filter(|(path, stamp)| done.get(path) != Some(stamp) && settled(stamp.1, settle))
            .map(|(path, _)| path.clone())
            .collect();
        let in_batch: HashSet<PathBuf> = batch.iter().cloned().collect();
        let due: Vec<PathBuf> = retries
            .iter()
            .filter(|(path, r)| {
                now.duration_since(r.last) >= RETRY_EVERY && !in_batch.contains(*path)
            })
            .map(|(path, _)| path.clone())
            .collect();
        batch.extend(due);
        batch.sort();
        let mut had_error = false;
        if !batch.is_empty() {
            match job::run(&job, &prepared, &batch) {
                Ok(report) => {
                    for r in &report.photos {
                        if matches!(r.outcome, Outcome::Unmatched { .. }) {
                            let retry = retries.entry(r.path.clone()).or_insert(Retry {
                                first: now,
                                last: now,
                            });
                            retry.last = now;
                        } else {
                            retries.remove(&r.path);
                        }
                    }
                    // Unreadable/missing files in `report.failures` must not trigger a tight
                    // retry loop every `--interval` tick.
                    for failure in &report.failures {
                        retries.remove(&failure.path);
                    }
                    if report.failed() {
                        had_error = true;
                    }
                    // As they are now: writing into the file changes it.
                    for path in &batch {
                        if let Some(stamp) = stamp(path) {
                            done.insert(path.clone(), stamp);
                        }
                    }
                    eprintln!("{}", report.describe());
                    match serde_json::to_string(&report) {
                        Ok(line) => println!("{line}"),
                        Err(err) => {
                            had_error = true;
                            eprintln!("error: {err}");
                        }
                    }
                }
                // Tracks or services not readable now: the same files come up next time.
                Err(err) => {
                    had_error = true;
                    eprintln!("error: {err}");
                }
            }
        }
        if args.once {
            return if had_error {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
        std::thread::sleep(Duration::from_secs(args.interval));
    }
}

/// Photos below `roots` with their size and time; no EXIF is read. Hidden folders (`.name`)
/// are skipped, matching `scan_folder`.
fn list(roots: &[PathBuf], recursive: bool) -> Vec<(PathBuf, Stamp)> {
    let mut out = Vec::new();
    for root in roots {
        let walk = WalkDir::new(root)
            .follow_links(false)
            .max_depth(if recursive { usize::MAX } else { 1 })
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !is_hidden(e));
        for entry in walk {
            let entry = match entry {
                Ok(e) => e,
                Err(err) => {
                    eprintln!("warning: {err}");
                    continue;
                }
            };
            let path = entry.path();
            if entry.file_type().is_file()
                && media::media_kind(path).is_some()
                && let Ok(meta) = entry.metadata()
                && let Ok(modified) = meta.modified()
            {
                out.push((path.to_path_buf(), (meta.len(), modified)));
            }
        }
    }
    out
}

fn is_hidden(entry: &DirEntry) -> bool {
    entry.file_name().as_encoded_bytes().starts_with(b".")
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

fn settled(modified: SystemTime, settle: Duration) -> bool {
    modified.elapsed().is_ok_and(|age| age >= settle)
}
