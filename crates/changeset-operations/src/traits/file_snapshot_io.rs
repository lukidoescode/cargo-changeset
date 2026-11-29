use std::path::Path;

use crate::Result;
use crate::types::FileContent;

pub trait FileSnapshotIO: Send + Sync {
    /// Captures the exact content of the file at `path`, so that
    /// [`FileSnapshotIO::restore_file`] can later undo any change to it.
    /// A missing file is captured as [`FileContent::Absent`].
    ///
    /// # Errors
    ///
    /// Returns an error if the file exists but cannot be read.
    fn snapshot_file(&self, path: &Path) -> Result<FileContent>;

    /// Puts the file at `path` back to `content`: writes the captured bytes,
    /// or removes the file if it was [`FileContent::Absent`].
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be written or removed.
    fn restore_file(&self, path: &Path, content: &FileContent) -> Result<()>;
}
