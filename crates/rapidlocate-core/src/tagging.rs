//! Step 3, "apply": decide each photo's position and write it to its sidecar. Shared by the
//! CLI command `tag` and the app.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;
use serde::Serialize;
use ts_rs::TS;

use crate::clock::{self, ClockCorrection};
use crate::embed::{EmbedEntry, Embedder};
use crate::error::{CoreError, ErrorPayload};
use crate::geonames::{Gazetteer, PlaceName};
use crate::journal::{JournalEntry, PendingRun};
use crate::matching::{self, MatchSettings, NoMatch};
use crate::model::{
    Assignment, Confidence, GeoPoint, Origin, Photo, PhotoId, PrivacyZone, ZoneAction,
};
use crate::privacy;
use crate::sidecar::{self, SidecarChange, SidecarNaming};
use crate::timezone;
use crate::track::Track;
use crate::xmp::Extras;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TagOptions<'a> {
    /// Replace positions that photos or their sidecars already have.
    pub overwrite: bool,
    pub naming: SidecarNaming,
    /// Decide everything, write nothing.
    pub dry_run: bool,
    /// Also write into the image files this way.
    pub embed: Option<&'a Embedder>,
}

/// What happened to one photo.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase")]
#[ts(export)]
pub enum Outcome {
    /// Position written to `sidecar` (or would be, in a dry run).
    Tagged {
        assignment: Assignment,
        sidecar: PathBuf,
        /// Place names written with it, if asked for and known.
        place: Option<Box<PlaceName>>,
        /// Capture time written with the zone of the place, if asked for.
        taken: Option<String>,
        /// Taken in a privacy zone: `assignment` holds the zone's stand-in, not the real
        /// position.
        private: bool,
        /// Also written into the image file (or would be, in a dry run).
        embedded: bool,
    },
    /// Taken in a privacy zone that writes no position.
    Withheld,
    /// The photo or its sidecar already had a position, which was left alone.
    KeptExisting {
        pos: GeoPoint,
    },
    Unmatched {
        reason: NoMatch,
    },
    Failed {
        error: ErrorPayload,
    },
    /// The run was cancelled before this photo.
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct TagResult {
    pub photo: PhotoId,
    pub path: PathBuf,
    #[serde(flatten)]
    #[ts(flatten)]
    pub outcome: Outcome,
    /// What was written, for undo. Not sent anywhere: it holds whole sidecars.
    #[serde(skip)]
    #[ts(skip)]
    pub journal: Option<JournalEntry>,
    /// The position written into the image file, for undo.
    #[serde(skip)]
    #[ts(skip)]
    pub embedded: Option<EmbedEntry>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TagSummary {
    pub tagged: u32,
    pub kept_existing: u32,
    pub unmatched: u32,
    pub failed: u32,
    pub cancelled: u32,
    /// Of `tagged`: those given a privacy zone's stand-in.
    pub private: u32,
    /// Of `tagged`: those also written into the image file.
    pub embedded: u32,
    pub withheld: u32,
}

impl TagSummary {
    pub fn of(results: &[TagResult]) -> Self {
        let mut s = TagSummary::default();
        for r in results {
            let counter = match r.outcome {
                Outcome::Tagged {
                    private, embedded, ..
                } => {
                    s.private += u32::from(private);
                    s.embedded += u32::from(embedded);
                    &mut s.tagged
                }
                Outcome::Withheld => &mut s.withheld,
                Outcome::KeptExisting { .. } => &mut s.kept_existing,
                Outcome::Unmatched { .. } => &mut s.unmatched,
                Outcome::Failed { .. } => &mut s.failed,
                Outcome::Cancelled => &mut s.cancelled,
            };
            *counter += 1;
        }
        s
    }
}

/// Everything that decides a position besides the photo itself.
#[derive(Debug, Clone, Copy)]
pub struct TagContext<'a> {
    pub track: &'a Track,
    pub corrections: &'a [ClockCorrection],
    pub settings: &'a MatchSettings,
    /// Positions set by hand; they win over everything else.
    pub overrides: &'a BTreeMap<PhotoId, Assignment>,
    /// What is written besides the position.
    pub enrich: Enrich<'a>,
    /// Where no real position is written.
    pub zones: &'a [PrivacyZone],
}

/// What is written besides the position.
#[derive(Debug, Clone, Copy, Default)]
pub struct Enrich<'a> {
    /// Place names (city, region, country, neighbourhood) from GeoNames.
    pub places: Option<&'a Gazetteer>,
    /// The capture time with the zone of the place, where the photo has no zone of its own or
    /// its clock was corrected.
    pub time_zone: bool,
}

