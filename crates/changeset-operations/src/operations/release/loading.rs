use std::path::{Path, PathBuf};

use changeset_changelog::{
    ComparisonLinksSetting, ComparisonUrlFormatter, RepositoryInfo, TemplateComparisonUrl,
};

use crate::Result;
use crate::error::OperationError;
use crate::operations::changelog_aggregation::ChangesetAggregator;
use crate::traits::{ChangesetReader, GitStatusProvider};

pub(super) fn load_changesets<RW: ChangesetReader>(
    changeset_io: &RW,
    changeset_dir: &Path,
    changeset_files: &[PathBuf],
) -> Result<(Vec<changeset_core::Changeset>, ChangesetAggregator)> {
    let mut changesets = Vec::new();
    let mut aggregator = ChangesetAggregator::new();

    for path in changeset_files {
        let changeset = changeset_io.read_changeset(path)?;
        aggregator.add_changeset(&changeset);
        changesets.push(changeset);
    }

    let consumed_paths = changeset_io.list_consumed_changesets(changeset_dir)?;
    for path in &consumed_paths {
        let changeset = changeset_io.read_changeset(path)?;
        aggregator.add_changeset(&changeset);
    }

    Ok((changesets, aggregator))
}

fn detect_repository_info<G: GitStatusProvider>(
    git_provider: &G,
    project_root: &Path,
) -> Option<RepositoryInfo> {
    let url = git_provider.remote_url(project_root).ok()??;
    RepositoryInfo::from_url(&url).ok()
}

pub(super) fn resolve_repo_info<G: GitStatusProvider>(
    git_provider: &G,
    project_root: &Path,
    changelog_config: &changeset_changelog::ChangelogConfig,
) -> Result<Option<RepositoryInfo>> {
    match changelog_config.comparison_links() {
        ComparisonLinksSetting::Disabled => Ok(None),
        ComparisonLinksSetting::Auto => Ok(detect_repository_info(git_provider, project_root)),
        ComparisonLinksSetting::Enabled => {
            let url = git_provider
                .remote_url(project_root)?
                .ok_or(OperationError::ComparisonLinksRequired)?;
            let repo_info =
                RepositoryInfo::from_url(&url).map_err(OperationError::ComparisonLinksUrlParse)?;
            Ok(Some(repo_info))
        }
    }
}

pub(super) fn comparison_url_formatter(
    repo_info: RepositoryInfo,
    template: Option<&str>,
) -> Box<dyn ComparisonUrlFormatter> {
    match template.filter(|template| !template.trim().is_empty()) {
        Some(template) => Box::new(TemplateComparisonUrl::for_repository(template, &repo_info)),
        None => Box::new(repo_info),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mocks::MockGitProvider;
    use changeset_changelog::{ChangelogConfig, ChangelogLocation};

    fn make_config(setting: ComparisonLinksSetting) -> ChangelogConfig {
        ChangelogConfig::new(ChangelogLocation::Root, setting, None)
    }

    mod resolve_repo_info_tests {
        use super::*;

        #[test]
        fn disabled_returns_none() -> anyhow::Result<()> {
            let git = MockGitProvider::new();
            let config = make_config(ComparisonLinksSetting::Disabled);

            let result = resolve_repo_info(&git, Path::new("/any"), &config)?;

            assert!(result.is_none());
            Ok(())
        }

        #[test]
        fn auto_returns_none_when_no_remote() -> anyhow::Result<()> {
            let git = MockGitProvider::new();
            let config = make_config(ComparisonLinksSetting::Auto);

            let result = resolve_repo_info(&git, Path::new("/any"), &config)?;

            assert!(result.is_none());
            Ok(())
        }

        #[test]
        fn auto_returns_repo_info_when_valid_remote() -> anyhow::Result<()> {
            let git = MockGitProvider::new().with_remote_url("https://github.com/owner/repo.git");
            let config = make_config(ComparisonLinksSetting::Auto);

            let result = resolve_repo_info(&git, Path::new("/any"), &config)?;

            assert!(result.is_some());
            Ok(())
        }

        #[test]
        fn enabled_returns_repo_info_when_valid_remote() -> anyhow::Result<()> {
            let git = MockGitProvider::new().with_remote_url("https://github.com/owner/repo.git");
            let config = make_config(ComparisonLinksSetting::Enabled);

            let result = resolve_repo_info(&git, Path::new("/any"), &config)?;

            assert!(result.is_some());
            Ok(())
        }

        #[test]
        fn enabled_errors_when_no_remote() {
            let git = MockGitProvider::new();
            let config = make_config(ComparisonLinksSetting::Enabled);

            let result = resolve_repo_info(&git, Path::new("/any"), &config);

            assert!(matches!(
                result,
                Err(OperationError::ComparisonLinksRequired)
            ));
        }
    }

    mod comparison_url_formatter_tests {
        use super::*;

        const TEMPLATE: &str = "https://git.example.com/{repository}/compare/{base}..{target}";

        fn repo_info(url: &str) -> RepositoryInfo {
            RepositoryInfo::from_url(url).expect("valid repository url")
        }

        #[test]
        fn uses_template_when_configured() {
            let formatter = comparison_url_formatter(
                repo_info("https://git.example.com/team/project"),
                Some(TEMPLATE),
            );

            let url = formatter.format_comparison_url("a@v1.0.0", "a@v1.0.1");

            assert_eq!(
                url.as_deref(),
                Some("https://git.example.com/team/project/compare/a@v1.0.0..a@v1.0.1")
            );
        }

        #[test]
        fn ignores_blank_template() {
            let formatter =
                comparison_url_formatter(repo_info("https://github.com/owner/repo"), Some("   "));

            let url = formatter.format_comparison_url("a@v1.0.0", "a@v1.0.1");

            assert_eq!(
                url.as_deref(),
                Some("https://github.com/owner/repo/compare/a@v1.0.0...a@v1.0.1")
            );
        }

        #[test]
        fn falls_back_to_forge_without_template() {
            let formatter =
                comparison_url_formatter(repo_info("https://github.com/owner/repo"), None);

            let url = formatter.format_comparison_url("a@v1.0.0", "a@v1.0.1");

            assert_eq!(
                url.as_deref(),
                Some("https://github.com/owner/repo/compare/a@v1.0.0...a@v1.0.1")
            );
        }
    }
}
