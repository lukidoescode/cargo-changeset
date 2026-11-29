mod add;
mod additional_packages;
mod changelog_aggregation;
mod init;
mod manage;
pub mod release;
mod status;
mod verify;
mod version_tracking_deps;

use std::borrow::Cow;

use changeset_core::PackageInfo;
use changeset_project::ProjectKind;

use crate::traits::AdditionalPackageDiscoverer;
use crate::{LoadedProject, Result};

pub use crate::planner::{ReleasePlan, VersionPlanner};
pub use add::{AddInput, AddOperation, AddResult};
pub use additional_packages::{
    AdditionalPackageAddInput, AdditionalPackageDirectAddOperation,
    AdditionalPackageDirectEditOperation, AdditionalPackageDirectRemoveOperation,
    AdditionalPackageEditInput, AdditionalPackageEvent, AdditionalPackageInteractiveAddOperation,
    AdditionalPackageInteractiveEditOperation, AdditionalPackageInteractiveRemoveOperation,
    AdditionalPackageListOperation, AdditionalPackageSummaryData,
};
pub use init::{
    InitDirectoryOperation, InitInput, InitInputBuilder, InitOperation, InitOutput, InitPlan,
    InteractiveInitPlanner, build_config_from_input,
};
pub use manage::{
    GraduationDirectInput, GraduationDirectOperation, GraduationEvent, GraduationManageOperation,
    PrereleaseDirectInput, PrereleaseDirectOperation, PrereleaseEvent, PrereleaseManageOperation,
};
pub use release::{
    ChangelogUpdate, CommitResult, GitOperationResult, InheritedVersionConversion, PackageVersion,
    ReleaseInput, ReleaseInputBuilder, ReleaseOperation, ReleaseOutcome, ReleaseOutput, TagResult,
};
pub use release::{
    PackageReleaseConfig, PackageReleaseConfigBuilder, ReleaseCliInput, ReleaseValidator,
    ValidatedReleaseConfig, ValidationError, ValidationErrors,
};
pub use status::{StatusOperation, StatusOutput, StatusOutputBuilder};
pub use verify::{VerifyInput, VerifyInputBuilder, VerifyOperation, VerifyOutcome, VerifyResult};
pub use version_tracking_deps::{
    VersionTrackingDependencyAddInput, VersionTrackingDependencyAddOperation,
    VersionTrackingDependencyEvent, VersionTrackingDependencyListOperation,
    VersionTrackingDependencyRemoveInput, VersionTrackingDependencyRemoveOperation,
    VersionTrackingDependencySummary,
};

pub(crate) fn discover_additional_packages_if_workspace<P: AdditionalPackageDiscoverer>(
    provider: &P,
    loaded: &LoadedProject,
) -> Result<Vec<PackageInfo>> {
    let project = loaded.project();
    if *project.kind() == ProjectKind::SinglePackage {
        return Ok(Vec::new());
    }
    provider.discover_additional_packages(project.root(), loaded.root_config())
}

pub(crate) fn chain_packages(
    cargo_packages: &[PackageInfo],
    additional_packages: Vec<PackageInfo>,
) -> Cow<'_, [PackageInfo]> {
    if additional_packages.is_empty() {
        return Cow::Borrowed(cargo_packages);
    }
    Cow::Owned(
        cargo_packages
            .iter()
            .cloned()
            .chain(additional_packages)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::path::PathBuf;

    use changeset_core::PackageInfo;
    use semver::Version;

    use super::chain_packages;

    fn package(name: &str) -> PackageInfo {
        PackageInfo::new(
            name.to_string(),
            Version::new(1, 0, 0),
            PathBuf::from("/mock").join(name),
        )
    }

    #[test]
    fn chain_packages_borrows_when_no_additional_packages() {
        let cargo_packages = vec![package("crate-a"), package("crate-b")];

        let chained = chain_packages(&cargo_packages, Vec::new());

        assert!(matches!(chained, Cow::Borrowed(_)));
        assert_eq!(chained.as_ref(), cargo_packages.as_slice());
    }

    #[test]
    fn chain_packages_appends_additional_packages() {
        let cargo_packages = vec![package("crate-a")];

        let chained = chain_packages(&cargo_packages, vec![package("helm-chart")]);

        assert!(matches!(chained, Cow::Owned(_)));
        let names: Vec<&str> = chained.iter().map(|p| p.name().as_str()).collect();
        assert_eq!(names, vec!["crate-a", "helm-chart"]);
    }
}
