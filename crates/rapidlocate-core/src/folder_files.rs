//! JSON files kept per photo folder in the app data folder: sessions and write journals.
//!
//! The file name is a hash of the folder path, so folder names do not show up in the app data
//! directory. Files are written atomically and readable only by the current user; a file that
//! names another folder, or comes from a newer app version, is refused.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use crate::error::CoreError;
use crate::fsutil::{self, Access};

/// A stored document: knows its format version and the folder it belongs to.
pub(crate) trait FolderDocument: Serialize + DeserializeOwned {
    const VERSION: u32;
    fn version(&self) -> u32;
    fn root(&self) -> &Path;
}

#[derive(Debug, Clone)]
pub(crate) struct FolderFiles {
    dir: PathBuf,
    max_bytes: u64,
    /// Builds the error for a file that cannot be used (which kind of file it is).
    unreadable: fn(PathBuf, String) -> CoreError,
}

impl FolderFiles {
    pub fn new(
        dir: impl Into<PathBuf>,
        max_bytes: u64,
        unreadable: fn(PathBuf, String) -> CoreError,
    ) -> Self {
        FolderFiles {
            dir: dir.into(),
            max_bytes,
            unreadable,
        }
    }

    pub fn path_for(&self, root: &Path) -> PathBuf {
        let digest = Sha256::digest(root.as_os_str().as_encoded_bytes());
        let name = crate::digest::hex(&digest[..16]);
        self.dir.join(format!("{name}.json"))
    }

    pub fn load<T: FolderDocument>(&self, root: &Path) -> Result<Option<T>, CoreError> {
        let path = self.path_for(root);
        let bytes = match fsutil::read_limited(&path, self.max_bytes) {
            Ok(bytes) => bytes,
            Err(CoreError::FileNotFound { .. }) => return Ok(None),
            Err(e) => return Err(e),
        };
        let unreadable = |detail: String| (self.unreadable)(path.clone(), detail);
        let doc: T = serde_json::from_slice(&bytes).map_err(|e| unreadable(e.to_string()))?;
        if doc.version() > T::VERSION {
            return Err(unreadable(format!(
                "format version {} is newer than this app",
                doc.version()
            )));
        }
        // A hash collision or a hand-edited file must not mix up two folders.
        if doc.root() != root {
            return Err(unreadable("belongs to another folder".into()));
        }
        Ok(Some(doc))
    }

    pub fn save<T: FolderDocument>(&self, doc: &T) -> Result<(), CoreError> {
        fsutil::create_private_dir(&self.dir)?;
        let path = self.path_for(doc.root());
        let json =
            serde_json::to_vec(doc).map_err(|e| (self.unreadable)(path.clone(), e.to_string()))?;
        fsutil::write_atomic(&path, &json, Access::Private)
    }

    /// Succeeds if there was nothing to delete.
    pub fn delete(&self, root: &Path) -> Result<(), CoreError> {
        let path = self.path_for(root);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(CoreError::from_io(&path, e)),
        }
    }
}