impl Enrich<'_> {
    fn place(&self, pos: &GeoPoint) -> Option<PlaceName> {
        self.places?.name_at(pos)
    }

    fn taken(&self, photo: &Photo, ctx: &TagContext, pos: &GeoPoint) -> Option<String> {
        if !self.time_zone {
            return None;
        }
        let shifted = photo.metadata.captured_local.is_some_and(|local| {
            clock::correction_for(ctx.corrections, photo.metadata.camera.as_ref())
                .is_some_and(|c| c.per_day.get(&local.date()).copied().unwrap_or(c.shift_s) != 0)
        });
        if photo.metadata.utc_offset_minutes.is_some() && !shifted {
            return None; // the photo's own time is right as it is
        }
        let utc = clock::capture_utc(
            &photo.metadata,
            ctx.corrections,
            ctx.settings.fallback_utc_offset_minutes,
        )
        .ok()?;
        Some(timezone::xmp_date(&timezone::local_time(pos, utc)?))
    }
}

/// How a caller follows and stops a run (the app's progress bar and cancel button).
#[derive(Clone, Copy, Default)]
pub struct Control<'a> {
    /// Once set, photos not yet started end up [`Outcome::Cancelled`].
    pub cancel: Option<&'a AtomicBool>,
    /// Called for every finished photo, from worker threads.
    pub on_result: Option<&'a (dyn Fn(&TagResult) + Sync)>,
    /// Gets every change before it is made, so a run cut short can be undone.
    pub journal: Option<&'a PendingRun>,
}

impl std::fmt::Debug for Control<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Control")
            .field("cancel", &self.cancel)
            .field("on_result", &self.on_result.is_some())
            .field("journal", &self.journal.is_some())
            .finish()
    }
}

/// Decides and writes positions for `photos`, in parallel. Results keep the order of `photos`.
pub fn tag_photos(photos: &[Photo], ctx: &TagContext, options: &TagOptions) -> Vec<TagResult> {
    tag_photos_with(photos, ctx, options, Control::default())
}

