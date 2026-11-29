use std::fmt::Write;

use changeset_operations::OperationError;

use super::CliWriter;
use super::rollback_report::{RollbackFailure, RollbackOutcome};
use crate::environment::NonInteractiveReason;
use crate::error::CliError;

pub(crate) fn print_error(error: &CliError, writer: &dyn CliWriter) {
    writer.raw_stderr(&format_error(error));
}

fn format_error(error: &CliError) -> String {
    let mut out = String::new();
    if let CliError::Operation(op_err) = error {
        format_operation_error(&mut out, op_err);
    } else {
        writeln!(out, "error: {error}").expect("string write");

        let mut source = std::error::Error::source(error);
        while let Some(cause) = source {
            writeln!(out, "caused by: {cause}").expect("string write");
            source = std::error::Error::source(cause);
        }
    }
    out
}

fn format_operation_error(out: &mut String, error: &OperationError) {
    match error {
        OperationError::InteractionRequired => match crate::environment::non_interactive_reason() {
            Some(NonInteractiveReason::CiDetected { env_var }) => {
                writeln!(
                    out,
                    "error: interactive input required but running in CI environment \
                         (detected via ${env_var})"
                )
                .expect("string write");
                writeln!(out).expect("string write");
                writeln!(out, "To use this command non-interactively, provide:")
                    .expect("string write");
                writeln!(
                    out,
                    "  --package <PACKAGE>    Specify package(s) to include"
                )
                .expect("string write");
                writeln!(
                    out,
                    "  --bump <TYPE>          Bump type: major, minor, patch, or none"
                )
                .expect("string write");
                writeln!(out, "  -m <MESSAGE>           Change description").expect("string write");
                writeln!(out).expect("string write");
                writeln!(out, "Example:").expect("string write");
                writeln!(
                    out,
                    "  cargo changeset add --package my-crate --bump minor -m \"Added feature\""
                )
                .expect("string write");
            }
            Some(NonInteractiveReason::ExplicitDisable) => {
                writeln!(
                    out,
                    "error: interactive mode disabled via CARGO_CHANGESET_NO_TTY"
                )
                .expect("string write");
            }
            Some(NonInteractiveReason::NoTerminal) | None => {
                writeln!(out, "error: interactive mode requires a terminal").expect("string write");
            }
        },
        OperationError::MissingBumpType { package_name } => {
            writeln!(
                out,
                "error: missing bump type for package '{package_name}' (use --bump or --package-bump)"
            )
            .expect("string write");
        }
        OperationError::MissingDescription => {
            writeln!(
                out,
                "error: missing description (use -m or provide interactively)"
            )
            .expect("string write");
        }
        OperationError::EmptyDescription => {
            writeln!(out, "error: description cannot be empty").expect("string write");
        }
        OperationError::EmptyProject(path) => {
            writeln!(
                out,
                "error: no packages found in project at '{}'",
                path.display()
            )
            .expect("string write");
        }
        OperationError::UnknownPackage { name, available } => {
            writeln!(
                out,
                "error: unknown package '{name}' (available: {available})"
            )
            .expect("string write");
        }
        OperationError::Project(e) => {
            writeln!(out, "error: project error").expect("string write");
            writeln!(out, "caused by: {e}").expect("string write");
        }
        OperationError::Cancelled => {
            writeln!(out, "error: operation cancelled by user").expect("string write");
        }
        OperationError::SagaFailed { step, source } => {
            let outcome = RollbackOutcome::assess(step, source, &[]);
            format_saga_failure(out, step, source, &outcome);
        }
        OperationError::SagaCompensationFailed {
            step,
            source,
            compensation_failures,
        } => {
            let outcome = RollbackOutcome::assess(step, source, compensation_failures);
            format_saga_failure(out, step, source, &outcome);
        }
        _ => {
            writeln!(out, "error: {error}").expect("string write");
            let mut source = std::error::Error::source(error);
            while let Some(cause) = source {
                writeln!(out, "caused by: {cause}").expect("string write");
                source = std::error::Error::source(cause);
            }
        }
    }
}

fn format_saga_failure(
    out: &mut String,
    step: &str,
    source: &OperationError,
    outcome: &RollbackOutcome<'_>,
) {
    writeln!(out).expect("string write");
    writeln!(out, "Error: Release failed at step '{step}'").expect("string write");
    writeln!(out, "  -> {source}").expect("string write");

    let mut error_source = std::error::Error::source(source);
    while let Some(cause) = error_source {
        writeln!(out, "  -> {cause}").expect("string write");
        error_source = std::error::Error::source(cause);
    }

    writeln!(out).expect("string write");
    match outcome {
        RollbackOutcome::Complete => format_complete_rollback(out),
        RollbackOutcome::Incomplete(failures) => format_incomplete_rollback(out, failures),
    }
    writeln!(out).expect("string write");
}

fn format_complete_rollback(out: &mut String) {
    writeln!(out, "Rollback completed successfully.").expect("string write");
    writeln!(
        out,
        "Your workspace has been restored to its original state."
    )
    .expect("string write");
}

