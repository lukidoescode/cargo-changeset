use std::fmt::{self, Display, Formatter, Write};
use std::path::PathBuf;

use changeset_operations::verification::VerificationResult;

use super::OutputFormatter;

pub(crate) struct PlainTextFormatter;

impl PlainTextFormatter {
    fn write_affected_packages(f: &mut Formatter<'_>, result: &VerificationResult) -> fmt::Result {
        let (direct, transitive): (Vec<_>, Vec<_>) = result
            .affected_packages()
            .iter()
            .partition(|pkg| !result.transitive_dependents().contains(pkg.name().as_str()));

        if !direct.is_empty() {
            f.write_str("Changed packages:\n")?;
            for pkg in &direct {
                let status = if result.covered_packages().contains(pkg.name().as_str()) {
                    "✓"
                } else {
                    "✗"
                };
                writeln!(f, "  {status} {}", pkg.name())?;
            }
        }

        if !transitive.is_empty() {
            if !direct.is_empty() {
                f.write_char('\n')?;
            }
            f.write_str("Transitive dependents:\n")?;
            for pkg in &transitive {
                let status = if result.covered_packages().contains(pkg.name().as_str()) {
                    "✓"
                } else {
                    "✗"
                };
                writeln!(f, "  {status} {}", pkg.name())?;
            }
        }

        Ok(())
    }

    fn write_file_list(f: &mut Formatter<'_>, title: &str, files: &[PathBuf]) -> fmt::Result {
        if !files.is_empty() {
            writeln!(f, "\n{title}:")?;
            for file in files {
                writeln!(f, "  {}", file.display())?;
            }
        }
        Ok(())
    }

    fn write_covered_packages(f: &mut Formatter<'_>, result: &VerificationResult) -> fmt::Result {
        if !result.covered_packages().is_empty() {
            f.write_str("\nChangesets cover:\n")?;
            for name in result.covered_packages() {
                writeln!(f, "  {name}")?;
            }
        }
        Ok(())
    }

    fn write_common_sections(f: &mut Formatter<'_>, result: &VerificationResult) -> fmt::Result {
        Self::write_affected_packages(f, result)?;
        Self::write_file_list(f, "Project-level files", result.project_files())?;
        Self::write_file_list(f, "Ignored files", result.ignored_files())?;
        Self::write_covered_packages(f, result)
    }
}

impl OutputFormatter for PlainTextFormatter {
    fn format_success(&self, result: &VerificationResult) -> String {
        SuccessReport(result).to_string()
    }

    fn format_failure(&self, result: &VerificationResult) -> String {
        FailureReport(result).to_string()
    }
}

struct SuccessReport<'a>(&'a VerificationResult);

impl Display for SuccessReport<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        PlainTextFormatter::write_common_sections(f, self.0)?;
        f.write_str("\nAll changed packages have changeset coverage\n")
    }
}

struct FailureReport<'a>(&'a VerificationResult);

impl Display for FailureReport<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        PlainTextFormatter::write_common_sections(f, self.0)?;

        if !self.0.uncovered_packages().is_empty() {
            f.write_str("Packages without changeset coverage:\n")?;
            for pkg in self.0.uncovered_packages() {
                writeln!(f, "  {}", pkg.name())?;
            }
        }

        Ok(())
    }
}
