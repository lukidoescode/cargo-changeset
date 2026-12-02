use std::collections::HashSet;
use std::path::PathBuf;

use changeset_core::{BumpType, Changeset, PackageInfo};
use changeset_project::WorkspaceDependencyGraph;
use changeset_version::max_bump_type;
use derive_builder::Builder;
use gset::Getset;
use indexmap::IndexMap;

use crate::planner::VersionPlanner;
use crate::traits::{
    AdditionalPackageDiscoverer, ChangesetReader, DependencyGraphProvider, InheritedVersionChecker,
};
use crate::types::PackageVersion;
use crate::{LoadedProject, Result};

#[derive(Builder, Getset, Default)]
#[builder(default)]
pub struct StatusOutput {
    #[getset(get, vis = "pub")]
    pub(crate) changesets: Vec<Changeset>,
    #[getset(get, vis = "pub")]
    pub(crate) changeset_files: Vec<PathBuf>,
    #[getset(get, vis = "pub")]
    pub(crate) projected_releases: Vec<PackageVersion>,
    #[getset(get, vis = "pub")]
    pub(crate) bumps_by_package: IndexMap<String, Vec<BumpType>>,
    #[getset(get, vis = "pub")]
    pub(crate) none_bump_packages: Vec<String>,
    #[getset(get, vis = "pub")]
    pub(crate) unchanged_packages: Vec<PackageInfo>,
    #[getset(get, vis = "pub")]
    pub(crate) packages_with_inherited_versions: Vec<String>,
    #[getset(get, vis = "pub")]
    pub(crate) unknown_packages: Vec<String>,
    #[getset(get, vis = "pub")]
    pub(crate) consumed_prerelease_changesets: Vec<(PathBuf, String)>,
    #[getset(get, vis = "pub")]
    pub(crate) uncovered_dependents: Vec<(String, Vec<String>)>,
}

pub struct StatusOperation<P, R, I> {
    project_provider: P,
    changeset_reader: R,
    inherited_checker: I,
}

