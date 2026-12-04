//! Preview images on disk, so each photo is decoded once per size.
//!
//! The cache key covers path, size and modification time of the photo, so an edited photo
//! gets a fresh preview. Files are private to the user (previews show where they were).
//! The cache stays below a size limit: the previews used least recently go first.
//! At most [`MAX_MAKERS`] previews are made at a time (fewer on fewer cores): a camera's
//! full-size JPEG needs about 100 MB while it is decoded, and the map may ask for 300 at once.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::error::CoreError;
use crate::fsutil::{self, MIB};
use crate::media;

/// The sizes the app asks for: pins and list, and the enlarged hover preview.
/// A fixed set keeps the cache bounded and refuses arbitrary work from a request.
pub const PREVIEW_SIZES: [u32; 2] = [256, 1024];

/// Bump when the way previews are made changes, so old files are not served.
const FORMAT: u32 = 1;
/// Room for roughly 20,000 small and 3,000 large previews.
pub const DEFAULT_LIMIT_BYTES: u64 = 1024 * MIB;
/// Previews made at the same time, at most: bounds the memory (about 100 MB each for a
/// 24-megapixel preview) and leaves cores to the interface.
const MAX_MAKERS: usize = 4;
/// Check the size after this many new previews.
const PRUNE_EVERY: u32 = 500;

#[derive(Debug)]
pub struct PreviewCache {
    dir: PathBuf,
    limit: u64,
    written: AtomicU32,
    makers: Slots,
}

/// A counting semaphore: callers beyond `free` wait for a slot.
#[derive(Debug)]
struct Slots {
    free: Mutex<usize>,
    freed: Condvar,
}

impl Slots {
    fn new(count: usize) -> Self {
        Slots {
            free: Mutex::new(count.max(1)),
            freed: Condvar::new(),
        }
    }

    fn take(&self) -> SlotGuard<'_> {
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        while *free == 0 {
            free = self
                .freed
                .wait(free)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *free -= 1;
        SlotGuard(self)
    }
}

struct SlotGuard<'a>(&'a Slots);

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.0.freed.notify_one();
    }
}

/// What [`PreviewCache::prune`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneStats {
    pub kept_bytes: u64,
    pub removed_files: u32,
}

impl PreviewCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self::with_limit(dir, DEFAULT_LIMIT_BYTES)
    }

    pub fn with_limit(dir: impl Into<PathBuf>, limit: u64) -> Self {
        PreviewCache {
            dir: dir.into(),
            limit,
            written: AtomicU32::new(0),
            makers: Slots::new(
                std::thread::available_parallelism()
                    .map_or(MAX_MAKERS, |n| n.get().min(MAX_MAKERS)),
            ),
        }
    }

    /// Deletes the least recently used previews until the cache is below 90 % of its limit,
    /// and temporary files left behind by a crash. Cheap when there is nothing to do.
    pub fn prune(&self) -> PruneStats {
        let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        let mut stats = PruneStats::default();
        for entry in walkdir::WalkDir::new(&self.dir)
            .min_depth(2)
            .max_depth(2)
            .into_iter()
            .flatten()
        {
            let Ok(meta) = entry.metadata() else { continue };
            let path = entry.into_path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if name.starts_with(".rapidlocate-") {
                let stale = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age.as_secs() > 3600);
                if stale && fs::remove_file(&path).is_ok() {
                    stats.removed_files += 1;
                }
                continue;
            }
            files.push((meta.modified().unwrap_or(UNIX_EPOCH), meta.len(), path));
        }
        let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
        if total > self.limit {
            let target = self.limit / 10 * 9;
            files.sort_by_key(|(used, _, _)| *used);
            for (_, len, path) in &files {
                if total <= target {
                    break;
                }
                if fs::remove_file(path).is_ok() {
                    total -= len;
                    stats.removed_files += 1;
                }
            }
        }
        stats.kept_bytes = total;
        stats
    }

    /// The JPEG preview of `photo` at `edge` pixels, from the cache or freshly made.
    /// `None` if the format has no preview (see [`media::preview_jpeg`]).
    pub fn get(&self, photo: &Path, edge: u32) -> Result<Option<Vec<u8>>, CoreError> {
        if !PREVIEW_SIZES.contains(&edge) {
            return Err(CoreError::InvalidInput {
                field: "size",
                reason: format!("{edge} is not a preview size"),
            });
        }
        let file = self.file_for(photo, edge)?;
        if let Some(bytes) = cached(&file) {
            return Ok(Some(bytes));
        }
        let _slot = self.makers.take();
        // Made by another request while this one waited?
        if let Some(bytes) = cached(&file) {
            return Ok(Some(bytes));
        }
        let Some(jpeg) = media::preview_jpeg(photo, edge)? else {
            return Ok(None);
        };
        // A full disk or a read-only cache must not break the preview itself.
        let stored = file
            .parent()
            .map_or(Ok(()), fsutil::create_private_dir)
            .and_then(|()| fsutil::write_cache_file(&file, &jpeg));
        if let Err(err) = stored {
            log::warn!("preview cache: {err}");
        } else if self.written.fetch_add(1, Ordering::Relaxed) % PRUNE_EVERY == PRUNE_EVERY - 1 {
            self.prune();
        }
        Ok(Some(jpeg))
    }

    fn file_for(&self, photo: &Path, edge: u32) -> Result<PathBuf, CoreError> {
        let meta = fs::metadata(photo).map_err(|e| CoreError::from_io(photo, e))?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let mut hash = Sha256::new();
        hash.update(format!("{FORMAT}|{edge}|{}|{modified}|", meta.len()));
        hash.update(photo.as_os_str().as_encoded_bytes());
        let hex = crate::digest::hex(&hash.finalize()[..16]);
        // Two-level layout keeps directories small with tens of thousands of previews.
        Ok(self.dir.join(&hex[..2]).join(format!("{hex}.jpg")))
    }
}

