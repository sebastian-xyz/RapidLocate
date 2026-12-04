//! Photos that know where they were taken – usually from a phone – as track points for the
//! photos that do not. Only the device's own position counts (EXIF GPS): positions in
//! sidecars may have been written by RapidLocate itself from a track.

use std::path::Path;

use jiff::Timestamp;

use super::point;
use crate::clock;
use crate::error::CoreError;
use crate::model::{Photo, SourceId, TrackPoint};
use crate::scan::{self, ScanOptions};

/// One point per photo with an EXIF position and a usable time: capture time with its stored
/// zone, else the GPS time (UTC). Photos without either are left out.
pub fn photo_points(photos: &[Photo], source: SourceId) -> Vec<TrackPoint> {
    photos
        .iter()
        .filter_map(|photo| {
            let pos = photo.metadata.gps?;
            let time = device_time(photo)?;
            point(pos.lat, pos.lon, pos.ele, time, source)
        })
        .collect()
}

/// When a photo with its own position was taken, in UTC: capture time with the stored zone,
/// else the GPS time.
pub fn device_time(photo: &Photo) -> Option<Timestamp> {
    clock::capture_utc(&photo.metadata, &[], None)
        .ok()
        .or(photo.metadata.gps_time)
}

/// The photos of a folder as track points; an error if none of them has a position.
pub fn read_photo_folder(
    path: &Path,
    options: ScanOptions,
    source: SourceId,
) -> Result<Vec<TrackPoint>, CoreError> {
    let scanned = scan::scan_folder(path, options)?;
    let points = photo_points(&scanned.photos, source);
    if points.is_empty() {
        return Err(CoreError::UnreadableTrack {
            path: path.to_path_buf(),
            detail: "no photos with a position and a time in this folder".into(),
        });
    }
    Ok(points)
}
