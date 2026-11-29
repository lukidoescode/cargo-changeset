use changeset_project::{ProjectKind, TagFormat};
use semver::Version;

pub(super) trait ReleaseTagNamer: Send + Sync {
    fn tag_name(&self, package_name: &str, version: &Version) -> String;
}

pub(super) struct VersionOnlyTagNamer;

impl ReleaseTagNamer for VersionOnlyTagNamer {
    fn tag_name(&self, _package_name: &str, version: &Version) -> String {
        format!("v{version}")
    }
}

pub(super) struct CratePrefixedTagNamer;

impl ReleaseTagNamer for CratePrefixedTagNamer {
    fn tag_name(&self, package_name: &str, version: &Version) -> String {
        format!("{package_name}@v{version}")
    }
}

/// Workspaces always receive crate-prefixed tags, regardless of `tag_format`.
pub(super) fn tag_namer_for(
    tag_format: TagFormat,
    project_kind: &ProjectKind,
) -> &'static dyn ReleaseTagNamer {
    match (project_kind, tag_format) {
        (ProjectKind::SinglePackage, TagFormat::VersionOnly) => &VersionOnlyTagNamer,
        (ProjectKind::SinglePackage, TagFormat::CratePrefixed)
        | (ProjectKind::VirtualWorkspace | ProjectKind::WorkspaceWithRoot, _) => {
            &CratePrefixedTagNamer
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version_1_2_3() -> Version {
        Version::new(1, 2, 3)
    }

    #[test]
    fn version_only_namer_formats_v_prefixed_version() {
        assert_eq!(
            VersionOnlyTagNamer.tag_name("my-crate", &version_1_2_3()),
            "v1.2.3"
        );
    }

    #[test]
    fn crate_prefixed_namer_formats_package_at_v_version() {
        assert_eq!(
            CratePrefixedTagNamer.tag_name("my-crate", &version_1_2_3()),
            "my-crate@v1.2.3"
        );
    }

    #[test]
    fn single_package_with_version_only_format_uses_version_only() {
        let namer = tag_namer_for(TagFormat::VersionOnly, &ProjectKind::SinglePackage);

        assert_eq!(namer.tag_name("my-crate", &version_1_2_3()), "v1.2.3");
    }

    #[test]
    fn single_package_with_crate_prefixed_format_uses_crate_prefix() {
        let namer = tag_namer_for(TagFormat::CratePrefixed, &ProjectKind::SinglePackage);

        assert_eq!(
            namer.tag_name("my-crate", &version_1_2_3()),
            "my-crate@v1.2.3"
        );
    }

    #[test]
    fn virtual_workspace_always_uses_crate_prefix() {
        for tag_format in [TagFormat::VersionOnly, TagFormat::CratePrefixed] {
            let namer = tag_namer_for(tag_format, &ProjectKind::VirtualWorkspace);

            assert_eq!(
                namer.tag_name("my-crate", &version_1_2_3()),
                "my-crate@v1.2.3",
                "tag format {tag_format:?}"
            );
        }
    }

    #[test]
    fn workspace_with_root_always_uses_crate_prefix() {
        for tag_format in [TagFormat::VersionOnly, TagFormat::CratePrefixed] {
            let namer = tag_namer_for(tag_format, &ProjectKind::WorkspaceWithRoot);

            assert_eq!(
                namer.tag_name("my-crate", &version_1_2_3()),
                "my-crate@v1.2.3",
                "tag format {tag_format:?}"
            );
        }
    }
}
