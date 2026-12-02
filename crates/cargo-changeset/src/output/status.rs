use std::fmt::{self, Display, Formatter, Write};

use changeset_operations::operations::StatusOutput;

pub(crate) trait StatusFormatter {
    fn format_status(&self, output: &StatusOutput) -> String;
}

pub(crate) struct PlainTextStatusFormatter;

impl StatusFormatter for PlainTextStatusFormatter {
    fn format_status(&self, status: &StatusOutput) -> String {
        PlainTextStatus(status).to_string()
    }
}

struct PlainTextStatus<'a>(&'a StatusOutput);

impl PlainTextStatus<'_> {
    fn write_changesets(&self, f: &mut Formatter<'_>) -> fmt::Result {
        writeln!(f, "Pending changesets: {}", self.0.changeset_files().len())?;
        for file in self.0.changeset_files() {
            if let Some(name) = file.file_name() {
                writeln!(f, "  {}", name.to_string_lossy())?;
            }
        }
        Ok(())
    }

    fn write_projected_releases(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.0.projected_releases().is_empty() {
            return Ok(());
        }

        f.write_char('\n')?;
        f.write_str("Projected releases:\n")?;

        for release in self.0.projected_releases() {
            let bump_detail = self.bump_detail(release.name());
            let auto_label = if release.auto_bumped() {
                " (dependency update)"
            } else {
                ""
            };

            writeln!(
                f,
                "  {}: {} -> {} ({}){}{}",
                release.name(),
                release.current_version(),
                release.new_version(),
                release.bump_type(),
                bump_detail,
                auto_label,
            )?;
        }
        Ok(())
    }

    fn bump_detail(&self, package_name: &str) -> String {
        let Some(bumps) = self.0.bumps_by_package().get(package_name) else {
            return String::new();
        };

        if bumps.len() <= 1 {
            return String::new();
        }

        let mut sorted_bumps: Vec<_> = bumps.iter().collect();
        sorted_bumps.sort();
        let bump_strs: Vec<_> = sorted_bumps.iter().map(|b| format!("{b}")).collect();
        format!(" (from: {})", bump_strs.join(", "))
    }

    fn write_none_bump_packages(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.0.none_bump_packages().is_empty() {
            return Ok(());
        }

        f.write_char('\n')?;
        f.write_str("Packages with no version bump:\n")?;
        for name in self.0.none_bump_packages() {
            writeln!(f, "  {name} (none)")?;
        }
        Ok(())
    }

    fn write_unchanged_packages(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.0.unchanged_packages().is_empty() {
            return Ok(());
        }

        f.write_char('\n')?;
        f.write_str("Packages without changesets:\n")?;
        for pkg in self.0.unchanged_packages() {
            writeln!(f, "  {} ({})", pkg.name(), pkg.version())?;
        }
        Ok(())
    }

    fn write_unknown_packages(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.0.unknown_packages().is_empty() {
            return Ok(());
        }

        f.write_char('\n')?;
        f.write_str("Warning: Unknown packages in changesets:\n")?;
        for pkg in self.0.unknown_packages() {
            writeln!(f, "  {pkg}")?;
        }
        Ok(())
    }

    fn write_summary(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_char('\n')?;
        writeln!(
            f,
            "Summary: {} changeset(s), {} package(s) to release",
            self.0.changesets().len(),
            self.0.projected_releases().len()
        )
    }

    fn write_inherited_versions_warning(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.0.packages_with_inherited_versions().is_empty() {
            return Ok(());
        }

        f.write_char('\n')?;
        f.write_str("Warning: Packages with inherited versions:\n")?;
        for pkg in self.0.packages_with_inherited_versions() {
            writeln!(f, "  {pkg}")?;
        }
        f.write_str("  Release will require --convert flag\n")
    }

    fn write_uncovered_dependents(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.0.uncovered_dependents().is_empty() {
            return Ok(());
        }

        f.write_char('\n')?;
        f.write_str("Transitive dependents needing changesets:\n")?;
        for (name, deps) in self.0.uncovered_dependents() {
            writeln!(f, "  {name} (depends on: {})", deps.join(", "))?;
        }
        Ok(())
    }

    fn write_consumed_prerelease_changesets(&self, f: &mut Formatter<'_>) -> fmt::Result {
        const MAX_DISPLAYED: usize = 10;

        if self.0.consumed_prerelease_changesets().is_empty() {
            return Ok(());
        }

        f.write_char('\n')?;
        f.write_str("Consumed pre-release changesets:\n")?;

        let total = self.0.consumed_prerelease_changesets().len();
        let display_count = total.min(MAX_DISPLAYED);

        for (path, version) in self
            .0
            .consumed_prerelease_changesets()
            .iter()
            .take(display_count)
        {
            if let Some(name) = path.file_name() {
                writeln!(
                    f,
                    "  - {} (consumed for {})",
                    name.to_string_lossy(),
                    version
                )?;
            }
        }

        if total > MAX_DISPLAYED {
            writeln!(f, "  ... and {} more", total - MAX_DISPLAYED)?;
        }
        Ok(())
    }
}

