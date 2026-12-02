use std::path::Path;

use changeset_operations::{CompensationFailure, FileRestoreFailure, OperationError};

pub(super) struct RollbackFailure<'a> {
    pub(super) step: &'a str,
    pub(super) description: &'a str,
    pub(super) error: &'a OperationError,
    pub(super) unrestored_files: Vec<&'a Path>,
}

pub(super) enum RollbackOutcome<'a> {
    Complete,
    Incomplete(Vec<RollbackFailure<'a>>),
}

impl<'a> RollbackOutcome<'a> {
    pub(super) fn assess(
        failed_step: &'a str,
        step_error: &'a OperationError,
        compensation_failures: &'a [CompensationFailure],
    ) -> Self {
        let failures: Vec<RollbackFailure<'a>> = failed_step_rollback(failed_step, step_error)
            .into_iter()
            .chain(compensation_failures.iter().map(compensation_rollback))
            .collect();
        if failures.is_empty() {
            Self::Complete
        } else {
            Self::Incomplete(failures)
        }
    }
}

fn failed_step_rollback<'a>(
    failed_step: &'a str,
    step_error: &'a OperationError,
) -> Option<RollbackFailure<'a>> {
    match step_error {
        OperationError::StepRollbackFailed {
            restore_failures, ..
        } => Some(RollbackFailure {
            step: failed_step,
            description: "undo the failed step's own changes",
            error: step_error,
            unrestored_files: restore_failure_paths(restore_failures),
        }),
        _ => None,
    }
}

fn compensation_rollback(failure: &CompensationFailure) -> RollbackFailure<'_> {
    let unrestored_files = match failure.error.as_ref() {
        OperationError::FileRestoreFailed { failures }
        | OperationError::StepRollbackFailed {
            restore_failures: failures,
            ..
        } => restore_failure_paths(failures),
        _ => Vec::new(),
    };
    RollbackFailure {
        step: &failure.step,
        description: &failure.description,
        error: &failure.error,
        unrestored_files,
    }
}

fn restore_failure_paths(failures: &[FileRestoreFailure]) -> Vec<&Path> {
    failures
        .iter()
        .map(|failure| failure.path.as_path())
        .collect()
}
