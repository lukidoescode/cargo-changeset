use crate::forge::{RepositoryInfo, expand_comparison_template};

pub trait ComparisonUrlFormatter: Send + Sync {
    /// Returns the URL comparing `base_tag` with `target_tag`, or `None` when no URL can be
    /// formed for the repository.
    fn format_comparison_url(&self, base_tag: &str, target_tag: &str) -> Option<String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateComparisonUrl {
    template: String,
    repository: String,
}

impl TemplateComparisonUrl {
    /// Expands `{repository}` to `<owner>/<repo>` of `repository_info`, `{base}` and `{target}`
    /// to the given tags.
    #[must_use]
    pub fn for_repository(template: impl Into<String>, repository_info: &RepositoryInfo) -> Self {
        Self {
            template: template.into(),
            repository: format!("{}/{}", repository_info.owner(), repository_info.repo()),
        }
    }
}

impl ComparisonUrlFormatter for TemplateComparisonUrl {
    fn format_comparison_url(&self, base_tag: &str, target_tag: &str) -> Option<String> {
        Some(expand_comparison_template(
            &self.template,
            &self.repository,
            base_tag,
            target_tag,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(url: &str) -> RepositoryInfo {
        RepositoryInfo::from_url(url).expect("valid repository url")
    }

    #[test]
    fn template_expands_repository_base_and_target() {
        let formatter = TemplateComparisonUrl::for_repository(
            "https://forge.example.com/{repository}/compare/{base}...{target}",
            &repository("https://github.com/owner/repo"),
        );

        let url = formatter.format_comparison_url("v1.0.0", "v1.1.0");

        assert_eq!(
            url.as_deref(),
            Some("https://forge.example.com/owner/repo/compare/v1.0.0...v1.1.0")
        );
    }

    #[test]
    fn template_repository_is_owner_slash_repo() {
        let formatter = TemplateComparisonUrl::for_repository(
            "{repository}",
            &repository("https://gitlab.example.com/team/project.git"),
        );

        let url = formatter.format_comparison_url("a", "b");

        assert_eq!(url.as_deref(), Some("team/project"));
    }
}
