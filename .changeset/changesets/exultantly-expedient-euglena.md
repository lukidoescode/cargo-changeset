---
changeset-operations: major
---
`ReleaseOperation` now requires its changeset IO to implement `FileSnapshotIO`, which also replaces `LockfileUpdater::read_lockfile`, `restore_lockfile`, and `remove_lockfile`; `OperationError::LockfileRead` and `LockfileWrite` are replaced by `FileSnapshotRead` and `FileSnapshotRestore`
