use serde::Deserialize;

use crate::comparison::{ComparisonUrlFormatter, TemplateComparisonUrl};
use crate::forge::RepositoryInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChangelogLocation {
    #[default]
    Root,
    PerPackage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComparisonLinksSetting {
    #[default]
    Auto,
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ChangelogConfig {
    #[serde(default)]
    changelog: ChangelogLocation,
    #[serde(default)]
    comparison_links: ComparisonLinksSetting,
    comparison_links_template: Option<String>,
}

impl ChangelogConfig {
    #[must_use]
    pub fn new(
        changelog: ChangelogLocation,
        comparison_links: ComparisonLinksSetting,
        comparison_links_template: Option<String>,
    ) -> Self {
        Self {
            changelog,
            comparison_links,
            comparison_links_template,
        }
    }

    #[must_use]
    pub fn changelog(&self) -> ChangelogLocation {
        self.changelog
    }

    #[must_use]
    pub fn comparison_links(&self) -> ComparisonLinksSetting {
        self.comparison_links
    }

    #[must_use]
    pub fn comparison_links_template(&self) -> Option<&str> {
        self.comparison_links_template.as_deref()
    }

    /// Picks the formatter for `repository_info`: the configured template when it is not blank,
    /// the forge-specific URL scheme otherwise.
    #[must_use]
    pub fn comparison_url_formatter(
        &self,
        repository_info: RepositoryInfo,
    ) -> Box<dyn ComparisonUrlFormatter> {
        match self
            .comparison_links_template()
            .filter(|template| !template.trim().is_empty())
        {
            Some(template) => Box::new(TemplateComparisonUrl::for_repository(
                template,
                &repository_info,
            )),
            None => Box::new(repository_info),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config() {
        let config = ChangelogConfig::default();
        assert_eq!(config.changelog(), ChangelogLocation::Root);
        assert_eq!(config.comparison_links(), ComparisonLinksSetting::Auto);
        assert!(config.comparison_links_template().is_none());
    }

    #[test]
    fn deserialize_config() {
        let toml = r#"
            changelog = "per-package"
            comparison-links = "enabled"
            comparison-links-template = "https://example.com/{repository}/compare/{base}...{target}"
        "#;

        let config: ChangelogConfig = toml::from_str(toml).expect("should deserialize");
        assert_eq!(config.changelog(), ChangelogLocation::PerPackage);
        assert_eq!(config.comparison_links(), ComparisonLinksSetting::Enabled);
        assert_eq!(
            config.comparison_links_template(),
            Some("https://example.com/{repository}/compare/{base}...{target}")
        );
    }

    #[test]
    fn deserialize_partial_config() {
        let toml = r#"
            comparison-links = "disabled"
        "#;

        let config: ChangelogConfig = toml::from_str(toml).expect("should deserialize");
        assert_eq!(config.changelog(), ChangelogLocation::Root);
        assert_eq!(config.comparison_links(), ComparisonLinksSetting::Disabled);
        assert!(config.comparison_links_template().is_none());
    }

    #[test]
    fn deserialize_invalid_changelog_value_fails() {
        let toml = r#"
            changelog = "invalid-value"
        "#;

        let result: Result<ChangelogConfig, _> = toml::from_str(toml);
        assert!(result.is_err());
    }

    mod comparison_url_formatter_tests {
        use super::*;

        const TEMPLATE: &str = "https://git.example.com/{repository}/compare/{base}..{target}";

        fn repo_info(url: &str) -> RepositoryInfo {
            RepositoryInfo::from_url(url).expect("valid repository url")
        }

        fn config_with_template(template: Option<&str>) -> ChangelogConfig {
            ChangelogConfig::new(
                ChangelogLocation::Root,
                ComparisonLinksSetting::Auto,
                template.map(str::to_owned),
            )
        }

        #[test]
        fn uses_template_when_configured() {
            let formatter = config_with_template(Some(TEMPLATE))
                .comparison_url_formatter(repo_info("https://git.example.com/team/project"));

            let url = formatter.format_comparison_url("a@v1.0.0", "a@v1.0.1");

            assert_eq!(
                url.as_deref(),
                Some("https://git.example.com/team/project/compare/a@v1.0.0..a@v1.0.1")
            );
        }

        #[test]
        fn ignores_blank_template() {
            let formatter = config_with_template(Some("   "))
                .comparison_url_formatter(repo_info("https://github.com/owner/repo"));

            let url = formatter.format_comparison_url("a@v1.0.0", "a@v1.0.1");

            assert_eq!(
                url.as_deref(),
                Some("https://github.com/owner/repo/compare/a@v1.0.0...a@v1.0.1")
            );
        }

        #[test]
        fn falls_back_to_forge_without_template() {
            let formatter = config_with_template(None)
                .comparison_url_formatter(repo_info("https://github.com/owner/repo"));

            let url = formatter.format_comparison_url("a@v1.0.0", "a@v1.0.1");

            assert_eq!(
                url.as_deref(),
                Some("https://github.com/owner/repo/compare/a@v1.0.0...a@v1.0.1")
            );
        }
    }
}