fn format_incomplete_rollback(out: &mut String, failures: &[RollbackFailure<'_>]) {
    writeln!(
        out,
        "Rollback partially failed ({} step(s) could not be undone):",
        failures.len()
    )
    .expect("string write");
    writeln!(out).expect("string write");

    for failure in failures {
        writeln!(out, "  x {} - {}", failure.step, failure.description).expect("string write");
        writeln!(out, "    Error: {}", failure.error).expect("string write");
        for path in &failure.unrestored_files {
            writeln!(out, "    Not restored: {}", path.display()).expect("string write");
        }
    }

    writeln!(out).expect("string write");
    writeln!(
        out,
        "WARNING: Your workspace may be in an inconsistent state."
    )
    .expect("string write");
    writeln!(out, "Manual cleanup may be required.").expect("string write");
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use changeset_operations::{CompensationFailure, FileRestoreFailure};

    use super::*;
    use crate::output::BufferCliWriter;

    fn printed_error(error: &CliError) -> String {
        let writer = BufferCliWriter::new();
        print_error(error, &writer);
        writer.stderr_entries().concat()
    }

    fn restore_failure(path: &str) -> FileRestoreFailure {
        FileRestoreFailure {
            path: PathBuf::from(path),
            error: Box::new(OperationError::Io(std::io::Error::other("disk full"))),
        }
    }

    #[test]
    fn saga_failure_with_complete_rollback_reports_restored_workspace() {
        let error = CliError::Operation(OperationError::SagaFailed {
            step: "create_tags".to_string(),
            source: Box::new(OperationError::Cancelled),
        });

        let output = printed_error(&error);

        assert!(output.contains("Release failed at step 'create_tags'"));
        assert!(output.contains("Rollback completed successfully"));
        assert!(output.contains("restored to its original state"));
    }

    #[test]
    fn saga_failure_whose_step_could_not_undo_itself_lists_unrestored_files() {
        let error = CliError::Operation(OperationError::SagaFailed {
            step: "write_manifest_versions".to_string(),
            source: Box::new(OperationError::StepRollbackFailed {
                source: Box::new(OperationError::Cancelled),
                restore_failures: vec![restore_failure("/ws/crates/a/Cargo.toml")],
            }),
        });

        let output = printed_error(&error);

        assert!(!output.contains("Rollback completed successfully"));
        assert!(output.contains("Rollback partially failed (1 step(s) could not be undone)"));
        assert!(output.contains("x write_manifest_versions"));
        assert!(output.contains("Not restored: /ws/crates/a/Cargo.toml"));
        assert!(output.contains("WARNING"));
    }

    #[test]
    fn saga_compensation_failure_lists_unrestored_files_per_step() {
        let error = CliError::Operation(OperationError::SagaCompensationFailed {
            step: "create_tags".to_string(),
            source: Box::new(OperationError::Cancelled),
            compensation_failures: vec![CompensationFailure {
                step: "convert_inherited_versions".to_string(),
                description: "restore inherited workspace versions".to_string(),
                error: Box::new(OperationError::FileRestoreFailed {
                    failures: vec![
                        restore_failure("/ws/Cargo.toml"),
                        restore_failure("/ws/crates/a/Cargo.toml"),
                    ],
                }),
            }],
        });

        let output = printed_error(&error);

        assert!(!output.contains("Rollback completed successfully"));
        assert!(
            output.contains("x convert_inherited_versions - restore inherited workspace versions")
        );
        assert!(output.contains("Not restored: /ws/Cargo.toml"));
        assert!(output.contains("Not restored: /ws/crates/a/Cargo.toml"));
        assert!(output.contains("inconsistent state"));
    }

    #[test]
    fn saga_compensation_failure_without_file_restores_names_the_failed_step() {
        let error = CliError::Operation(OperationError::SagaCompensationFailed {
            step: "update_release_state".to_string(),
            source: Box::new(OperationError::Cancelled),
            compensation_failures: vec![CompensationFailure {
                step: "create_tags".to_string(),
                description: "delete the created tags".to_string(),
                error: Box::new(OperationError::TagDeletionFailed {
                    failed_tags: vec!["v1.0.1".to_string()],
                }),
            }],
        });

        let output = printed_error(&error);

        assert!(!output.contains("Rollback completed successfully"));
        assert!(output.contains("x create_tags - delete the created tags"));
        assert!(output.contains("v1.0.1"));
        assert!(!output.contains("Not restored"));
        assert!(output.contains("inconsistent state"));
    }

    #[test]
    fn format_simple_error_variant() {
        let error =
            CliError::Operation(OperationError::EmptyProject(PathBuf::from("/my/workspace")));

        let output = format_error(&error);

        assert!(output.contains("/my/workspace"));
        assert!(output.contains("no packages found"));
    }

    #[test]
    fn format_non_operation_error_uses_generic_path() {
        let error = CliError::NotATty;

        let output = format_error(&error);

        assert!(output.contains("error:"));
        assert!(output.contains("terminal"));
    }

    #[test]
    fn format_cancelled_error() {
        let error = CliError::Operation(OperationError::Cancelled);

        let output = format_error(&error);

        assert!(output.contains("cancelled by user"));
    }
}
