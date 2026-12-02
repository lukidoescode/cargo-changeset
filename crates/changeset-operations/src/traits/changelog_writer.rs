use std::path::{Path, PathBuf};

use changeset_changelog::VersionRelease;
use gset::Getset;

use crate::Result;

pub trait ChangelogWriter: Send + Sync {
    /// Writes `release` into the changelog at `changelog_path`, creating the file if missing.
    /// A `comparison_url` adds a `[<version>]: <comparison_url>` link reference.
    ///
    /// # Errors
    ///
    /// Propagates changelog read/write errors.
    fn write_release(
        &self,
        changelog_path: &Path,
        release: &VersionRelease,
        comparison_url: Option<&str>,
    ) -> Result<ChangelogWriteResult>;

    fn changelog_exists(&self, path: &Path) -> bool;

    /// # Errors
    ///
    /// Propagates write errors.
    fn restore_changelog(&self, path: &Path, content: &str) -> Result<()>;

    /// # Errors
    ///
    /// Propagates deletion errors.
    fn delete_changelog(&self, path: &Path) -> Result<()>;
}

#[derive(Debug, Clone, Getset)]
pub struct ChangelogWriteResult {
    #[getset(get, vis = "pub")]
    path: PathBuf,
    #[getset(get_copy, vis = "pub")]
    created: bool,
}

impl ChangelogWriteResult {
    #[must_use]
    pub fn new(path: PathBuf, created: bool) -> Self {
        Self { path, created }
    }
}
