use std::collections::HashMap;
use std::path::{Path, PathBuf};

use changeset_project::{CargoProject, PackageChangesetConfig, RootChangesetConfig};
use gset::Getset;

use crate::Result;
use crate::traits::{ChangesetConfigLoader, ProjectDiscoverer};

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
    pub fn load<P>(provider: &P, start_path: &Path) -> Result<Self>
    where
        P: ProjectDiscoverer + ChangesetConfigLoader,
    {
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
        CargoProject, PackageChangesetConfig, ProjectKind, RootChangesetConfig, parse_root_config,
    };
    use semver::Version;
    use tempfile::TempDir;

    use super::LoadedProject;
    use crate::OperationError;
    use crate::traits::{ChangesetConfigLoader, ProjectDiscoverer};

    #[derive(Default)]
    struct StubProvider {
        fail_discovery: bool,
        fail_config_loading: bool,
    }

    impl ProjectDiscoverer for StubProvider {
        fn discover_project(&self, start_path: &Path) -> crate::Result<CargoProject> {
            if self.fail_discovery {
                return Err(OperationError::EmptyProject(start_path.to_path_buf()));
            }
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
    }

    impl ChangesetConfigLoader for StubProvider {
        fn load_configs(
            &self,
            project: &CargoProject,
        ) -> crate::Result<(RootChangesetConfig, HashMap<String, PackageChangesetConfig>)> {
            if self.fail_config_loading {
                return Err(OperationError::Io(std::io::Error::other(
                    "config loading failed",
                )));
            }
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
        let provider = StubProvider::default();

        let loaded = LoadedProject::load(&provider, Path::new("/stub/workspace"))?;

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
    fn load_propagates_discovery_error() {
        let provider = StubProvider {
            fail_discovery: true,
            ..StubProvider::default()
        };

        let result = LoadedProject::load(&provider, Path::new("/stub/workspace"));

        assert!(matches!(result, Err(OperationError::EmptyProject(_))));
    }

    #[test]
    fn load_propagates_config_error() {
        let provider = StubProvider {
            fail_config_loading: true,
            ..StubProvider::default()
        };

        let result = LoadedProject::load(&provider, Path::new("/stub/workspace"));

        assert!(matches!(result, Err(OperationError::Io(_))));
    }

    #[test]
    fn changeset_dir_joins_project_root_with_configured_dir() -> Result<()> {
        let dir = TempDir::new()?;
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"crate-a\"\nversion = \"1.0.0\"\n\n\
             [package.metadata.changeset]\nchangeset-dir = \"release-notes\"\n",
        )?;
        let project = CargoProject::new(
            dir.path().to_path_buf(),
            ProjectKind::SinglePackage,
            Vec::new(),
        );
        let root_config = parse_root_config(&project)?;

        let loaded = LoadedProject::new(project, root_config, HashMap::new());

        assert_eq!(loaded.changeset_dir(), dir.path().join("release-notes"));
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
