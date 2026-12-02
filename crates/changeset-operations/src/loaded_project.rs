use std::collections::HashMap;
use std::path::{Path, PathBuf};

use changeset_project::{CargoProject, PackageChangesetConfig, RootChangesetConfig};
use gset::Getset;

use crate::Result;
use crate::traits::ProjectLoader;

#[derive(Debug, Getset)]
pub struct LoadedProject {
    #[getset(get, vis = "pub")]
    project: CargoProject,
    #[getset(get, vis = "pub")]
    root_config: RootChangesetConfig,
    #[getset(get, vis = "pub")]
    package_configs: HashMap<String, PackageChangesetConfig>,
}

impl LoadedProject {
    #[must_use]
    pub fn new(
        project: CargoProject,
        root_config: RootChangesetConfig,
        package_configs: HashMap<String, PackageChangesetConfig>,
    ) -> Self {
        Self {
            project,
            root_config,
            package_configs,
        }
    }

    /// Discovers the project containing `start_path` and loads its changeset configuration.
    ///
    /// # Errors
    ///
    /// Returns an error if no project can be found from `start_path` or if its
    /// configuration cannot be loaded.
    pub fn load<P: ProjectLoader>(provider: &P, start_path: &Path) -> Result<Self> {
        let project = provider.discover_project(start_path)?;
        let (root_config, package_configs) = provider.load_configs(&project)?;
        Ok(Self::new(project, root_config, package_configs))
    }

    /// Returns the configured changeset directory, resolved against the project root.
    /// The directory is not guaranteed to exist.
    #[must_use]
    pub fn changeset_dir(&self) -> PathBuf {
        self.project.root().join(self.root_config.changeset_dir())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use anyhow::Result;
    use changeset_core::{NoneBumpBehavior, PackageInfo};
    use changeset_project::{
        CargoProject, PackageChangesetConfig, ProjectKind, RootChangesetConfig,
    };
    use semver::Version;

    use super::LoadedProject;
    use crate::traits::ProjectLoader;

    struct StubProvider;

    impl ProjectLoader for StubProvider {
        fn discover_project(&self, start_path: &Path) -> crate::Result<CargoProject> {
            Ok(CargoProject::new(
                start_path.to_path_buf(),
                ProjectKind::VirtualWorkspace,
                vec![PackageInfo::new(
                    String::from("crate-a"),
                    Version::new(1, 2, 3),
                    start_path.join("crates/crate-a"),
                )],
            ))
        }

        fn load_configs(
            &self,
            project: &CargoProject,
        ) -> crate::Result<(RootChangesetConfig, HashMap<String, PackageChangesetConfig>)> {
            let package_configs = project
                .packages()
                .iter()
                .map(|package| (package.name().clone(), PackageChangesetConfig::default()))
                .collect();
            let root_config =
                RootChangesetConfig::default().with_none_bump_behavior(NoneBumpBehavior::Disallow);
            Ok((root_config, package_configs))
        }
    }

    #[test]
    fn load_combines_discovered_project_with_its_configs() -> Result<()> {
        let loaded = LoadedProject::load(&StubProvider, Path::new("/stub/workspace"))?;

        assert_eq!(loaded.project().root(), Path::new("/stub/workspace"));
        assert_eq!(loaded.project().packages().len(), 1);
        assert_eq!(
            loaded.root_config().none_bump_behavior(),
            NoneBumpBehavior::Disallow
        );
        assert_eq!(loaded.package_configs().len(), 1);
        assert!(loaded.package_configs().contains_key("crate-a"));
        Ok(())
    }

    #[test]
    fn changeset_dir_defaults_to_dot_changeset_under_project_root() {
        let project = CargoProject::new(
            PathBuf::from("/stub/project"),
            ProjectKind::SinglePackage,
            Vec::new(),
        );

        let loaded = LoadedProject::new(project, RootChangesetConfig::default(), HashMap::new());

        assert_eq!(
            loaded.changeset_dir(),
            PathBuf::from("/stub/project/.changeset")
        );
    }
}
