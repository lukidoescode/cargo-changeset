use std::path::PathBuf;

use crate::traits::FileSnapshotIO;
use crate::types::FileContent;
use crate::{FileRestoreFailure, OperationError, Result};

#[derive(Debug, Clone)]
pub(super) struct FileSnapshot {
    pub(super) path: PathBuf,
    pub(super) content: FileContent,
}

impl FileSnapshot {
    pub(super) fn capture(io: &impl FileSnapshotIO, path: PathBuf) -> Result<Self> {
        let content = io.snapshot_file(&path)?;
        Ok(Self { path, content })
    }
}

pub(super) fn capture_file_snapshots(
    io: &impl FileSnapshotIO,
    paths: impl IntoIterator<Item = PathBuf>,
) -> Result<Vec<FileSnapshot>> {
    paths
        .into_iter()
        .map(|path| FileSnapshot::capture(io, path))
        .collect()
}

pub(super) fn restore_file_snapshots<'a>(
    io: &impl FileSnapshotIO,
    snapshots: impl IntoIterator<Item = &'a FileSnapshot>,
) -> Result<()> {
    let failures = collect_restore_failures(io, snapshots);
    if failures.is_empty() {
        Ok(())
    } else {
        Err(OperationError::FileRestoreFailed { failures })
    }
}

pub(super) fn roll_back_failed_step<'a>(
    io: &impl FileSnapshotIO,
    attempted: impl IntoIterator<Item = &'a FileSnapshot>,
    error: OperationError,
) -> OperationError {
    let restore_failures = collect_restore_failures(io, attempted);
    if restore_failures.is_empty() {
        error
    } else {
        OperationError::StepRollbackFailed {
            source: Box::new(error),
            restore_failures,
        }
    }
}

fn collect_restore_failures<'a>(
    io: &impl FileSnapshotIO,
    snapshots: impl IntoIterator<Item = &'a FileSnapshot>,
) -> Vec<FileRestoreFailure> {
    snapshots
        .into_iter()
        .filter_map(|snapshot| {
            io.restore_file(&snapshot.path, &snapshot.content)
                .err()
                .map(|error| FileRestoreFailure {
                    path: snapshot.path.clone(),
                    error: Box::new(error),
                })
        })
        .collect()
}