impl<P, R, I> StatusOperation<P, R, I>
where
    P: AdditionalPackageDiscoverer + DependencyGraphProvider,
    R: ChangesetReader,
    I: InheritedVersionChecker,
{
    pub fn new(project_provider: P, changeset_reader: R, inherited_checker: I) -> Self {
        Self {
            project_provider,
            changeset_reader,
            inherited_checker,
        }
    }

    /// # Errors
    ///
    /// Returns an error if additional packages or the dependency graph cannot be
    /// resolved, or if changeset files or manifests cannot be read.
    pub fn execute(&self, loaded: &LoadedProject) -> Result<StatusOutput> {
        let project = loaded.project();
        let root_config = loaded.root_config();
        let additional =
            super::discover_additional_packages_if_workspace(&self.project_provider, loaded)?;
        let all_packages = super::chain_packages(project.packages(), additional);

        let changeset_dir = loaded.changeset_dir();
        let changeset_files = self.changeset_reader.list_changesets(&changeset_dir)?;

        let mut changesets = Vec::new();
        for path in &changeset_files {
            let changeset = self.changeset_reader.read_changeset(path)?;
            changesets.push(changeset);
        }

        let changesets = crate::none_bump::apply_none_bump_behavior(
            changesets,
            root_config.none_bump_behavior(),
            root_config.none_bump_promote_message_template(),
        )?;

        let consumed_changeset_paths = self
            .changeset_reader
            .list_consumed_changesets(&changeset_dir)?;
        let consumed_prerelease_changesets =
            Self::collect_consumed_changesets(&self.changeset_reader, &consumed_changeset_paths)?;

        let bumps_by_package = VersionPlanner::aggregate_bumps(&changesets);

        let plan = VersionPlanner::plan_releases_with_behavior(
            &changesets,
            &all_packages,
            None,
            root_config.zero_version_behavior(),
        )?;

        let graph = self.project_provider.build_dependency_graph(project)?;

        let projected_releases = super::release::expand_with_reverse_dependencies(
            plan.releases().clone(),
            &graph,
            &all_packages,
            root_config.zero_version_behavior(),
        )?;

        let (_, unchanged_packages) =
            VersionPlanner::partition_packages(&changesets, &all_packages);

        let packages_with_inherited_versions = self
            .inherited_checker
            .find_packages_with_inherited_versions(project.packages())?;

        let mut none_bump_packages: Vec<String> = bumps_by_package
            .iter()
            .filter(|(_, bumps)| max_bump_type(bumps).is_some_and(|b| b.is_noop()))
            .map(|(name, _)| name.clone())
            .collect();
        none_bump_packages.sort();

        let uncovered_dependents =
            Self::compute_uncovered_dependents(&graph, &projected_releases, &none_bump_packages);

        Ok(StatusOutput {
            changesets,
            changeset_files,
            projected_releases,
            bumps_by_package,
            none_bump_packages,
            unchanged_packages,
            packages_with_inherited_versions,
            unknown_packages: plan.unknown_packages().clone(),
            consumed_prerelease_changesets,
            uncovered_dependents,
        })
    }

    fn compute_uncovered_dependents(
        graph: &WorkspaceDependencyGraph,
        releases: &[PackageVersion],
        none_bump_packages: &[String],
    ) -> Vec<(String, Vec<String>)> {
        let covered: Vec<String> = releases
            .iter()
            .map(|r| r.name().clone())
            .chain(none_bump_packages.iter().cloned())
            .collect();

        let covered_refs: Vec<&str> = covered.iter().map(String::as_str).collect();
        let uncovered_set = graph.transitive_dependents_of_set(&covered_refs);

        let covered_set: HashSet<&str> = covered_refs.iter().copied().collect();

        let mut result: Vec<(String, Vec<String>)> = uncovered_set
            .into_iter()
            .map(|dep_name| {
                let direct_deps = graph.direct_dependencies(dep_name);
                let mut relevant: Vec<String> = direct_deps
                    .into_iter()
                    .filter(|d| covered_set.contains(d))
                    .map(str::to_string)
                    .collect();
                relevant.sort();
                (dep_name.to_string(), relevant)
            })
            .collect();

        result.retain(|(_, deps)| !deps.is_empty());
        result.sort_by(|(a, _), (b, _)| a.cmp(b));

        result
    }

    fn collect_consumed_changesets(
        reader: &R,
        paths: &[PathBuf],
    ) -> Result<Vec<(PathBuf, String)>> {
        let mut consumed = Vec::new();
        for path in paths {
            let changeset = reader.read_changeset(path)?;
            if let Some(version) = changeset.consumed_for_prerelease().cloned() {
                consumed.push((path.clone(), version));
            }
        }
        Ok(consumed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mocks::{
        FailingInheritedVersionChecker, MockChangesetReader, MockInheritedVersionChecker,
        MockProjectProvider, make_changeset, make_package,
    };
    use crate::traits::DependencyGraphProvider;
    use changeset_core::BumpType;
    use semver::Version;
    use std::path::PathBuf;

    fn make_operation<P, R>(
        project_provider: P,
        changeset_reader: R,
    ) -> StatusOperation<P, R, MockInheritedVersionChecker>
    where
        P: AdditionalPackageDiscoverer + DependencyGraphProvider,
        R: ChangesetReader,
    {
        StatusOperation::new(
            project_provider,
            changeset_reader,
            MockInheritedVersionChecker::new(),
        )
    }

    #[test]
    fn returns_empty_when_no_changesets() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0");
        let loaded = project_provider.loaded_project();
        let changeset_reader = MockChangesetReader::new();

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation
            .execute(&loaded)
            .expect("StatusOperation failed for project with no changesets");

        assert_eq!(result.changesets(), &[]);
        assert_eq!(result.changeset_files(), &Vec::<PathBuf>::new());
        assert_eq!(result.projected_releases(), &[]);
        assert!(result.bumps_by_package().is_empty());
        assert_eq!(result.unchanged_packages().len(), 1);
        assert_eq!(result.unchanged_packages()[0].name(), "my-crate");
        assert_eq!(
            result.packages_with_inherited_versions(),
            &Vec::<String>::new()
        );
        assert_eq!(result.unknown_packages(), &Vec::<String>::new());
    }

    #[test]
    fn collects_changesets_and_projected_releases() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0");
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("my-crate", BumpType::Minor, "Add feature");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/test.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation
            .execute(&loaded)
            .expect("StatusOperation failed to collect changesets");

        assert_eq!(result.changesets().len(), 1);
        assert_eq!(result.changeset_files().len(), 1);
        assert!(result.bumps_by_package().contains_key("my-crate"));
        assert_eq!(result.bumps_by_package()["my-crate"], vec![BumpType::Minor]);
        assert_eq!(result.unchanged_packages(), &[]);

        assert_eq!(result.projected_releases().len(), 1);
        let release = &result.projected_releases()[0];
        assert_eq!(release.name(), "my-crate");
        assert_eq!(*release.current_version(), Version::new(1, 0, 0));
        assert_eq!(*release.new_version(), Version::new(1, 1, 0));
        assert_eq!(release.bump_type(), BumpType::Minor);
    }

    #[test]
    fn aggregates_multiple_changesets_for_same_package() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0");
        let loaded = project_provider.loaded_project();

        let changeset1 = make_changeset("my-crate", BumpType::Patch, "Fix bug");
        let changeset2 = make_changeset("my-crate", BumpType::Minor, "Add feature");

        let changeset_reader = MockChangesetReader::new().with_changesets(vec![
            (PathBuf::from(".changeset/changesets/fix.md"), changeset1),
            (
                PathBuf::from(".changeset/changesets/feature.md"),
                changeset2,
            ),
        ]);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation
            .execute(&loaded)
            .expect("StatusOperation failed to aggregate multiple changesets");

        assert_eq!(result.changesets().len(), 2);
        assert_eq!(result.bumps_by_package()["my-crate"].len(), 2);
        assert!(result.bumps_by_package()["my-crate"].contains(&BumpType::Patch));
        assert!(result.bumps_by_package()["my-crate"].contains(&BumpType::Minor));

        assert_eq!(result.projected_releases().len(), 1);
        let release = &result.projected_releases()[0];
        assert_eq!(*release.new_version(), Version::new(1, 1, 0));
        assert_eq!(release.bump_type(), BumpType::Minor);
    }

    #[test]
    fn identifies_unchanged_packages_in_workspace() {
        let project_provider =
            MockProjectProvider::workspace(vec![("crate-a", "1.0.0"), ("crate-b", "2.0.0")]);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("crate-a", BumpType::Patch, "Fix crate-a");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/test.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation
            .execute(&loaded)
            .expect("StatusOperation failed to identify unchanged packages");

        assert_eq!(result.unchanged_packages().len(), 1);
        assert_eq!(result.unchanged_packages()[0].name(), "crate-b");
    }

    #[test]
    fn detects_packages_with_inherited_versions() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0");
        let loaded = project_provider.loaded_project();
        let changeset = make_changeset("my-crate", BumpType::Patch, "Fix");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/fix.md"), changeset);

        let inherited_checker = MockInheritedVersionChecker::new()
            .with_inherited(vec![PathBuf::from("/mock/project/Cargo.toml")]);

        let operation = StatusOperation::new(project_provider, changeset_reader, inherited_checker);

        let result = operation
            .execute(&loaded)
            .expect("StatusOperation failed to detect inherited versions");

        assert_eq!(
            result.packages_with_inherited_versions(),
            &vec!["my-crate".to_string()]
        );
    }

    #[test]
    fn collects_unknown_packages_as_warning() {
        let project_provider = MockProjectProvider::single_package("known-crate", "1.0.0");
        let loaded = project_provider.loaded_project();
        let changeset = make_changeset("unknown-crate", BumpType::Patch, "Fix");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/fix.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation
            .execute(&loaded)
            .expect("StatusOperation failed to collect unknown packages");

        assert_eq!(result.projected_releases(), &[]);
        assert_eq!(
            result.unknown_packages(),
            &vec!["unknown-crate".to_string()]
        );
    }

    #[test]
    fn projected_releases_match_version_planner_output() {
        let project_provider =
            MockProjectProvider::workspace(vec![("crate-a", "1.0.0"), ("crate-b", "2.5.3")]);
        let loaded = project_provider.loaded_project();

        let changeset1 = make_changeset("crate-a", BumpType::Minor, "Add feature");
        let changeset2 = make_changeset("crate-b", BumpType::Major, "Breaking change");

        let changeset_reader = MockChangesetReader::new().with_changesets(vec![
            (
                PathBuf::from(".changeset/changesets/feature.md"),
                changeset1,
            ),
            (
                PathBuf::from(".changeset/changesets/breaking.md"),
                changeset2,
            ),
        ]);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(result.projected_releases().len(), 2);

        let release_a = result
            .projected_releases()
            .iter()
            .find(|r| r.name() == "crate-a")
            .expect("crate-a should be in releases");
        assert_eq!(*release_a.current_version(), Version::new(1, 0, 0));
        assert_eq!(*release_a.new_version(), Version::new(1, 1, 0));

        let release_b = result
            .projected_releases()
            .iter()
            .find(|r| r.name() == "crate-b")
            .expect("crate-b should be in releases");
        assert_eq!(*release_b.current_version(), Version::new(2, 5, 3));
        assert_eq!(*release_b.new_version(), Version::new(3, 0, 0));
    }

    #[test]
    fn propagates_inherited_version_checker_errors() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0");
        let loaded = project_provider.loaded_project();
        let changeset_reader = MockChangesetReader::new();

        let operation = StatusOperation::new(
            project_provider,
            changeset_reader,
            FailingInheritedVersionChecker,
        );

        let result = operation.execute(&loaded);

        assert!(result.is_err());
    }

    #[test]
    fn returns_empty_consumed_changesets_when_none_exist() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0");
        let loaded = project_provider.loaded_project();
        let changeset_reader = MockChangesetReader::new();

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(result.consumed_prerelease_changesets(), &[]);
    }

    #[test]
    fn collects_consumed_prerelease_changesets() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0");
        let loaded = project_provider.loaded_project();

        let mut consumed_changeset = make_changeset("my-crate", BumpType::Patch, "Fix bug");
        consumed_changeset.set_consumed_for_prerelease(Some("1.0.1-alpha.1".to_string()));

        let changeset_reader = MockChangesetReader::new().with_changeset(
            PathBuf::from(".changeset/changesets/fix-bug.md"),
            consumed_changeset,
        );

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(result.changeset_files(), &Vec::<PathBuf>::new());
        assert_eq!(result.changesets(), &[]);
        assert_eq!(result.consumed_prerelease_changesets().len(), 1);
        assert_eq!(
            result.consumed_prerelease_changesets()[0].0,
            PathBuf::from(".changeset/changesets/fix-bug.md")
        );
        assert_eq!(
            result.consumed_prerelease_changesets()[0].1,
            "1.0.1-alpha.1"
        );
    }

    #[test]
    fn separates_pending_and_consumed_changesets() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0");
        let loaded = project_provider.loaded_project();

        let pending_changeset = make_changeset("my-crate", BumpType::Minor, "Add feature");

        let mut consumed_changeset = make_changeset("my-crate", BumpType::Patch, "Fix bug");
        consumed_changeset.set_consumed_for_prerelease(Some("1.0.1-alpha.1".to_string()));

        let changeset_reader = MockChangesetReader::new().with_changesets(vec![
            (
                PathBuf::from(".changeset/changesets/feature.md"),
                pending_changeset,
            ),
            (
                PathBuf::from(".changeset/changesets/fix.md"),
                consumed_changeset,
            ),
        ]);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(result.changeset_files().len(), 1);
        assert_eq!(
            result.changeset_files()[0],
            PathBuf::from(".changeset/changesets/feature.md")
        );

        assert_eq!(result.changesets().len(), 1);
        assert_eq!(result.changesets()[0].summary(), "Add feature");

        assert_eq!(result.consumed_prerelease_changesets().len(), 1);
        assert_eq!(
            result.consumed_prerelease_changesets()[0].0,
            PathBuf::from(".changeset/changesets/fix.md")
        );
        assert_eq!(
            result.consumed_prerelease_changesets()[0].1,
            "1.0.1-alpha.1"
        );
    }

    #[test]
    fn collects_multiple_consumed_changesets_with_different_versions() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0");
        let loaded = project_provider.loaded_project();

        let mut consumed1 = make_changeset("my-crate", BumpType::Patch, "Fix bug 1");
        consumed1.set_consumed_for_prerelease(Some("1.0.1-alpha.1".to_string()));

        let mut consumed2 = make_changeset("my-crate", BumpType::Patch, "Fix bug 2");
        consumed2.set_consumed_for_prerelease(Some("1.0.1-alpha.2".to_string()));

        let changeset_reader = MockChangesetReader::new().with_changesets(vec![
            (PathBuf::from(".changeset/changesets/fix1.md"), consumed1),
            (PathBuf::from(".changeset/changesets/fix2.md"), consumed2),
        ]);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(result.changeset_files(), &Vec::<PathBuf>::new());
        assert_eq!(result.consumed_prerelease_changesets().len(), 2);

        let versions: Vec<&str> = result
            .consumed_prerelease_changesets()
            .iter()
            .map(|(_, v)| v.as_str())
            .collect();
        assert!(versions.contains(&"1.0.1-alpha.1"));
        assert!(versions.contains(&"1.0.1-alpha.2"));
    }

    #[test]
    fn dependents_auto_bumped_for_workspace_with_dependencies() {
        let project_provider =
            MockProjectProvider::workspace(vec![("core", "1.0.0"), ("app", "1.0.0")])
                .with_dependency_edges(vec![("app", "core")]);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("core", BumpType::Patch, "Fix core");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/fix.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert!(
            result.uncovered_dependents().is_empty(),
            "dependents are auto-bumped, none should be uncovered"
        );

        let app_release = result
            .projected_releases()
            .iter()
            .find(|r| r.name() == "app")
            .expect("app should be auto-bumped into projected releases");
        assert!(app_release.auto_bumped());
        assert_eq!(app_release.bump_type(), BumpType::Patch);
    }

    #[test]
    fn covered_dependents_not_listed_as_uncovered() {
        let project_provider =
            MockProjectProvider::workspace(vec![("core", "1.0.0"), ("app", "1.0.0")])
                .with_dependency_edges(vec![("app", "core")]);
        let loaded = project_provider.loaded_project();

        let changeset1 = make_changeset("core", BumpType::Patch, "Fix core");
        let changeset2 = make_changeset("app", BumpType::Patch, "Fix app");
        let changeset_reader = MockChangesetReader::new().with_changesets(vec![
            (
                PathBuf::from(".changeset/changesets/fix-core.md"),
                changeset1,
            ),
            (
                PathBuf::from(".changeset/changesets/fix-app.md"),
                changeset2,
            ),
        ]);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert!(
            result.uncovered_dependents().is_empty(),
            "all dependents are covered, none should appear"
        );
    }

    #[test]
    fn single_package_has_no_uncovered_dependents() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0");
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("my-crate", BumpType::Patch, "Fix");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/fix.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(result.uncovered_dependents(), &[]);
    }

    #[test]
    fn no_changesets_means_no_uncovered_dependents() {
        let project_provider =
            MockProjectProvider::workspace(vec![("core", "1.0.0"), ("app", "1.0.0")])
                .with_dependency_edges(vec![("app", "core")]);
        let loaded = project_provider.loaded_project();

        let changeset_reader = MockChangesetReader::new();

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(result.uncovered_dependents(), &[]);
    }

    #[test]
    fn multiple_dependents_auto_bumped() {
        let project_provider = MockProjectProvider::workspace(vec![
            ("core", "1.0.0"),
            ("zebra", "1.0.0"),
            ("alpha", "1.0.0"),
        ])
        .with_dependency_edges(vec![("zebra", "core"), ("alpha", "core")]);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("core", BumpType::Patch, "Fix core");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/fix.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert!(
            result.uncovered_dependents().is_empty(),
            "all dependents are auto-bumped"
        );

        let auto_bumped: Vec<&str> = result
            .projected_releases()
            .iter()
            .filter(|r| r.auto_bumped())
            .map(|r| r.name().as_str())
            .collect();
        assert!(auto_bumped.contains(&"alpha"));
        assert!(auto_bumped.contains(&"zebra"));
    }

    #[test]
    fn transitive_chain_auto_bumps_all_dependents() {
        let project_provider =
            MockProjectProvider::workspace(vec![("a", "1.0.0"), ("b", "1.0.0"), ("c", "1.0.0")])
                .with_dependency_edges(vec![("a", "b"), ("b", "c")]);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("c", BumpType::Patch, "Fix c");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/fix.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert!(
            result.uncovered_dependents().is_empty(),
            "all transitive dependents are auto-bumped"
        );

        let auto_bumped: Vec<&str> = result
            .projected_releases()
            .iter()
            .filter(|r| r.auto_bumped())
            .map(|r| r.name().as_str())
            .collect();
        assert!(auto_bumped.contains(&"a"));
        assert!(auto_bumped.contains(&"b"));
    }

    #[test]
    fn auto_bumped_dependents_appear_in_projected_releases() {
        let project_provider =
            MockProjectProvider::workspace(vec![("core", "1.0.0"), ("app", "1.0.0")])
                .with_dependency_edges(vec![("app", "core")]);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("core", BumpType::Minor, "Add feature to core");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/feature.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(result.projected_releases().len(), 2);

        let core_release = result
            .projected_releases()
            .iter()
            .find(|r| r.name() == "core")
            .expect("core should be in projected releases");
        assert_eq!(*core_release.new_version(), Version::new(1, 1, 0));
        assert!(!core_release.auto_bumped());

        let app_release = result
            .projected_releases()
            .iter()
            .find(|r| r.name() == "app")
            .expect("app should be auto-bumped into projected releases");
        assert_eq!(*app_release.new_version(), Version::new(1, 0, 1));
        assert_eq!(app_release.bump_type(), BumpType::Patch);
        assert!(app_release.auto_bumped());
    }

    #[test]
    fn none_bump_dependent_excluded_from_uncovered() {
        let project_provider =
            MockProjectProvider::workspace(vec![("core", "1.0.0"), ("app", "1.0.0")])
                .with_dependency_edges(vec![("app", "core")]);
        let loaded = project_provider.loaded_project();

        let changeset1 = make_changeset("core", BumpType::Patch, "Fix core");
        let changeset2 = make_changeset("app", BumpType::None, "No version bump for app");
        let changeset_reader = MockChangesetReader::new().with_changesets(vec![
            (
                PathBuf::from(".changeset/changesets/fix-core.md"),
                changeset1,
            ),
            (
                PathBuf::from(".changeset/changesets/none-app.md"),
                changeset2,
            ),
        ]);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert!(
            result.uncovered_dependents().is_empty(),
            "app is covered by a none-bump changeset and should not appear as uncovered"
        );
    }

    #[test]
    fn promote_to_patch_shows_patch_not_none() {
        use changeset_core::NoneBumpBehavior;
        use changeset_project::RootChangesetConfig;

        let custom_config = RootChangesetConfig::default()
            .with_none_bump_behavior(NoneBumpBehavior::PromoteToPatch);
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0")
            .with_root_config(custom_config);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("my-crate", BumpType::None, "Internal refactor");
        let changeset_reader = MockChangesetReader::new().with_changeset(
            PathBuf::from(".changeset/changesets/refactor.md"),
            changeset,
        );

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert!(
            result.none_bump_packages().is_empty(),
            "promoted None bumps should not appear in none_bump_packages"
        );
        assert_eq!(result.projected_releases().len(), 1);
        assert_eq!(result.projected_releases()[0].bump_type(), BumpType::Patch);
    }

    #[test]
    fn disallow_errors_in_status() {
        use changeset_core::NoneBumpBehavior;
        use changeset_project::RootChangesetConfig;

        let custom_config =
            RootChangesetConfig::default().with_none_bump_behavior(NoneBumpBehavior::Disallow);
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0")
            .with_root_config(custom_config);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("my-crate", BumpType::None, "Internal refactor");
        let changeset_reader = MockChangesetReader::new().with_changeset(
            PathBuf::from(".changeset/changesets/refactor.md"),
            changeset,
        );

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded);

        assert!(matches!(
            result,
            Err(crate::error::OperationError::NoneBumpDisallowed { .. })
        ));
    }

    #[test]
    fn allow_passes_none_bumps_through() {
        use changeset_core::NoneBumpBehavior;
        use changeset_project::RootChangesetConfig;

        let custom_config =
            RootChangesetConfig::default().with_none_bump_behavior(NoneBumpBehavior::Allow);
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0")
            .with_root_config(custom_config);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("my-crate", BumpType::None, "Internal refactor");
        let changeset_reader = MockChangesetReader::new().with_changeset(
            PathBuf::from(".changeset/changesets/refactor.md"),
            changeset,
        );

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert!(
            result
                .none_bump_packages()
                .contains(&"my-crate".to_string()),
            "my-crate should appear in none_bump_packages with Allow behavior"
        );
        assert!(
            result.projected_releases().is_empty(),
            "None bump with Allow should not produce projected releases"
        );
    }

    #[test]
    fn status_includes_additional_package_in_projected_releases() {
        let project_provider = MockProjectProvider::workspace(vec![("core", "1.0.0")])
            .with_additional_packages(vec![make_package("helm-chart", "1.0.0")]);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("helm-chart", BumpType::Patch, "Fix chart template");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/fix.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        let release = result
            .projected_releases()
            .iter()
            .find(|r| r.name() == "helm-chart")
            .expect("helm-chart should be in projected releases");
        assert_eq!(*release.current_version(), Version::new(1, 0, 0));
        assert_eq!(*release.new_version(), Version::new(1, 0, 1));
        assert_eq!(release.bump_type(), BumpType::Patch);

        assert!(
            result
                .unchanged_packages()
                .iter()
                .any(|p| p.name() == "core"),
            "core should be in unchanged packages"
        );
    }

    #[test]
    fn status_lists_additional_package_in_unchanged_when_no_changeset() {
        let project_provider = MockProjectProvider::workspace(vec![("core", "1.0.0")])
            .with_additional_packages(vec![make_package("helm-chart", "1.0.0")]);
        let loaded = project_provider.loaded_project();
        let changeset_reader = MockChangesetReader::new();

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(result.unchanged_packages().len(), 2);
        let names: Vec<&str> = result
            .unchanged_packages()
            .iter()
            .map(|p| p.name().as_str())
            .collect();
        assert!(names.contains(&"core"));
        assert!(names.contains(&"helm-chart"));
    }

    #[test]
    fn additional_packages_not_expanded_as_transitive_dependents() {
        let project_provider =
            MockProjectProvider::workspace(vec![("core", "1.0.0"), ("app", "1.0.0")])
                .with_dependency_edges(vec![("app", "core")])
                .with_additional_packages(vec![make_package("helm-chart", "1.0.0")]);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("core", BumpType::Patch, "Fix core");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/fix.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert!(
            result
                .projected_releases()
                .iter()
                .any(|r| r.name() == "app" && r.auto_bumped()),
            "app should be auto-bumped via dependency graph"
        );
        assert!(
            !result
                .projected_releases()
                .iter()
                .any(|r| r.name() == "helm-chart"),
            "helm-chart should not appear in projected releases"
        );
        assert!(
            result
                .unchanged_packages()
                .iter()
                .any(|p| p.name() == "helm-chart"),
            "helm-chart should be in unchanged packages"
        );
    }

    #[test]
    fn additional_packages_with_changesets_dont_affect_rust_dependency_expansion() {
        let project_provider =
            MockProjectProvider::workspace(vec![("core", "1.0.0"), ("app", "1.0.0")])
                .with_dependency_edges(vec![("app", "core")])
                .with_additional_packages(vec![make_package("helm-chart", "1.0.0")]);
        let loaded = project_provider.loaded_project();

        let changeset = make_changeset("helm-chart", BumpType::Minor, "Add new endpoint");
        let changeset_reader = MockChangesetReader::new()
            .with_changeset(PathBuf::from(".changeset/changesets/feature.md"), changeset);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(
            result.projected_releases().len(),
            1,
            "only helm-chart should be in projected releases"
        );
        assert_eq!(result.projected_releases()[0].name(), "helm-chart");

        let unchanged_names: Vec<&str> = result
            .unchanged_packages()
            .iter()
            .map(|p| p.name().as_str())
            .collect();
        assert!(unchanged_names.contains(&"core"));
        assert!(unchanged_names.contains(&"app"));
    }

    #[test]
    fn mixed_rust_and_additional_packages_with_changesets() {
        let project_provider = MockProjectProvider::workspace(vec![("core", "1.0.0")])
            .with_additional_packages(vec![make_package("helm-chart", "2.0.0")]);
        let loaded = project_provider.loaded_project();

        let changeset1 = make_changeset("core", BumpType::Patch, "Fix core");
        let changeset2 = make_changeset("helm-chart", BumpType::Minor, "Add endpoint");
        let changeset_reader = MockChangesetReader::new().with_changesets(vec![
            (PathBuf::from(".changeset/changesets/fix.md"), changeset1),
            (
                PathBuf::from(".changeset/changesets/feature.md"),
                changeset2,
            ),
        ]);

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation.execute(&loaded).expect("StatusOperation failed");

        assert_eq!(result.projected_releases().len(), 2);

        let core_release = result
            .projected_releases()
            .iter()
            .find(|r| r.name() == "core")
            .expect("core should be in projected releases");
        assert_eq!(*core_release.new_version(), Version::new(1, 0, 1));

        let helm_release = result
            .projected_releases()
            .iter()
            .find(|r| r.name() == "helm-chart")
            .expect("helm-chart should be in projected releases");
        assert_eq!(*helm_release.new_version(), Version::new(2, 1, 0));

        assert_eq!(result.unchanged_packages(), &[]);
    }

    #[test]
    fn single_package_never_calls_discover_additional_packages() {
        let project_provider = MockProjectProvider::single_package("my-crate", "1.0.0")
            .with_fail_on_discover_additional();
        let loaded = project_provider.loaded_project();
        let changeset_reader = MockChangesetReader::new();

        let operation = make_operation(project_provider, changeset_reader);

        let result = operation
            .execute(&loaded)
            .expect("single-package should succeed without calling discover_additional_packages");

        assert_eq!(result.changesets(), &[]);
    }
}
