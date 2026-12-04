//! One tagging run, shared by `tag` and `watch`: the track from files, photo folders and
//! online services, then matching and writing.

use std::collections::BTreeMap;
use std::path::PathBuf;

use rapidlocate_core::clock::{ClockShifts, ScopedShift, ShiftScope};
use rapidlocate_core::embed::{Embedder, Exiftool};
use rapidlocate_core::geonames::Gazetteer;
use rapidlocate_core::matching::MatchSettings;
use rapidlocate_core::model::{Confidence, SourceId, SourceKind, TrackPoint};
use rapidlocate_core::processing::{self, ProcessingStats};
use rapidlocate_core::scan::{self, ScanFailure, ScanOptions};
use rapidlocate_core::services::{self, Connection};
use rapidlocate_core::shift_suggest::{self, ShiftSuggestion};
use rapidlocate_core::tagging::{self, Enrich, TagContext, TagOptions, TagResult, TagSummary};
use rapidlocate_core::track_io;
use serde::Serialize;

use crate::config::Job;

/// What is loaded once and kept across runs of `watch`.
pub struct Prepared {
    embedder: Option<Embedder>,
    gazetteer: Option<Gazetteer>,
}

impl Prepared {
    pub fn new(job: &Job) -> Result<Self, String> {
        // ExifTool only for what the built-in writer does not take: one named must work, one
        // looked for may be missing.
        let embedder = if job.embed {
            let exiftool = match &job.exiftool {
                Some(path) => Some(Exiftool::at(path).map_err(|e| format!("--exiftool: {e}"))?),
                None => Exiftool::find(None),
            };
            Some(Embedder {
                raw: job.embed_raw,
                exiftool,
            })
        } else {
            None
        };
        let gazetteer = match &job.place_names {
            Some(dir) => Some(Gazetteer::load(dir).map_err(|e| format!("place names: {e}"))?),
            None => None,
        };
        Ok(Prepared {
            embedder,
            gazetteer,
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub dry_run: bool,
    /// With --auto-shift: what was found, and the shift used in the end.
    pub suggestion: Option<ShiftSuggestion>,
    /// The shift for all photos (cameras with their own are in the configuration).
    pub shift_s: i32,
    /// What cleaning the track changed.
    pub processing: ProcessingStats,
    pub summary: TagSummary,
    pub photos: Vec<TagResult>,
    /// Files, folders and track sources that could not be read.
    pub failures: Vec<ScanFailure>,
}

impl Report {
    /// Failed photos or unreadable files.
    pub fn failed(&self) -> bool {
        self.summary.failed > 0 || !self.failures.is_empty()
    }

    /// One line for people, on stderr.
    pub fn describe(&self) -> String {
        let s = &self.summary;
        format!(
            "{}{} tagged ({} also in the file), {} kept their position, {} without match, {} in a privacy zone, {} failed",
            if self.dry_run { "dry run: " } else { "" },
            s.tagged,
            s.embedded,
            s.kept_existing,
            s.unmatched,
            s.withheld,
            s.failed
        )
    }
}

/// Tags the photos in `paths` (files or folders) with the track the job describes.
pub fn run(job: &Job, prepared: &Prepared, paths: &[PathBuf]) -> Result<Report, String> {
    let scan_options = ScanOptions {
        recursive: job.recursive,
    };
    let scanned = scan::scan_paths(paths, scan_options);
    let mut sources: Vec<SourceKind> = job
        .tracks
        .iter()
        .cloned()
        .map(track_io::file_source)
        .chain(
            job.photo_folders
                .iter()
                .map(|path| SourceKind::PhotoFolder { path: path.clone() }),
        )
        .collect();
    let mut raw = track_io::read_all(&sources, scan_options).map_err(|e| e.to_string())?;
    if !job.services.is_empty()
        && let Some(range) = services::photo_time_range(&scanned.photos)
    {
        for service in &job.services {
            let id = SourceId(u16::try_from(sources.len()).map_err(|_| "too many track sources")?);
            raw.extend(fetch(service, range, id)?);
            sources.push(SourceKind::Service {
                id: service.config.id.clone(),
                service: service.config.kind,
                label: service.config.kind.name().to_string(),
            });
        }
    }
    let built = processing::build(&raw, &job.cleaning, &[]);

    let mut shifts = job.shifts.clone();
    let suggestion = job
        .auto_shift
        .then(|| {
            let phone_times = track_io::photo_times(&raw, &sources);
            shift_suggest::suggest_for_photos(
                &scanned.photos,
                &ShiftScope::All,
                &phone_times,
                &corrections(job, &shifts),
                None,
            )
        })
        .flatten();
    match suggestion {
        Some(s) if s.confidence == Confidence::High => {
            eprintln!(
                "camera clock shift found: {} s from {} photo pairs",
                s.shift_s, s.pairs
            );
            // `suggest_for_photos` returns the total shift from raw camera times (not a delta).
            if let Some(all) = shifts
                .iter_mut()
                .find(|entry| entry.scope == ShiftScope::All)
            {
                all.shift_s = s.shift_s;
            } else {
                shifts.push(ScopedShift {
                    scope: ShiftScope::All,
                    shift_s: s.shift_s,
                });
            }
        }
        Some(s) => eprintln!(
            "camera clock shift unclear ({} s from {} pairs, {:?}), not used",
            s.shift_s, s.pairs, s.confidence
        ),
        None if job.auto_shift => eprintln!("no camera clock shift found: too few photo pairs"),
        None => {}
    }
    let corrections = corrections(job, &shifts);
    let mut settings = MatchSettings::default();
    if let Some(max_gap) = job.max_gap {
        settings.max_gap_s = max_gap;
    }
    let ctx = TagContext {
        track: &built.track,
        corrections: &corrections,
        settings: &settings,
        overrides: &BTreeMap::new(),
        enrich: Enrich {
            places: prepared.gazetteer.as_ref(),
            time_zone: job.time_zone,
        },
        zones: &job.zones,
    };
    let options = TagOptions {
        embed: prepared.embedder.as_ref(),
        overwrite: job.overwrite,
        naming: job.naming,
        dry_run: job.dry_run,
    };
    let photos = tagging::tag_photos(&scanned.photos, &ctx, &options);
    Ok(Report {
        dry_run: job.dry_run,
        suggestion,
        shift_s: shifts
            .iter()
            .find(|s| s.scope == ShiftScope::All)
            .map_or(0, |s| s.shift_s),
        processing: built.stats,
        summary: TagSummary::of(&photos),
        photos,
        failures: scanned.failures,
    })
}

/// The camera clock corrections: the shifts, each with the zone the cameras were set to.
fn corrections(job: &Job, shifts: &[ScopedShift]) -> Vec<rapidlocate_core::clock::ClockCorrection> {
    let mut corrections = ClockShifts::from_entries(shifts.iter().cloned()).corrections();
    for c in &mut corrections {
        c.utc_offset_minutes = job.tz;
    }
    corrections
}

/// The points of one service for `range`.
fn fetch(
    service: &crate::config::Service,
    range: (jiff::Timestamp, jiff::Timestamp),
    id: SourceId,
) -> Result<Vec<TrackPoint>, String> {
    let name = service.config.kind.name();
    let connection = Connection::new(&service.config).map_err(|e| format!("{name}: {e}"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime
        .block_on(services::fetch_points(
            &connection,
            &service.config,
            &service.key,
            range,
            id,
        ))
        .map_err(|e| format!("{name}: {e}"))
}