/// [`tag_photos`] with progress and cancellation.
pub fn tag_photos_with(
    photos: &[Photo],
    ctx: &TagContext,
    options: &TagOptions,
    control: Control,
) -> Vec<TagResult> {
    // Photos that would share a sidecar (e.g. a.ARW and a.DNG) are handled one after the other.
    let mut groups: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    for (i, photo) in photos.iter().enumerate() {
        let target = match file(photo) {
            Some(path) => sidecar::target_path(path, options.naming),
            None => PathBuf::from(&photo.id.0),
        };
        groups.entry(target).or_default().push(i);
    }
    let mut results: Vec<(usize, TagResult)> = groups
        .into_par_iter()
        .flat_map_iter(|(_, indices)| {
            indices
                .into_iter()
                .map(|i| {
                    let result = tag_one(&photos[i], ctx, options, &control);
                    if let Some(report) = control.on_result {
                        report(&result);
                    }
                    (i, result)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    results.sort_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, r)| r).collect()
}

fn tag_one(photo: &Photo, ctx: &TagContext, options: &TagOptions, control: &Control) -> TagResult {
    let path = file(photo);
    let mut journal = None;
    let mut embedded = None;
    let note_sidecar =
        |change: &SidecarChange| match (control.journal, JournalEntry::of(&photo.id, change)) {
            (Some(notes), Some(entry)) => notes.note_sidecar(&entry),
            _ => Ok(()),
        };
    let note_file = |entry: &EmbedEntry| {
        control
            .journal
            .map_or(Ok(()), |notes| notes.note_file(entry))
    };
    let outcome = if control.cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        Outcome::Cancelled
    } else {
        match (protect(decide(photo, ctx, options), ctx.zones), path) {
            (Ok((assignment, private)), path) => {
                let place = ctx.enrich.place(&assignment.pos).map(Box::new);
                let taken = ctx.enrich.taken(photo, ctx, &assignment.pos);
                let embeds = |path: &Path| options.embed.is_some_and(|e| e.can_embed(path));
                let tagged = |sidecar, embedded| Outcome::Tagged {
                    assignment,
                    sidecar,
                    place: place.clone(),
                    taken: taken.clone(),
                    private,
                    embedded,
                };
                match path {
                    // Immich photos are written by the app over the API; here only decided.
                    None if options.dry_run => tagged(PathBuf::new(), false),
                    None => Outcome::Failed {
                        error: CoreError::InvalidInput {
                            field: "photo",
                            reason: "written through its service".into(),
                        }
                        .into(),
                    },
                    Some(path) if options.dry_run => {
                        tagged(sidecar::target_path(path, options.naming), embeds(path))
                    }
                    Some(path) => {
                        let extras = Extras {
                            place: place.as_deref(),
                            taken: taken.as_deref(),
                            stand_in: private,
                        };
                        match sidecar::write_location(
                            path,
                            &assignment.pos,
                            &extras,
                            options.naming,
                            &note_sidecar,
                        ) {
                            Ok(change) => {
                                let written = change.path.clone();
                                journal = JournalEntry::of(&photo.id, &change);
                                // The sidecar stays even if the file cannot be written; the
                                // journal still undoes it.
                                match options.embed.filter(|_| embeds(path)) {
                                    None => tagged(written, false),
                                    Some(embedder) => {
                                        let done = embedder.embed(
                                            &photo.id,
                                            path,
                                            &assignment.pos,
                                            private,
                                            &note_file,
                                        );
                                        let (entry, outcome) = match done {
                                            Ok(entry) => (Some(entry), tagged(written, true)),
                                            Err(failure) => (
                                                failure.entry.map(|e| *e),
                                                Outcome::Failed {
                                                    error: failure.error.into(),
                                                },
                                            ),
                                        };
                                        // Again with the hash, now that the file is written.
                                        if let Some(entry) = &entry
                                            && let Err(err) = note_file(entry)
                                        {
                                            log::warn!("could not note a written file: {err:?}");
                                        }
                                        embedded = entry;
                                        outcome
                                    }
                                }
                            }
                            Err(err) => Outcome::Failed { error: err.into() },
                        }
                    }
                }
            }
            (Err(outcome), _) => outcome,
        }
    };
    TagResult {
        photo: photo.id.clone(),
        path: path.map_or_else(|| PathBuf::from(photo.source.name()), Path::to_path_buf),
        outcome,
        journal,
        embedded,
    }
}

/// Where a photo stands now, for the map: set by hand, else already known (file or
/// sidecar), else from the track. Unlike [`tag_photos`], nothing is read from disk.
pub fn current_assignment(photo: &Photo, ctx: &TagContext) -> Result<Assignment, NoMatch> {
    if let Some(assignment) = ctx.overrides.get(&photo.id) {
        return Ok(*assignment);
    }
    if let Some(pos) = photo.known_position() {
        return Ok(Assignment {
            pos,
            origin: Origin::Existing,
            confidence: Confidence::High,
        });
    }
    matching::assign(
        &photo.metadata,
        ctx.track,
        ctx.corrections,
        ctx.settings,
        false,
    )
}

/// A decided position as privacy zones allow it: the zone's stand-in (flagged), or none.
fn protect(
    decided: Result<Assignment, Outcome>,
    zones: &[PrivacyZone],
) -> Result<(Assignment, bool), Outcome> {
    let assignment = decided?;
    match privacy::zone_at(zones, &assignment.pos).map(|z| z.action) {
        None => Ok((assignment, false)),
        Some(ZoneAction::Replace { pos }) => {
            // Never emit a stand-in that itself lies inside an Omit zone.
            if matches!(
                privacy::zone_at(zones, &pos).map(|z| z.action),
                Some(ZoneAction::Omit)
            ) {
                return Err(Outcome::Withheld);
            }
            Ok((Assignment { pos, ..assignment }, true))
        }
        Some(ZoneAction::Omit) => Err(Outcome::Withheld),
    }
}

/// The position to write, or why there is none.
fn decide(photo: &Photo, ctx: &TagContext, options: &TagOptions) -> Result<Assignment, Outcome> {
    if let Some(assignment) = ctx.overrides.get(&photo.id) {
        return Ok(*assignment);
    }
    if !options.overwrite {
        let existing = match (photo.metadata.gps, file(photo)) {
            (Some(pos), _) => Some(pos),
            (None, None) => photo.sidecar_gps,
            (None, Some(path)) => {
                sidecar::read_gps(path).map_err(|err| Outcome::Failed { error: err.into() })?
            }
        };
        if let Some(pos) = existing {
            return Err(Outcome::KeptExisting { pos });
        }
    }
    matching::assign(
        &photo.metadata,
        ctx.track,
        ctx.corrections,
        ctx.settings,
        false,
    )
    .map_err(|reason| Outcome::Unmatched { reason })
}

/// The file of a photo on disk; `None` for photos in a service.
fn file(photo: &Photo) -> Option<&Path> {
    photo.source.path()
}
