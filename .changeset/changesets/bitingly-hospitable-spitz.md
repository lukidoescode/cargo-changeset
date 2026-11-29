---
changeset-changelog: major
---
`Changelog::add_release` now takes the comparison URL instead of repository info and a previous version, so callers decide which tag names the link uses; `expand_comparison_template` is no longer public, use `ChangelogConfig::comparison_url_formatter` or `TemplateComparisonUrl` instead
