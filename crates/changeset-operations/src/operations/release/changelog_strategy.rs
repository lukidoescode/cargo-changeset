use std::path::Path;

use changeset_changelog::{ChangelogLocation, ComparisonUrlFormatter};
use changeset_core::PackageInfo;
use chrono::NaiveDate;
use indexmap::IndexMap;
use semver::Version;

use super::tag_naming::ReleaseTagNamer;
use super::types::{ChangelogFileState, ChangelogUpdate};
use crate::Result;
use crate::error::OperationError;
use crate::operations::changelog_aggregation::ChangesetAggregator;
use crate::traits::{ChangelogWriteResult, ChangelogWriter};
use crate::types::PackageVersion;

pub(super) trait ChangelogHandler {
    fn capture_state(&self, ctx: &ChangelogCaptureContext<'_>) -> Result<Vec<ChangelogFileState>>;

    fn generate_updates(&self, ctx: &ChangelogGenerateContext<'_>) -> Result<Vec<ChangelogUpdate>>;
}

pub(super) struct ChangelogCaptureContext<'a> {
    pub(super) project_root: &'a Path,
    pub(super) planned_releases: &'a [PackageVersion],
    pub(super) package_lookup: &'a IndexMap<String, PackageInfo>,
    pub(super) changelog_writer: &'a dyn ChangelogWriter,
}

pub(super) struct ChangelogGenerateContext<'a> {
    pub(super) project_root: &'a Path,
    pub(super) aggregator: &'a ChangesetAggregator,
    pub(super) planned_releases: &'a [PackageVersion],
    pub(super) package_lookup: &'a IndexMap<String, PackageInfo>,
    pub(super) comparison_urls: Option<&'a dyn ComparisonUrlFormatter>,
    pub(super) tag_namer: &'a dyn ReleaseTagNamer,
    pub(super) today: NaiveDate,
    pub(super) changelog_writer: &'a dyn ChangelogWriter,
}

struct RootChangelogStrategy;

impl ChangelogHandler for RootChangelogStrategy {
    fn capture_state(&self, ctx: &ChangelogCaptureContext<'_>) -> Result<Vec<ChangelogFileState>> {
        let mut backups = Vec::new();
        let changelog_path = ctx.project_root.join("CHANGELOG.md");

        if !ctx.planned_releases.is_empty() {
            let file_existed = ctx.changelog_writer.changelog_exists(&changelog_path);
            let original_content = if file_existed {
                Some(read_changelog_content(&changelog_path)?)
            } else {
                None
            };

            backups.push(ChangelogFileState {
                path: changelog_path,
                original_content,
                file_existed,
            });
        }

        Ok(backups)
    }

    fn generate_updates(&self, ctx: &ChangelogGenerateContext<'_>) -> Result<Vec<ChangelogUpdate>> {
        let mut changelog_updates = Vec::new();
        let changelog_path = ctx.project_root.join("CHANGELOG.md");

        if let Some(anchor) = anchor_release(ctx.planned_releases) {
            let packages: Vec<_> = ctx
                .planned_releases
                .iter()
                .map(|r| (r.name().clone(), r.new_version().clone()))
                .collect();

            if let Some(release) =
                ctx.aggregator
                    .build_root_release(anchor.new_version(), ctx.today, &packages)
            {
                let link = comparison_url(ctx, anchor);

                let result = ctx.changelog_writer.write_release(
                    &changelog_path,
                    &release,
                    link.as_deref(),
                )?;

                changelog_updates.push(build_changelog_update(
                    &result,
                    anchor.new_version().clone(),
                    None,
                ));
            }
        }

        Ok(changelog_updates)
    }
}

struct PerPackageChangelogStrategy;

impl ChangelogHandler for PerPackageChangelogStrategy {
    fn capture_state(&self, ctx: &ChangelogCaptureContext<'_>) -> Result<Vec<ChangelogFileState>> {
        let mut backups = Vec::new();

        for release in ctx.planned_releases {
            if let Some(pkg) = ctx.package_lookup.get(release.name()) {
                let changelog_path = pkg.path().join("CHANGELOG.md");
                let file_existed = ctx.changelog_writer.changelog_exists(&changelog_path);
                let original_content = if file_existed {
                    Some(read_changelog_content(&changelog_path)?)
                } else {
                    None
                };

                backups.push(ChangelogFileState {
                    path: changelog_path,
                    original_content,
                    file_existed,
                });
            }
        }

        Ok(backups)
    }