/// Maximum size of a single cached JPEG preview (16 MiB).
const MAX_CACHED_PREVIEW_BYTES: u64 = 16 * MIB;

/// A cached preview, marked as recently used (its modification time, for pruning).
fn cached(file: &Path) -> Option<Vec<u8>> {
    let bytes = fsutil::read_limited(file, MAX_CACHED_PREVIEW_BYTES).ok()?;
    // Guard against truncated or zero-filled files left behind by a power cut.
    if bytes.len() < 4 || !bytes.starts_with(&[0xFF, 0xD8]) || !bytes.ends_with(&[0xFF, 0xD9]) {
        return None;
    }
    let _ = fs::File::options()
        .write(true)
        .open(file)
        .and_then(|f| f.set_modified(SystemTime::now()));
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;

    fn tiny_jpeg(path: &Path) {
        image::DynamicImage::new_rgb8(300, 200)
            .save_with_format(path, image::ImageFormat::Jpeg)
            .unwrap();
    }

    #[test]
    fn slots_bound_how_many_run_at_once() {
        use std::sync::atomic::AtomicUsize;
        let slots = Slots::new(2);
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let _slot = slots.take();
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    running.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(most.load(Ordering::SeqCst), 2);
        assert_eq!(*slots.free.lock().unwrap(), 2, "every slot given back");
    }

    #[test]
    fn makes_once_then_serves_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.jpg");
        tiny_jpeg(&photo);
        let cache = PreviewCache::new(dir.path().join("cache"));

        let first = cache.get(&photo, 256).unwrap().unwrap();
        let file = cache.file_for(&photo, 256).unwrap();
        assert!(file.exists());
        // Served from disk: change the cached bytes (valid JPEG framing) and see them come back.
        let sentinel = b"\xff\xd8cached\xff\xd9";
        fs::write(&file, sentinel).unwrap();
        assert_eq!(cache.get(&photo, 256).unwrap().unwrap(), sentinel);
        assert_ne!(first, sentinel);
        // A corrupt/zero-filled file (e.g. after a power cut) is ignored and rebuilt.
        fs::write(&file, b"\x00\x00\x00\x00").unwrap();
        assert_eq!(cache.get(&photo, 256).unwrap().unwrap(), first);
    }

    #[test]
    fn an_edited_photo_gets_a_new_preview() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.jpg");
        tiny_jpeg(&photo);
        let cache = PreviewCache::new(dir.path().join("cache"));
        let before = cache.file_for(&photo, 256).unwrap();
        image::DynamicImage::new_rgb8(30, 20)
            .save_with_format(&photo, image::ImageFormat::Jpeg)
            .unwrap();
        assert_ne!(cache.file_for(&photo, 256).unwrap(), before);
    }

    #[test]
    fn prunes_least_recently_used_previews() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("cache");
        let mut photos = Vec::new();
        for i in 0..6 {
            let photo = dir.path().join(format!("{i}.jpg"));
            tiny_jpeg(&photo);
            photos.push(photo);
        }
        let one = {
            let cache = PreviewCache::new(&cache_dir);
            cache.get(&photos[0], 256).unwrap().unwrap().len() as u64
        };
        // Room for three previews (the 90 % target leaves two and a half).
        let cache = PreviewCache::with_limit(&cache_dir, one * 3);
        let base = SystemTime::now() - std::time::Duration::from_secs(600);
        for (i, photo) in photos.iter().enumerate() {
            cache.get(photo, 256).unwrap();
            let file = cache.file_for(photo, 256).unwrap();
            let used = base + std::time::Duration::from_secs(i as u64 * 10);
            fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(used)
                .unwrap();
        }
        let stats = cache.prune();
        assert!(stats.kept_bytes <= one * 3, "{stats:?}");
        assert_eq!(stats.removed_files, 4);
        let kept: Vec<bool> = photos
            .iter()
            .map(|p| cache.file_for(p, 256).unwrap().exists())
            .collect();
        assert_eq!(
            kept,
            [false, false, false, false, true, true],
            "the newest stay"
        );
    }

    #[test]
    fn refuses_other_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.jpg");
        tiny_jpeg(&photo);
        let err = PreviewCache::new(dir.path()).get(&photo, 4000).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidInput);
    }
}