impl Display for PlainTextStatus<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let status = self.0;

        if status.changesets().is_empty() && status.consumed_prerelease_changesets().is_empty() {
            f.write_str("No pending changesets.\n")?;
        } else if status.changesets().is_empty() {
            f.write_str("No pending changesets.\n")?;
            self.write_consumed_prerelease_changesets(f)?;
        } else {
            self.write_changesets(f)?;
            self.write_consumed_prerelease_changesets(f)?;
            self.write_projected_releases(f)?;
            self.write_none_bump_packages(f)?;
            self.write_uncovered_dependents(f)?;
            self.write_unchanged_packages(f)?;
            self.write_unknown_packages(f)?;
            self.write_summary(f)?;
        }

        self.write_inherited_versions_warning(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use changeset_core::{BumpType, ChangeCategory, Changeset, PackageInfo, PackageRelease};
    use changeset_operations::operations::{PackageVersion, StatusOutputBuilder};
    use indexmap::IndexMap;
    use std::path::PathBuf;

    fn make_package_version(
        name: &str,
        current: &str,
        new: &str,
        bump: BumpType,
    ) -> PackageVersion {
        PackageVersion::new(
            name.to_string(),
            current.parse().expect("valid version"),
            new.parse().expect("valid version"),
            bump,
            false,
        )
    }

    fn make_package_info(name: &str, version: &str) -> PackageInfo {
        PackageInfo::new(
            name.to_string(),
            version.parse().expect("valid version"),
            PathBuf::from(format!("/mock/{name}")),
        )
    }

    fn make_changeset(
        packages: &[(&str, BumpType)],
        category: ChangeCategory,
        summary: &str,
    ) -> Changeset {
        Changeset::new(
            summary.to_string(),
            packages
                .iter()
                .map(|(name, bump)| PackageRelease::new(name.to_string(), *bump))
                .collect(),
            category,
        )
    }

    #[test]
    fn format_no_changesets() {
        let formatter = PlainTextStatusFormatter;
        let status = StatusOutputBuilder::default()
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert_eq!(result, "No pending changesets.\n");
    }

    #[test]
    fn format_no_changesets_with_inherited_versions() {
        let formatter = PlainTextStatusFormatter;
        let status = StatusOutputBuilder::default()
            .packages_with_inherited_versions(vec!["crate-a".to_string()])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("No pending changesets."));
        assert!(result.contains("Warning: Packages with inherited versions:"));
        assert!(result.contains("crate-a"));
        assert!(result.contains("--convert flag"));
    }

    #[test]
    fn format_single_changeset_with_release() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("my-crate".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("my-crate", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix bug",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix-bug.md")])
            .projected_releases(vec![make_package_version(
                "my-crate",
                "1.0.0",
                "1.0.1",
                BumpType::Patch,
            )])
            .bumps_by_package(bumps)
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Pending changesets: 1"));
        assert!(result.contains("fix-bug.md"));
        assert!(result.contains("Projected releases:"));
        assert!(result.contains("my-crate: 1.0.0 -> 1.0.1 (patch)"));
        assert!(result.contains("Summary: 1 changeset(s), 1 package(s) to release"));
    }

    #[test]
    fn format_multiple_bumps_shows_aggregation() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert(
            "my-crate".to_string(),
            vec![BumpType::Patch, BumpType::Minor],
        );
        let status = StatusOutputBuilder::default()
            .changesets(vec![
                make_changeset(
                    &[("my-crate", BumpType::Patch)],
                    ChangeCategory::Fixed,
                    "Fix bug",
                ),
                make_changeset(
                    &[("my-crate", BumpType::Minor)],
                    ChangeCategory::Added,
                    "Add feature",
                ),
            ])
            .changeset_files(vec![
                PathBuf::from(".changeset/changesets/fix.md"),
                PathBuf::from(".changeset/changesets/feature.md"),
            ])
            .projected_releases(vec![make_package_version(
                "my-crate",
                "1.0.0",
                "1.1.0",
                BumpType::Minor,
            )])
            .bumps_by_package(bumps)
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("my-crate: 1.0.0 -> 1.1.0 (minor) (from: patch, minor)"));
    }

    #[test]
    fn format_unchanged_packages() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("crate-a".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("crate-a", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix.md")])
            .projected_releases(vec![make_package_version(
                "crate-a",
                "1.0.0",
                "1.0.1",
                BumpType::Patch,
            )])
            .bumps_by_package(bumps)
            .unchanged_packages(vec![make_package_info("crate-b", "2.0.0")])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Packages without changesets:"));
        assert!(result.contains("crate-b (2.0.0)"));
    }

    #[test]
    fn format_unknown_packages() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("unknown-crate".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("unknown-crate", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix.md")])
            .bumps_by_package(bumps)
            .unknown_packages(vec!["unknown-crate".to_string()])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Warning: Unknown packages in changesets:"));
        assert!(result.contains("unknown-crate"));
    }

    #[test]
    fn format_inherited_versions_with_changesets() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("crate-a".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("crate-a", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix.md")])
            .projected_releases(vec![make_package_version(
                "crate-a",
                "1.0.0",
                "1.0.1",
                BumpType::Patch,
            )])
            .bumps_by_package(bumps)
            .packages_with_inherited_versions(vec!["crate-a".to_string()])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Pending changesets: 1"));
        assert!(result.contains("Warning: Packages with inherited versions:"));
        assert!(result.contains("crate-a"));
        assert!(result.contains("--convert flag"));
    }

    #[test]
    fn format_multiple_packages_multiple_changesets() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("crate-a".to_string(), vec![BumpType::Patch]);
        bumps.insert("crate-b".to_string(), vec![BumpType::Minor]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![
                make_changeset(
                    &[("crate-a", BumpType::Patch)],
                    ChangeCategory::Fixed,
                    "Fix A",
                ),
                make_changeset(
                    &[("crate-b", BumpType::Minor)],
                    ChangeCategory::Added,
                    "Feature B",
                ),
            ])
            .changeset_files(vec![
                PathBuf::from(".changeset/changesets/fix-a.md"),
                PathBuf::from(".changeset/changesets/feature-b.md"),
            ])
            .projected_releases(vec![
                make_package_version("crate-a", "1.0.0", "1.0.1", BumpType::Patch),
                make_package_version("crate-b", "2.0.0", "2.1.0", BumpType::Minor),
            ])
            .bumps_by_package(bumps)
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Pending changesets: 2"));
        assert!(result.contains("crate-a: 1.0.0 -> 1.0.1 (patch)"));
        assert!(result.contains("crate-b: 2.0.0 -> 2.1.0 (minor)"));
        assert!(result.contains("Summary: 2 changeset(s), 2 package(s) to release"));
    }

    #[test]
    fn format_changeset_path_without_filename_is_skipped() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("my-crate".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("my-crate", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix",
            )])
            .changeset_files(vec![
                PathBuf::from("/"),
                PathBuf::from(".changeset/changesets/valid.md"),
            ])
            .projected_releases(vec![make_package_version(
                "my-crate",
                "1.0.0",
                "1.0.1",
                BumpType::Patch,
            )])
            .bumps_by_package(bumps)
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Pending changesets: 2"));
        assert!(result.contains("valid.md"));
        assert!(!result.contains("  \n  valid.md"));
    }

    #[test]
    fn format_all_unknown_packages_shows_summary_with_zero_affected() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("unknown-crate".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("unknown-crate", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix unknown",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix.md")])
            .bumps_by_package(bumps)
            .unknown_packages(vec!["unknown-crate".to_string()])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Pending changesets: 1"));
        assert!(result.contains("Warning: Unknown packages in changesets:"));
        assert!(result.contains("Summary: 1 changeset(s), 0 package(s) to release"));
    }

    #[test]
    fn bump_detail_missing_package_returns_empty() {
        let status = StatusOutputBuilder::default()
            .build()
            .expect("all fields have defaults");

        let result = PlainTextStatus(&status).bump_detail("nonexistent");

        assert_eq!(result, "");
    }

    #[test]
    fn format_consumed_prerelease_changesets_section() {
        let formatter = PlainTextStatusFormatter;
        let status = StatusOutputBuilder::default()
            .consumed_prerelease_changesets(vec![
                (
                    PathBuf::from(".changeset/changesets/fix-bug.md"),
                    "1.0.1-alpha.1".to_string(),
                ),
                (
                    PathBuf::from(".changeset/changesets/add-feature.md"),
                    "1.0.1-alpha.2".to_string(),
                ),
            ])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("No pending changesets."));
        assert!(result.contains("Consumed pre-release changesets:"));
        assert!(result.contains("- fix-bug.md (consumed for 1.0.1-alpha.1)"));
        assert!(result.contains("- add-feature.md (consumed for 1.0.1-alpha.2)"));
    }

    #[test]
    fn format_consumed_changesets_with_pending_changesets() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("my-crate".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("my-crate", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix another bug",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix-another.md")])
            .projected_releases(vec![make_package_version(
                "my-crate",
                "1.0.1",
                "1.0.2",
                BumpType::Patch,
            )])
            .bumps_by_package(bumps)
            .consumed_prerelease_changesets(vec![(
                PathBuf::from(".changeset/changesets/fix-bug.md"),
                "1.0.1-alpha.1".to_string(),
            )])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Pending changesets: 1"));
        assert!(result.contains("fix-another.md"));
        assert!(result.contains("Consumed pre-release changesets:"));
        assert!(result.contains("- fix-bug.md (consumed for 1.0.1-alpha.1)"));
        assert!(result.contains("Projected releases:"));
    }

    #[test]
    fn format_consumed_changesets_appears_after_pending_before_projected() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("my-crate".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("my-crate", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix bug",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix.md")])
            .projected_releases(vec![make_package_version(
                "my-crate",
                "1.0.0",
                "1.0.1",
                BumpType::Patch,
            )])
            .bumps_by_package(bumps)
            .consumed_prerelease_changesets(vec![(
                PathBuf::from(".changeset/changesets/consumed.md"),
                "1.0.1-alpha.1".to_string(),
            )])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        let pending_pos = result
            .find("Pending changesets:")
            .expect("should contain pending");
        let consumed_pos = result
            .find("Consumed pre-release changesets:")
            .expect("should contain consumed");
        let projected_pos = result
            .find("Projected releases:")
            .expect("should contain projected");

        assert!(
            pending_pos < consumed_pos,
            "Pending should appear before consumed"
        );
        assert!(
            consumed_pos < projected_pos,
            "Consumed should appear before projected"
        );
    }

    #[test]
    fn format_no_consumed_section_when_empty() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("my-crate".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("my-crate", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix bug",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix.md")])
            .projected_releases(vec![make_package_version(
                "my-crate",
                "1.0.0",
                "1.0.1",
                BumpType::Patch,
            )])
            .bumps_by_package(bumps)
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(!result.contains("Consumed pre-release changesets:"));
    }

    #[test]
    fn format_consumed_changesets_truncates_large_lists() {
        let formatter = PlainTextStatusFormatter;
        let status = StatusOutputBuilder::default()
            .consumed_prerelease_changesets(
                (1..=15)
                    .map(|i| {
                        (
                            PathBuf::from(format!(".changeset/changesets/fix{i}.md")),
                            format!("1.0.1-alpha.{i}"),
                        )
                    })
                    .collect(),
            )
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Consumed pre-release changesets:"));
        assert!(result.contains("fix1.md"));
        assert!(result.contains("fix10.md"));
        assert!(
            !result.contains("fix11.md"),
            "11th entry should be truncated"
        );
        assert!(
            result.contains("... and 5 more"),
            "should show truncation message"
        );
    }

    #[test]
    fn format_consumed_changesets_no_truncation_when_under_limit() {
        let formatter = PlainTextStatusFormatter;
        let status = StatusOutputBuilder::default()
            .consumed_prerelease_changesets(
                (1..=5)
                    .map(|i| {
                        (
                            PathBuf::from(format!(".changeset/changesets/fix{i}.md")),
                            format!("1.0.1-alpha.{i}"),
                        )
                    })
                    .collect(),
            )
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("fix1.md"));
        assert!(result.contains("fix5.md"));
        assert!(
            !result.contains("... and"),
            "should not show truncation for small lists"
        );
    }

    #[test]
    fn format_none_only_packages_section() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("internal-crate".to_string(), vec![BumpType::None]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("internal-crate", BumpType::None)],
                ChangeCategory::Changed,
                "Refactor",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/refactor.md")])
            .bumps_by_package(bumps)
            .none_bump_packages(vec!["internal-crate".to_string()])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Packages with no version bump:"));
        assert!(result.contains("internal-crate (none)"));
        assert!(!result.contains("Projected releases:"));
    }

    #[test]
    fn format_mixed_none_and_patch_packages() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("internal-crate".to_string(), vec![BumpType::None]);
        bumps.insert("public-crate".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![
                make_changeset(
                    &[("internal-crate", BumpType::None)],
                    ChangeCategory::Changed,
                    "Refactor",
                ),
                make_changeset(
                    &[("public-crate", BumpType::Patch)],
                    ChangeCategory::Fixed,
                    "Fix",
                ),
            ])
            .changeset_files(vec![
                PathBuf::from(".changeset/changesets/refactor.md"),
                PathBuf::from(".changeset/changesets/fix.md"),
            ])
            .projected_releases(vec![make_package_version(
                "public-crate",
                "1.0.0",
                "1.0.1",
                BumpType::Patch,
            )])
            .bumps_by_package(bumps)
            .none_bump_packages(vec!["internal-crate".to_string()])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Projected releases:"));
        assert!(result.contains("public-crate: 1.0.0 -> 1.0.1 (patch)"));
        assert!(result.contains("Packages with no version bump:"));
        assert!(result.contains("internal-crate (none)"));
    }

    #[test]
    fn format_uncovered_dependents_section() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("core".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("core", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix core",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix.md")])
            .projected_releases(vec![make_package_version(
                "core",
                "1.0.0",
                "1.0.1",
                BumpType::Patch,
            )])
            .bumps_by_package(bumps)
            .uncovered_dependents(vec![
                ("app".to_string(), vec!["core".to_string()]),
                (
                    "cli".to_string(),
                    vec!["app".to_string(), "core".to_string()],
                ),
            ])
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(result.contains("Transitive dependents needing changesets:"));
        assert!(result.contains("app (depends on: core)"));
        assert!(result.contains("cli (depends on: app, core)"));
    }

    #[test]
    fn format_auto_bumped_shows_dependency_update_label() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("core-crate".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("core-crate", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix core",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix-core.md")])
            .projected_releases(vec![
                make_package_version("core-crate", "1.0.0", "1.0.1", BumpType::Patch),
                PackageVersion::new(
                    "dependent-crate".to_string(),
                    "2.0.0".parse().expect("valid version"),
                    "2.0.1".parse().expect("valid version"),
                    BumpType::Patch,
                    true,
                ),
            ])
            .bumps_by_package(bumps)
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(
            result.contains("dependent-crate: 2.0.0 -> 2.0.1 (patch) (dependency update)"),
            "auto-bumped package should show dependency update label, got: {result}"
        );
        assert!(
            !result.contains("core-crate: 1.0.0 -> 1.0.1 (patch) (dependency update)"),
            "manually bumped package should not show dependency update label"
        );
    }

    #[test]
    fn format_no_uncovered_dependents_when_empty() {
        let formatter = PlainTextStatusFormatter;
        let mut bumps = IndexMap::new();
        bumps.insert("my-crate".to_string(), vec![BumpType::Patch]);
        let status = StatusOutputBuilder::default()
            .changesets(vec![make_changeset(
                &[("my-crate", BumpType::Patch)],
                ChangeCategory::Fixed,
                "Fix",
            )])
            .changeset_files(vec![PathBuf::from(".changeset/changesets/fix.md")])
            .projected_releases(vec![make_package_version(
                "my-crate",
                "1.0.0",
                "1.0.1",
                BumpType::Patch,
            )])
            .bumps_by_package(bumps)
            .build()
            .expect("all fields have defaults");

        let result = formatter.format_status(&status);

        assert!(!result.contains("Transitive dependents needing changesets:"));
    }
}