    fn generate_updates(&self, ctx: &ChangelogGenerateContext<'_>) -> Result<Vec<ChangelogUpdate>> {
        let mut changelog_updates = Vec::new();

        for release in ctx.planned_releases {
            if let Some(pkg) = ctx.package_lookup.get(release.name()) {
                let changelog_path = pkg.path().join("CHANGELOG.md");

                if let Some(version_release) = ctx.aggregator.build_package_release(
                    release.name(),
                    release.new_version(),
                    ctx.today,
                ) {
                    let link = comparison_url(ctx, release);

                    let result = ctx.changelog_writer.write_release(
                        &changelog_path,
                        &version_release,
                        link.as_deref(),
                    )?;

                    changelog_updates.push(build_changelog_update(
                        &result,
                        release.new_version().clone(),
                        Some(release.name().clone()),
                    ));
                }
            }
        }

        Ok(changelog_updates)
    }
}

pub(super) fn strategy_for(location: ChangelogLocation) -> Box<dyn ChangelogHandler> {
    match location {
        ChangelogLocation::Root => Box::new(RootChangelogStrategy),
        ChangelogLocation::PerPackage => Box::new(PerPackageChangelogStrategy),
    }
}

fn comparison_url(ctx: &ChangelogGenerateContext<'_>, release: &PackageVersion) -> Option<String> {
    let base_tag = ctx
        .tag_namer
        .tag_name(release.name(), release.current_version());
    let target_tag = ctx
        .tag_namer
        .tag_name(release.name(), release.new_version());
    ctx.comparison_urls?
        .format_comparison_url(&base_tag, &target_tag)
}

fn anchor_release(planned_releases: &[PackageVersion]) -> Option<&PackageVersion> {
    planned_releases
        .iter()
        .max_by_key(|release| release.new_version())
}

fn read_changelog_content(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|source| OperationError::ChangelogFileRead {
        path: path.to_path_buf(),
        source,
    })
}

