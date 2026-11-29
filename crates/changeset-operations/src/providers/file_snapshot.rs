use std::io::ErrorKind;
use std::path::Path;

use crate::Result;
use crate::error::OperationError;
use crate::types::FileContent;

pub(super) fn snapshot_file(path: &Path) -> Result<FileContent> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(FileContent::Present(bytes)),
        Err(source) if source.kind() == ErrorKind::NotFound => Ok(FileContent::Absent),
        Err(source) => Err(OperationError::FileSnapshotRead {
            path: path.to_path_buf(),
            source,
        }),
    }
}

pub(super) fn restore_file(path: &Path, content: &FileContent) -> Result<()> {
    let result = match content {
        FileContent::Present(bytes) => std::fs::write(path, bytes),
        FileContent::Absent => match std::fs::remove_file(path) {
            Err(source) if source.kind() == ErrorKind::NotFound => Ok(()),
            other => other,
        },
    };
    result.map_err(|source| OperationError::FileSnapshotRestore {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoring_an_absent_snapshot_succeeds_when_the_file_is_still_missing() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Cargo.lock");

        restore_file(&path, &FileContent::Absent)?;

        assert!(!path.exists());
        Ok(())
    }
}