fn build_changelog_update(
    result: &ChangelogWriteResult,
    version: Version,
    package: Option<String>,
) -> ChangelogUpdate {
    ChangelogUpdate::new(result.path().clone(), package, version, result.created())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mocks::{MockChangelogWriter, make_changeset, make_package};
    use crate::operations::release::tag_naming::{CratePrefixedTagNamer, VersionOnlyTagNamer};
    use changeset_core::BumpType;

    fn make_release(name: &str, from: &str, to: &str) -> PackageVersion {
        PackageVersion::new(
            name.to_string(),
            from.parse().expect("valid"),
            to.parse().expect("valid"),
            BumpType::Patch,
            false,
        )
    }

    mod root_changelog_strategy_tests {
        use super::*;
        use std::path::PathBuf;

        #[test]
        fn capture_state_returns_empty_when_no_releases() -> anyhow::Result<()> {
            let writer = MockChangelogWriter::new();
            let lookup = IndexMap::new();
            let ctx = ChangelogCaptureContext {
                project_root: Path::new("/project"),
                planned_releases: &[],
                package_lookup: &lookup,
                changelog_writer: &writer,
            };

            let result = RootChangelogStrategy.capture_state(&ctx)?;

            assert!(result.is_empty());
            Ok(())
        }

        #[test]
        fn capture_state_captures_root_changelog() -> anyhow::Result<()> {
            let writer = MockChangelogWriter::new();
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];
            let lookup = IndexMap::new();
            let ctx = ChangelogCaptureContext {
                project_root: Path::new("/project"),
                planned_releases: &releases,
                package_lookup: &lookup,
                changelog_writer: &writer,
            };

            let result = RootChangelogStrategy.capture_state(&ctx)?;

            assert_eq!(result.len(), 1);
            assert_eq!(result[0].path, PathBuf::from("/project/CHANGELOG.md"));
            assert!(!result[0].file_existed);
            Ok(())
        }

        #[test]
        fn generate_updates_writes_root_changelog() -> anyhow::Result<()> {
            let writer = MockChangelogWriter::new();
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];
            let mut aggregator = ChangesetAggregator::new();
            aggregator.add_changeset(&make_changeset("crate-a", BumpType::Patch, "Fix bug"));
            let lookup = IndexMap::new();
            let ctx = ChangelogGenerateContext {
                project_root: Path::new("/project"),
                aggregator: &aggregator,
                planned_releases: &releases,
                package_lookup: &lookup,
                comparison_urls: None,
                tag_namer: &VersionOnlyTagNamer,
                today: chrono::NaiveDate::from_ymd_opt(2025, 1, 1).expect("valid date"),
                changelog_writer: &writer,
            };

            let updates = RootChangelogStrategy.generate_updates(&ctx)?;

            assert_eq!(updates.len(), 1);
            assert!(updates[0].package().is_none());
            Ok(())
        }
    }

    mod strategy_for_tests {
        use super::*;
        use indexmap::IndexMap;
        use std::path::{Path, PathBuf};

        #[test]
        fn root_location_dispatches_to_root_strategy() -> anyhow::Result<()> {
            let strategy = strategy_for(ChangelogLocation::Root);
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];
            let lookup = IndexMap::new();
            let writer = MockChangelogWriter::new();
            let ctx = ChangelogCaptureContext {
                project_root: Path::new("/project"),
                planned_releases: &releases,
                package_lookup: &lookup,
                changelog_writer: &writer,
            };

            let result = strategy.capture_state(&ctx)?;

            assert_eq!(result.len(), 1);
            assert_eq!(result[0].path, PathBuf::from("/project/CHANGELOG.md"));
            Ok(())
        }

        #[test]
        fn per_package_location_dispatches_to_per_package_strategy() -> anyhow::Result<()> {
            let strategy = strategy_for(ChangelogLocation::PerPackage);
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];
            let pkg = make_package("crate-a", "1.0.0");
            let mut lookup = IndexMap::new();
            lookup.insert("crate-a".to_string(), pkg);
            let writer = MockChangelogWriter::new();
            let ctx = ChangelogCaptureContext {
                project_root: Path::new("/project"),
                planned_releases: &releases,
                package_lookup: &lookup,
                changelog_writer: &writer,
            };

            let result = strategy.capture_state(&ctx)?;

            assert_eq!(result.len(), 1);
            assert!(result[0].path.to_string_lossy().contains("crate-a"));
            Ok(())
        }
    }

    mod per_package_changelog_strategy_tests {
        use super::*;

        #[test]
        fn capture_state_returns_per_package_paths() -> anyhow::Result<()> {
            let writer = MockChangelogWriter::new();
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];
            let pkg = make_package("crate-a", "1.0.0");
            let mut lookup = IndexMap::new();
            lookup.insert("crate-a".to_string(), pkg);
            let ctx = ChangelogCaptureContext {
                project_root: Path::new("/project"),
                planned_releases: &releases,
                package_lookup: &lookup,
                changelog_writer: &writer,
            };

            let result = PerPackageChangelogStrategy.capture_state(&ctx)?;

            assert_eq!(result.len(), 1);
            assert!(result[0].path.to_string_lossy().contains("crate-a"));
            Ok(())
        }

        #[test]
        fn generate_updates_writes_per_package_changelog() -> anyhow::Result<()> {
            let writer = MockChangelogWriter::new();
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];
            let pkg = make_package("crate-a", "1.0.0");
            let mut aggregator = ChangesetAggregator::new();
            aggregator.add_changeset(&make_changeset("crate-a", BumpType::Patch, "Fix bug"));
            let mut lookup = IndexMap::new();
            lookup.insert("crate-a".to_string(), pkg);
            let ctx = ChangelogGenerateContext {
                project_root: Path::new("/project"),
                aggregator: &aggregator,
                planned_releases: &releases,
                package_lookup: &lookup,
                comparison_urls: None,
                tag_namer: &VersionOnlyTagNamer,
                today: chrono::NaiveDate::from_ymd_opt(2025, 1, 1).expect("valid date"),
                changelog_writer: &writer,
            };

            let updates = PerPackageChangelogStrategy.generate_updates(&ctx)?;

            assert_eq!(updates.len(), 1);
            assert_eq!(updates[0].package().map(String::as_str), Some("crate-a"));
            Ok(())
        }

        #[test]
        fn generate_updates_returns_empty_when_no_changes() -> anyhow::Result<()> {
            let writer = MockChangelogWriter::new();
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];
            let pkg = make_package("crate-a", "1.0.0");
            let aggregator = ChangesetAggregator::new();
            let mut lookup = IndexMap::new();
            lookup.insert("crate-a".to_string(), pkg);
            let ctx = ChangelogGenerateContext {
                project_root: Path::new("/project"),
                aggregator: &aggregator,
                planned_releases: &releases,
                package_lookup: &lookup,
                comparison_urls: None,
                tag_namer: &VersionOnlyTagNamer,
                today: chrono::NaiveDate::from_ymd_opt(2025, 1, 1).expect("valid date"),
                changelog_writer: &writer,
            };

            let updates = PerPackageChangelogStrategy.generate_updates(&ctx)?;

            assert!(updates.is_empty());
            Ok(())
        }
    }

    mod changelog_file_read_error {
        use super::*;
        use std::path::PathBuf;

        #[test]
        fn capture_state_returns_changelog_file_read_when_read_fails() {
            let changelog_path = PathBuf::from("/nonexistent/project/CHANGELOG.md");
            let writer = MockChangelogWriter::new().with_existing_changelog(changelog_path);
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];
            let lookup = IndexMap::new();
            let ctx = ChangelogCaptureContext {
                project_root: Path::new("/nonexistent/project"),
                planned_releases: &releases,
                package_lookup: &lookup,
                changelog_writer: &writer,
            };

            let result = RootChangelogStrategy.capture_state(&ctx);

            assert!(result.is_err());
            assert!(matches!(
                result.expect_err("should fail"),
                OperationError::ChangelogFileRead { .. }
            ),);
        }
    }

    mod anchor_release_tests {
        use super::*;

        #[test]
        fn anchor_release_empty_returns_none() {
            assert!(anchor_release(&[]).is_none());
        }

        #[test]
        fn anchor_release_single_returns_that_release() {
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];

            let anchor = anchor_release(&releases).expect("anchor exists");

            assert_eq!(anchor.name(), "crate-a");
        }

        #[test]
        fn anchor_release_returns_release_with_max_new_version() {
            let releases = vec![
                make_release("crate-a", "1.0.0", "1.0.1"),
                make_release("crate-b", "2.0.0", "3.0.0"),
                make_release("crate-c", "0.5.0", "0.6.0"),
            ];

            let anchor = anchor_release(&releases).expect("anchor exists");

            assert_eq!(anchor.name(), "crate-b");
            assert_eq!(anchor.current_version(), &Version::new(2, 0, 0));
        }
    }

    mod comparison_link_tests {
        use super::*;
        use changeset_changelog::{RepositoryInfo, TemplateComparisonUrl};

        fn today() -> NaiveDate {
            NaiveDate::from_ymd_opt(2025, 1, 1).expect("valid date")
        }

        fn github_repo() -> RepositoryInfo {
            RepositoryInfo::from_url("https://github.com/owner/repo").expect("valid url")
        }

        fn aggregator_for(packages: &[&str]) -> ChangesetAggregator {
            let mut aggregator = ChangesetAggregator::new();
            for package in packages {
                aggregator.add_changeset(&make_changeset(package, BumpType::Patch, "Fix bug"));
            }
            aggregator
        }

        fn lookup_for(releases: &[PackageVersion]) -> IndexMap<String, PackageInfo> {
            releases
                .iter()
                .map(|r| {
                    let package = make_package(r.name(), &r.current_version().to_string());
                    (r.name().clone(), package)
                })
                .collect()
        }

        #[test]
        fn root_strategy_links_use_tag_namer_for_single_package() -> anyhow::Result<()> {
            let writer = MockChangelogWriter::new();
            let releases = vec![make_release("my-crate", "1.0.0", "1.0.1")];
            let aggregator = aggregator_for(&["my-crate"]);
            let lookup = IndexMap::new();
            let repo_info = github_repo();
            let ctx = ChangelogGenerateContext {
                project_root: Path::new("/project"),
                aggregator: &aggregator,
                planned_releases: &releases,
                package_lookup: &lookup,
                comparison_urls: Some(&repo_info),
                tag_namer: &CratePrefixedTagNamer,
                today: today(),
                changelog_writer: &writer,
            };

            RootChangelogStrategy.generate_updates(&ctx)?;

            assert_eq!(
                writer.written_comparison_urls(),
                vec![Some(
                    "https://github.com/owner/repo/compare/my-crate@v1.0.0...my-crate@v1.0.1"
                        .to_string()
                )]
            );
            Ok(())
        }

        #[test]
        fn root_strategy_links_anchor_on_highest_new_version() -> anyhow::Result<()> {
            let writer = MockChangelogWriter::new();
            let releases = vec![
                make_release("a", "1.0.0", "1.0.1"),
                make_release("b", "2.0.0", "2.1.0"),
            ];
            let aggregator = aggregator_for(&["a", "b"]);
            let lookup = IndexMap::new();
            let repo_info = github_repo();
            let ctx = ChangelogGenerateContext {
                project_root: Path::new("/project"),
                aggregator: &aggregator,
                planned_releases: &releases,
                package_lookup: &lookup,
                comparison_urls: Some(&repo_info),
                tag_namer: &CratePrefixedTagNamer,
                today: today(),
                changelog_writer: &writer,
            };

            let updates = RootChangelogStrategy.generate_updates(&ctx)?;

            assert_eq!(updates.len(), 1);
            assert_eq!(updates[0].version(), &Version::new(2, 1, 0));
            assert_eq!(
                writer.written_comparison_urls(),
                vec![Some(
                    "https://github.com/owner/repo/compare/b@v2.0.0...b@v2.1.0".to_string()
                )]
            );
            Ok(())
        }

        #[test]
        fn per_package_strategy_links_use_tag_namer() -> anyhow::Result<()> {
            let writer = MockChangelogWriter::new();
            let releases = vec![
                make_release("crate-a", "1.0.0", "1.0.1"),
                make_release("crate-b", "0.3.0", "0.4.0"),
            ];
            let aggregator = aggregator_for(&["crate-a", "crate-b"]);
            let lookup = lookup_for(&releases);
            let repo_info = github_repo();
            let ctx = ChangelogGenerateContext {
                project_root: Path::new("/project"),
                aggregator: &aggregator,
                planned_releases: &releases,
                package_lookup: &lookup,
                comparison_urls: Some(&repo_info),
                tag_namer: &CratePrefixedTagNamer,
                today: today(),
                changelog_writer: &writer,
            };

            PerPackageChangelogStrategy.generate_updates(&ctx)?;

            assert_eq!(
                writer.written_comparison_urls(),
                vec![
                    Some(
                        "https://github.com/owner/repo/compare/crate-a@v1.0.0...crate-a@v1.0.1"
                            .to_string()
                    ),
                    Some(
                        "https://github.com/owner/repo/compare/crate-b@v0.3.0...crate-b@v0.4.0"
                            .to_string()
                    ),
                ]
            );
            Ok(())
        }

        #[test]
        fn per_package_strategy_links_use_template_with_release_tags() -> anyhow::Result<()> {
            let writer = MockChangelogWriter::new();
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];
            let aggregator = aggregator_for(&["crate-a"]);
            let lookup = lookup_for(&releases);
            let repo_info = RepositoryInfo::from_url("https://git.example.com/team/project")?;
            let template = TemplateComparisonUrl::for_repository(
                "https://git.example.com/{repository}/compare/{base}..{target}",
                &repo_info,
            );
            let ctx = ChangelogGenerateContext {
                project_root: Path::new("/project"),
                aggregator: &aggregator,
                planned_releases: &releases,
                package_lookup: &lookup,
                comparison_urls: Some(&template),
                tag_namer: &CratePrefixedTagNamer,
                today: today(),
                changelog_writer: &writer,
            };

            PerPackageChangelogStrategy.generate_updates(&ctx)?;

            assert_eq!(
                writer.written_comparison_urls(),
                vec![Some(
                    "https://git.example.com/team/project/compare/crate-a@v1.0.0..crate-a@v1.0.1"
                        .to_string()
                )]
            );
            Ok(())
        }

        #[test]
        fn strategies_write_no_link_without_repository_info() -> anyhow::Result<()> {
            let releases = vec![make_release("crate-a", "1.0.0", "1.0.1")];
            let aggregator = aggregator_for(&["crate-a"]);
            let lookup = lookup_for(&releases);

            for location in [ChangelogLocation::Root, ChangelogLocation::PerPackage] {
                let writer = MockChangelogWriter::new();
                let ctx = ChangelogGenerateContext {
                    project_root: Path::new("/project"),
                    aggregator: &aggregator,
                    planned_releases: &releases,
                    package_lookup: &lookup,
                    comparison_urls: None,
                    tag_namer: &CratePrefixedTagNamer,
                    today: today(),
                    changelog_writer: &writer,
                };

                strategy_for(location).generate_updates(&ctx)?;

                assert_eq!(
                    writer.written_comparison_urls(),
                    vec![None],
                    "location {location:?}"
                );
            }
            Ok(())
        }
    }
}
