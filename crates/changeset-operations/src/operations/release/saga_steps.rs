use std::marker::PhantomData;
use std::path::Path;

use changeset_core::CARGO_MANIFEST_FILENAME;
use changeset_saga::SagaStep;
use semver::Version;
use tracing::debug;

use super::context::ReleaseSagaContext;
use super::saga_data::{
    DependencyUpdate, InheritingPackage, ManifestUpdate, ReleaseSagaData,
    VersionTrackingWriteRecord,
};
use super::tag_naming::ReleaseTagNamer;
use super::{CommitResult, TagResult};
use crate::traits::{
    ChangelogWriter, ChangesetReader, ChangesetWriter, ExternalManifestVersionReader,
    ExternalManifestVersionWriter, GitCommitProvider, GitStagingProvider, GitTagProvider,
    LockfileUpdater, ManifestDependencyWriter, ManifestSnapshotIO, ManifestVersionWriter,
    ReleaseStateIO, WorkspaceVersionManager,
};
use crate::{ManifestRestoreFailure, OperationError};

macro_rules! saga_step_struct {
    ($name:ident) => {
        pub struct $name<G, M, RW, S, C> {
            _marker: PhantomData<(G, M, RW, S, C)>,
        }

        impl<G, M, RW, S, C> $name<G, M, RW, S, C> {
            #[must_use]
            pub fn new() -> Self {
                Self {
                    _marker: PhantomData,
                }
            }
        }

        impl<G, M, RW, S, C> Default for $name<G, M, RW, S, C> {
            fn default() -> Self {
                Self::new()
            }
        }
    };
}

saga_step_struct!(ConvertInheritedVersionsStep);

impl<G, M, RW, S, C> SagaStep for ConvertInheritedVersionsStep<G, M, RW, S, C>
where
    G: Send + Sync,
    M: ManifestVersionWriter + ManifestSnapshotIO,
    RW: Send + Sync,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "convert_inherited_versions"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        if let Some(conversion) = &input.workspace_version_conversion {
            for (index, package) in conversion.inheriting_packages.iter().enumerate() {
                if let Err(error) = convert_inherited_version(
                    ctx.manifest_writer(),
                    &package.manifest_path,
                    &conversion.workspace_version,
                ) {
                    let attempted = &conversion.inheriting_packages[..=index];
                    return Err(roll_back_conversion(
                        ctx.manifest_writer(),
                        attempted,
                        error,
                    ));
                }
            }
        }
        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        if let Some(conversion) = &input.workspace_version_conversion {
            debug!(
                count = conversion.inheriting_packages.len(),
                "restoring inheriting manifests from snapshots"
            );
            let failures =
                restore_manifest_snapshots(ctx.manifest_writer(), &conversion.inheriting_packages);
            if !failures.is_empty() {
                return Err(OperationError::ManifestRestoreFailed { failures });
            }
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore inherited workspace versions".to_string()
    }
}

saga_step_struct!(WriteManifestVersionsStep);

impl<G, M, RW, S, C> SagaStep for WriteManifestVersionsStep<G, M, RW, S, C>
where
    G: Send + Sync,
    M: ManifestVersionWriter + ExternalManifestVersionWriter,
    RW: Send + Sync,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "write_manifest_versions"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        mut input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        let mut manifest_updates = Vec::new();

        for release in input.planned_releases() {
            if let Some(additional_info) = input.additional_package_manifests().get(release.name())
            {
                let manifest_path = &additional_info.manifest_path;
                let format = additional_info.format;
                let version_field_path = &additional_info.version_field_path;

                ctx.manifest_writer().write_external_version(
                    manifest_path,
                    format,
                    version_field_path,
                    release.new_version(),
                )?;
                ctx.manifest_writer().verify_external_version(
                    manifest_path,
                    format,
                    version_field_path,
                    release.new_version(),
                )?;

                let update = ManifestUpdate {
                    manifest_path: manifest_path.clone(),
                    old_version: release.current_version().clone(),
                    new_version: release.new_version().clone(),
                    written: true,
                };
                debug!(
                    manifest = %update.manifest_path.display(),
                    old = %update.old_version,
                    new = %update.new_version,
                    written = update.written,
                    "updated external manifest version"
                );
                manifest_updates.push(update);
            } else if let Some(pkg_path) = input.package_paths().get(release.name()) {
                let manifest_path = pkg_path.join(CARGO_MANIFEST_FILENAME);
                ctx.manifest_writer()
                    .write_version(&manifest_path, release.new_version())?;
                ctx.manifest_writer()
                    .verify_version(&manifest_path, release.new_version())?;

                let update = ManifestUpdate {
                    manifest_path,
                    old_version: release.current_version().clone(),
                    new_version: release.new_version().clone(),
                    written: true,
                };
                debug!(
                    manifest = %update.manifest_path.display(),
                    old = %update.old_version,
                    new = %update.new_version,
                    written = update.written,
                    "updated manifest version"
                );
                manifest_updates.push(update);
            }
        }

        input.manifest_updates = manifest_updates;
        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        debug!(
            count = input.manifest_updates.len(),
            "rolling back manifest version updates"
        );
        for release in input.planned_releases() {
            if let Some(additional_info) = input.additional_package_manifests().get(release.name())
            {
                ctx.manifest_writer().restore_external_version(
                    &additional_info.manifest_path,
                    additional_info.format,
                    &additional_info.version_field_path,
                    &release.current_version().to_string(),
                )?;
            } else if let Some(pkg_path) = input.package_paths().get(release.name()) {
                let manifest_path = pkg_path.join(CARGO_MANIFEST_FILENAME);
                ctx.manifest_writer()
                    .write_version(&manifest_path, release.current_version())?;
            }
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore original package versions in manifest files".to_string()
    }
}

saga_step_struct!(UpdateDependencyVersionsStep);

impl<G, M, RW, S, C> SagaStep for UpdateDependencyVersionsStep<G, M, RW, S, C>
where
    G: Send + Sync,
    M: ManifestDependencyWriter,
    RW: Send + Sync,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "update_dependency_versions"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        mut input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        let mut dependency_updates = Vec::new();

        let mut manifest_paths: Vec<_> = input
            .package_paths()
            .iter()
            .filter(|(name, _)| {
                !input
                    .additional_package_manifests()
                    .contains_key(name.as_str())
            })
            .map(|(_, p)| p.join(CARGO_MANIFEST_FILENAME))
            .collect();
        manifest_paths.push(input.root_manifest_path().clone());

        let cargo_releases: Vec<_> = input
            .planned_releases()
            .iter()
            .filter(|r| !input.additional_package_manifests().contains_key(r.name()))
            .collect();

        for release in &cargo_releases {
            for manifest_path in &manifest_paths {
                let updated = ctx.manifest_writer().update_dependency_version(
                    manifest_path,
                    release.name(),
                    release.new_version(),
                )?;

                if updated {
                    let update = DependencyUpdate {
                        manifest_path: manifest_path.clone(),
                        dependency_name: release.name().clone(),
                        old_version: release.current_version().clone(),
                        new_version: release.new_version().clone(),
                    };
                    debug!(
                        manifest = %update.manifest_path.display(),
                        dependency = %update.dependency_name,
                        old = %update.old_version,
                        new = %update.new_version,
                        "updated dependency version"
                    );
                    dependency_updates.push(update);
                }
            }
        }

        input.dependency_updates = dependency_updates;
        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        debug!(
            count = input.dependency_updates.len(),
            "rolling back dependency version updates"
        );
        let mut manifest_paths: Vec<_> = input
            .package_paths()
            .iter()
            .filter(|(name, _)| {
                !input
                    .additional_package_manifests()
                    .contains_key(name.as_str())
            })
            .map(|(_, p)| p.join(CARGO_MANIFEST_FILENAME))
            .collect();
        manifest_paths.push(input.root_manifest_path().clone());

        let cargo_releases: Vec<_> = input
            .planned_releases()
            .iter()
            .filter(|r| !input.additional_package_manifests().contains_key(r.name()))
            .collect();

        for release in &cargo_releases {
            for manifest_path in &manifest_paths {
                ctx.manifest_writer().update_dependency_version(
                    manifest_path,
                    release.name(),
                    release.current_version(),
                )?;
            }
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore original dependency versions in Cargo.toml files".to_string()
    }
}

saga_step_struct!(WriteVersionTrackingStep);

impl<G, M, RW, S, C> SagaStep for WriteVersionTrackingStep<G, M, RW, S, C>
where
    G: Send + Sync,
    M: ExternalManifestVersionWriter + ExternalManifestVersionReader,
    RW: Send + Sync,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "write_version_tracking"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        mut input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        let mut records = Vec::new();
        for write in &input.version_tracking_writes {
            let old_value = ctx.manifest_writer().read_external_version(
                &write.manifest_path,
                write.format,
                &write.version_field_path,
            )?;
            ctx.manifest_writer().write_external_version(
                &write.manifest_path,
                write.format,
                &write.version_field_path,
                &write.new_dependency_version,
            )?;
            ctx.manifest_writer().verify_external_version(
                &write.manifest_path,
                write.format,
                &write.version_field_path,
                &write.new_dependency_version,
            )?;
            records.push(VersionTrackingWriteRecord {
                manifest_path: write.manifest_path.clone(),
                format: write.format,
                version_field_path: write.version_field_path.clone(),
                old_value,
                written: true,
            });
        }
        input.version_tracking_records = records;
        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        for record in &input.version_tracking_records {
            if record.written {
                ctx.manifest_writer().restore_external_version(
                    &record.manifest_path,
                    record.format,
                    &record.version_field_path,
                    &record.old_value,
                )?;
            }
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore original version-tracking dependency versions".to_string()
    }
}

saga_step_struct!(RemoveWorkspaceVersionStep);

impl<G, M, RW, S, C> SagaStep for RemoveWorkspaceVersionStep<G, M, RW, S, C>
where
    G: Send + Sync,
    M: WorkspaceVersionManager,
    RW: Send + Sync,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "remove_workspace_version"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        if input.workspace_version_conversion.is_some() {
            ctx.manifest_writer()
                .remove_workspace_version(input.root_manifest_path())?;
        }
        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        if let Some(conversion) = &input.workspace_version_conversion {
            ctx.manifest_writer().write_workspace_version(
                input.root_manifest_path(),
                &conversion.workspace_version,
            )?;
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore workspace package version".to_string()
    }
}

saga_step_struct!(UpdateLockfileStep);

impl<G, M, RW, S, C> SagaStep for UpdateLockfileStep<G, M, RW, S, C>
where
    G: Send + Sync,
    M: LockfileUpdater,
    RW: Send + Sync,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "update_lockfile"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        mut input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        if !input.git_options.should_commit {
            return Ok(input);
        }

        input.lockfile_backup = ctx.manifest_writer().read_lockfile(ctx.project_root())?;
        ctx.manifest_writer().update_lockfile(ctx.project_root())?;
        input.lockfile_path = Some(ctx.project_root().join("Cargo.lock"));

        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        if let Some(backup) = &input.lockfile_backup {
            ctx.manifest_writer()
                .restore_lockfile(ctx.project_root(), backup)?;
        } else if input.lockfile_path.is_some() {
            ctx.manifest_writer().remove_lockfile(ctx.project_root())?;
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore original Cargo.lock".to_string()
    }
}

saga_step_struct!(MarkChangesetsConsumedStep);

impl<G, M, RW, S, C> SagaStep for MarkChangesetsConsumedStep<G, M, RW, S, C>
where
    G: Send + Sync,
    M: Send + Sync,
    RW: ChangesetWriter + Send + Sync,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "mark_changesets_consumed"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        mut input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        if input.classification.is_prerelease_release
            && !input.changeset_files.is_empty()
            && let Some(first_release) = input.planned_releases().first()
        {
            let paths_refs: Vec<&Path> = input
                .changeset_files
                .iter()
                .map(|f| f.path.as_path())
                .collect();
            ctx.changeset_rw().mark_consumed_for_prerelease(
                input.changeset_dir(),
                &paths_refs,
                first_release.new_version(),
            )?;
            input.consumed_state = super::saga_data::ChangesetConsumedState::Consumed;
        }
        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        // Check the same conditions as execute() to determine if we would have marked
        // changesets as consumed. We cannot rely on input.consumed_state because
        // compensate receives the original input, not the modified output.
        if input.classification.is_prerelease_release && !input.changeset_files.is_empty() {
            let files_to_clear: Vec<&Path> = input
                .changeset_files
                .iter()
                .filter(|f| f.original_consumed_status.is_none())
                .map(|f| f.path.as_path())
                .collect();

            if !files_to_clear.is_empty() {
                ctx.changeset_rw()
                    .clear_consumed_for_prerelease(input.changeset_dir(), &files_to_clear)?;
            }
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore original changeset consumed status".to_string()
    }
}

saga_step_struct!(ClearChangesetsConsumedStep);

impl<G, M, RW, S, C> SagaStep for ClearChangesetsConsumedStep<G, M, RW, S, C>
where
    G: Send + Sync,
    M: Send + Sync,
    RW: ChangesetReader + ChangesetWriter,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "clear_changesets_consumed"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        mut input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        if input.classification.is_graduating {
            let consumed_paths = ctx
                .changeset_rw()
                .list_consumed_changesets(input.changeset_dir())?;

            if !consumed_paths.is_empty() {
                let mut consumed_files = Vec::new();
                for path in &consumed_paths {
                    let changeset = ctx.changeset_rw().read_changeset(path)?;
                    consumed_files.push(super::steps::ChangesetFileState {
                        path: path.clone(),
                        original_consumed_status: changeset.consumed_for_prerelease().cloned(),
                        backup: Some(changeset),
                    });
                }

                let paths_refs: Vec<&Path> = consumed_paths.iter().map(AsRef::as_ref).collect();
                ctx.changeset_rw()
                    .clear_consumed_for_prerelease(input.changeset_dir(), &paths_refs)?;
                input.consumed_state = super::saga_data::ChangesetConsumedState::Cleared;
                input.consumed_files_cleared = consumed_files;
            }
        }
        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        for file_state in &input.consumed_files_cleared {
            if let Some(original_version) = &file_state.original_consumed_status {
                ctx.changeset_rw().restore_consumed_for_prerelease(
                    input.changeset_dir(),
                    &[file_state.path.as_path()],
                    original_version,
                )?;
            }
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore consumed changeset status".to_string()
    }
}

saga_step_struct!(DeleteChangesetFilesStep);

impl<G, M, RW, S, C> SagaStep for DeleteChangesetFilesStep<G, M, RW, S, C>
where
    G: GitStagingProvider,
    M: Send + Sync,
    RW: ChangesetReader + ChangesetWriter,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "delete_changeset_files"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        mut input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        let should_delete = input.git_options.should_delete_changesets
            && !input.classification.is_prerelease_release
            && !input.classification.is_prerelease_graduation;

        if should_delete && !input.changeset_files.is_empty() {
            for file_state in &mut input.changeset_files {
                file_state.backup = Some(ctx.changeset_rw().read_changeset(&file_state.path)?);
            }

            let paths_refs: Vec<&Path> = input
                .changeset_files
                .iter()
                .map(|f| f.path.as_path())
                .collect();
            ctx.git_provider()
                .delete_files(ctx.project_root(), &paths_refs)?;
            input.changesets_deleted = input
                .changeset_files
                .iter()
                .map(|f| f.path.clone())
                .collect();
        }
        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        for file_state in &input.changeset_files {
            if let Some(changeset) = &file_state.backup {
                ctx.changeset_rw()
                    .restore_changeset(&file_state.path, changeset)?;
            }
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore deleted changeset files".to_string()
    }
}

saga_step_struct!(StageFilesStep);

impl<G, M, RW, S, C> SagaStep for StageFilesStep<G, M, RW, S, C>
where
    G: GitStagingProvider,
    M: Send + Sync,
    RW: Send + Sync,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "stage_files"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        mut input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        if !input.git_options.should_commit {
            return Ok(input);
        }

        let mut files = Vec::new();

        for update in &input.manifest_updates {
            files.push(update.manifest_path.clone());
        }

        if let Some(conversion) = &input.workspace_version_conversion {
            files.push(input.root_manifest_path().clone());
            files.extend(
                conversion
                    .inheriting_packages
                    .iter()
                    .map(|package| package.manifest_path.clone()),
            );
        }

        for update in input.changelog_updates() {
            files.push(update.path().clone());
        }

        for update in &input.dependency_updates {
            files.push(update.manifest_path.clone());
        }

        for record in &input.version_tracking_records {
            files.push(record.manifest_path.clone());
        }

        if !input.changesets_deleted.is_empty() {
            files.extend(input.changesets_deleted.iter().cloned());
        }

        if let Some(lockfile_path) = &input.lockfile_path {
            files.push(lockfile_path.clone());
        }

        files.sort();
        files.dedup();

        if !files.is_empty() {
            let paths_refs: Vec<&Path> = files.iter().map(AsRef::as_ref).collect();
            ctx.git_provider()
                .stage_files(ctx.project_root(), &paths_refs)?;
            input.staged_files = files;
            input.files_were_staged = true;
        }

        Ok(input)
    }

    fn compensate(&self, _ctx: &Self::Context, _input: Self::Input) -> Result<(), Self::Error> {
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "no action needed (file contents restored by other compensations)".to_string()
    }
}

pub struct CreateCommitStep<G, M, RW, S, C> {
    commit_title_template: String,
    include_changes_in_body: bool,
    _marker: PhantomData<(G, M, RW, S, C)>,
}

impl<G, M, RW, S, C> CreateCommitStep<G, M, RW, S, C> {
    #[must_use]
    pub fn new(commit_title_template: String, include_changes_in_body: bool) -> Self {
        Self {
            commit_title_template,
            include_changes_in_body,
            _marker: PhantomData,
        }
    }

    fn build_commit_message(&self, planned_releases: &[crate::types::PackageVersion]) -> String {
        let version_list: Vec<String> = planned_releases
            .iter()
            .map(|r| format!("{}@v{}", r.name(), r.new_version()))
            .collect();
        let new_version = version_list.join(", ");

        let title = self
            .commit_title_template
            .replace("{new-version}", &new_version);

        if !self.include_changes_in_body {
            return title;
        }

        let body: Vec<String> = planned_releases
            .iter()
            .map(|r| {
                format!(
                    "- {} {} -> {}",
                    r.name(),
                    r.current_version(),
                    r.new_version()
                )
            })
            .collect();

        format!("{}\n\n{}", title, body.join("\n"))
    }
}

impl<G, M, RW, S, C> SagaStep for CreateCommitStep<G, M, RW, S, C>
where
    G: GitCommitProvider,
    M: Send + Sync,
    RW: Send + Sync,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "create_commit"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        mut input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        if !input.git_options.should_commit || !input.files_were_staged {
            return Ok(input);
        }

        let message = self.build_commit_message(input.planned_releases());
        let commit_info = ctx.git_provider().commit(ctx.project_root(), &message)?;

        input.commit_result = Some(CommitResult::new(
            commit_info.sha().clone(),
            commit_info.message().clone(),
        ));

        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        if input.git_options.should_commit {
            ctx.git_provider().reset_to_parent(ctx.project_root())?;
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "reset to parent commit".to_string()
    }
}

pub(super) struct CreateTagsStep<G, M, RW, S, C> {
    tag_namer: &'static dyn ReleaseTagNamer,
    _marker: PhantomData<(G, M, RW, S, C)>,
}

impl<G, M, RW, S, C> CreateTagsStep<G, M, RW, S, C> {
    #[must_use]
    pub(super) fn new(tag_namer: &'static dyn ReleaseTagNamer) -> Self {
        Self {
            tag_namer,
            _marker: PhantomData,
        }
    }
}

impl<G, M, RW, S, C> SagaStep for CreateTagsStep<G, M, RW, S, C>
where
    G: GitTagProvider,
    M: Send + Sync,
    RW: Send + Sync,
    S: Send + Sync,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "create_tags"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        mut input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        if !input.git_options.should_create_tags || input.commit_result.is_none() {
            return Ok(input);
        }

        let mut tags = Vec::new();
        let mut created_tag_names: Vec<String> = Vec::new();

        for release in input.planned_releases() {
            let tag_name = self
                .tag_namer
                .tag_name(release.name(), release.new_version());

            let tag_message = format!("Release {} v{}", release.name(), release.new_version());

            match ctx
                .git_provider()
                .create_tag(ctx.project_root(), &tag_name, &tag_message)
            {
                Ok(tag_info) => {
                    created_tag_names.push(tag_name);
                    tags.push(TagResult::new(
                        tag_info.name().clone(),
                        tag_info.target_sha().clone(),
                    ));
                }
                Err(e) => {
                    for created_tag in &created_tag_names {
                        let _ = ctx
                            .git_provider()
                            .delete_tag(ctx.project_root(), created_tag);
                    }
                    return Err(e);
                }
            }
        }

        input.tags_created = tags;
        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        if !input.git_options.should_create_tags {
            return Ok(());
        }

        let mut failed_tags = Vec::new();
        for release in input.planned_releases() {
            let tag_name = self
                .tag_namer
                .tag_name(release.name(), release.new_version());
            if ctx
                .git_provider()
                .delete_tag(ctx.project_root(), &tag_name)
                .is_err()
            {
                failed_tags.push(tag_name);
            }
        }

        if failed_tags.is_empty() {
            Ok(())
        } else {
            Err(OperationError::TagDeletionFailed { failed_tags })
        }
    }

    fn compensation_description(&self) -> String {
        "delete the created tags".to_string()
    }
}

saga_step_struct!(UpdateReleaseStateStep);

impl<G, M, RW, S, C> SagaStep for UpdateReleaseStateStep<G, M, RW, S, C>
where
    G: Send + Sync,
    M: Send + Sync,
    RW: Send + Sync,
    S: ReleaseStateIO,
    C: Send + Sync,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "update_release_state"
    }

    fn execute(
        &self,
        ctx: &Self::Context,
        input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        if let Some(update) = input.prerelease_state_update() {
            ctx.release_state_io()
                .save_prerelease_state(input.changeset_dir(), &update.new_state)?;
        }

        if let Some(update) = input.graduation_state_update() {
            ctx.release_state_io()
                .save_graduation_state(input.changeset_dir(), &update.new_state)?;
        }

        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        if let Some(update) = input.prerelease_state_update()
            && let Some(original) = &update.original
        {
            ctx.release_state_io()
                .save_prerelease_state(input.changeset_dir(), original)?;
        }

        if let Some(update) = input.graduation_state_update()
            && let Some(original) = &update.original
        {
            ctx.release_state_io()
                .save_graduation_state(input.changeset_dir(), original)?;
        }

        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore original release state files".to_string()
    }
}

saga_step_struct!(RestoreChangelogsStep);

impl<G, M, RW, S, C> SagaStep for RestoreChangelogsStep<G, M, RW, S, C>
where
    G: Send + Sync,
    M: Send + Sync,
    RW: Send + Sync,
    S: Send + Sync,
    C: ChangelogWriter,
{
    type Input = ReleaseSagaData;
    type Output = ReleaseSagaData;
    type Context = ReleaseSagaContext<G, M, RW, S, C>;
    type Error = OperationError;

    fn name(&self) -> &'static str {
        "restore_changelogs"
    }

    fn execute(
        &self,
        _ctx: &Self::Context,
        input: Self::Input,
    ) -> Result<Self::Output, Self::Error> {
        Ok(input)
    }

    fn compensate(&self, ctx: &Self::Context, input: Self::Input) -> Result<(), Self::Error> {
        for backup in input.changelog_backups() {
            if backup.file_existed {
                if let Some(content) = &backup.original_content {
                    ctx.changelog_writer()
                        .restore_changelog(&backup.path, content)?;
                }
            } else {
                ctx.changelog_writer().delete_changelog(&backup.path)?;
            }
        }
        Ok(())
    }

    fn compensation_description(&self) -> String {
        "restore original changelog files".to_string()
    }
}

fn convert_inherited_version(
    writer: &impl ManifestVersionWriter,
    manifest_path: &Path,
    workspace_version: &Version,
) -> Result<(), OperationError> {
    writer.write_version(manifest_path, workspace_version)?;
    writer.verify_version(manifest_path, workspace_version)?;
    debug!(
        manifest = %manifest_path.display(),
        version = %workspace_version,
        "converted inherited version to explicit version"
    );
    Ok(())
}

fn roll_back_conversion(
    writer: &impl ManifestSnapshotIO,
    attempted: &[InheritingPackage],
    error: OperationError,
) -> OperationError {
    let restore_failures = restore_manifest_snapshots(writer, attempted);
    if restore_failures.is_empty() {
        error
    } else {
        OperationError::InheritedVersionConversionRollbackFailed {
            source: Box::new(error),
            restore_failures,
        }
    }
}

fn restore_manifest_snapshots(
    writer: &impl ManifestSnapshotIO,
    packages: &[InheritingPackage],
) -> Vec<ManifestRestoreFailure> {
    packages
        .iter()
        .filter_map(|package| {
            writer
                .restore_manifest(&package.manifest_path, &package.original_content)
                .err()
                .map(|error| ManifestRestoreFailure {
                    manifest_path: package.manifest_path.clone(),
                    error: Box::new(error),
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use changeset_core::BumpType;
    use changeset_saga::SagaStep;
    use indexmap::IndexMap;
    use semver::Version;

    use super::*;
    use crate::mocks::{
        MockChangelogWriter, MockChangesetReader, MockGitProvider, MockManifestWriter,
        MockReleaseStateIO,
    };
    use crate::operations::release::saga_data::{
        AdditionalManifestInfo, SagaReleaseOptions, WorkspaceVersionConversion,
    };
    use crate::operations::release::tag_naming::{CratePrefixedTagNamer, VersionOnlyTagNamer};
    use crate::operations::release::types::{GitOptions, ReleaseClassification};
    use crate::providers::FileSystemManifestWriter;
    use crate::types::PackageVersion;

    type TestContext = ReleaseSagaContext<
        MockGitProvider,
        MockManifestWriter,
        MockChangesetReader,
        MockReleaseStateIO,
        MockChangelogWriter,
    >;

    fn make_test_context(
        git_provider: Arc<MockGitProvider>,
        manifest_writer: Arc<MockManifestWriter>,
        changeset_rw: Arc<MockChangesetReader>,
        release_state_io: Arc<MockReleaseStateIO>,
    ) -> TestContext {
        ReleaseSagaContext::new(
            PathBuf::from("/mock/project"),
            git_provider,
            manifest_writer,
            changeset_rw,
            release_state_io,
            Arc::new(MockChangelogWriter::new()),
        )
    }

    fn make_test_release(name: &str, current: &str, new: &str) -> PackageVersion {
        PackageVersion::new(
            name.to_string(),
            current.parse().expect("valid version"),
            new.parse().expect("valid version"),
            BumpType::Patch,
            false,
        )
    }

    fn make_test_data() -> ReleaseSagaData {
        let mut package_paths = IndexMap::new();
        package_paths.insert(
            "pkg-a".to_string(),
            PathBuf::from("/mock/project/crates/pkg-a"),
        );

        ReleaseSagaData::new(
            PathBuf::from("/mock/project/.changeset"),
            PathBuf::from("/mock/project/Cargo.toml"),
            vec![make_test_release("pkg-a", "1.0.0", "1.0.1")],
            package_paths,
            Vec::new(),
            Vec::new(),
        )
        .with_options(SagaReleaseOptions {
            classification: ReleaseClassification {
                is_prerelease_release: false,
                is_graduating: false,
                is_prerelease_graduation: false,
            },
            git_options: GitOptions {
                should_commit: true,
                should_create_tags: true,
                should_delete_changesets: true,
            },
        })
    }

    type TestConvertInheritedStep = ConvertInheritedVersionsStep<
        MockGitProvider,
        MockManifestWriter,
        MockChangesetReader,
        MockReleaseStateIO,
        MockChangelogWriter,
    >;

    const PKG_A_MANIFEST: &str = "/mock/project/crates/pkg-a/Cargo.toml";
    const PKG_B_MANIFEST: &str = "/mock/project/crates/pkg-b/Cargo.toml";

    fn make_test_snapshot(name: &str, manifest_path: &str) -> InheritingPackage {
        InheritingPackage {
            name: name.to_string(),
            manifest_path: PathBuf::from(manifest_path),
            original_content: format!("original {manifest_path}").into_bytes(),
        }
    }

    fn make_test_conversion(workspace_version: &str) -> WorkspaceVersionConversion {
        WorkspaceVersionConversion {
            workspace_version: workspace_version.parse().expect("valid version"),
            inheriting_packages: vec![
                make_test_snapshot("pkg-a", PKG_A_MANIFEST),
                make_test_snapshot("pkg-b", PKG_B_MANIFEST),
            ],
        }
    }

    fn snapshot_entries(conversion: &WorkspaceVersionConversion) -> Vec<(PathBuf, Vec<u8>)> {
        conversion
            .inheriting_packages
            .iter()
            .map(|package| {
                (
                    package.manifest_path.clone(),
                    package.original_content.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn convert_inherited_versions_writes_workspace_version_to_each_manifest() -> anyhow::Result<()>
    {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );
        let step = TestConvertInheritedStep::new();
        let input =
            make_test_data().with_workspace_version_conversion(Some(make_test_conversion("1.2.3")));

        SagaStep::execute(&step, &ctx, input)?;

        let expected_version: Version = "1.2.3".parse()?;
        assert_eq!(
            manifest_writer.written_versions(),
            vec![
                (PathBuf::from(PKG_A_MANIFEST), expected_version.clone()),
                (PathBuf::from(PKG_B_MANIFEST), expected_version),
            ]
        );
        assert!(manifest_writer.restored_manifests().is_empty());

        Ok(())
    }

    #[test]
    fn convert_inherited_versions_is_noop_without_conversion() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );
        let step = TestConvertInheritedStep::new();

        let result = SagaStep::execute(&step, &ctx, make_test_data())?;
        SagaStep::compensate(&step, &ctx, result)?;

        assert!(manifest_writer.written_versions().is_empty());
        assert!(manifest_writer.restored_manifests().is_empty());

        Ok(())
    }

    #[test]
    fn convert_inherited_versions_restores_converted_manifests_when_a_later_manifest_fails()
    -> anyhow::Result<()> {
        let manifest_writer = Arc::new(
            MockManifestWriter::new().with_write_version_failure(PathBuf::from(PKG_B_MANIFEST)),
        );
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );
        let step = TestConvertInheritedStep::new();
        let conversion = make_test_conversion("1.0.0");
        let input = make_test_data().with_workspace_version_conversion(Some(conversion.clone()));

        let result = SagaStep::execute(&step, &ctx, input);

        assert!(
            matches!(result, Err(OperationError::Io(_))),
            "the write failure should surface unchanged, got {result:?}"
        );
        assert_eq!(
            manifest_writer.written_versions(),
            vec![(PathBuf::from(PKG_A_MANIFEST), "1.0.0".parse()?)]
        );
        assert_eq!(
            manifest_writer.restored_manifests(),
            snapshot_entries(&conversion)
        );

        Ok(())
    }

    #[test]
    fn convert_inherited_versions_compensation_restores_manifest_snapshots() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );
        let step = TestConvertInheritedStep::new();
        let conversion = make_test_conversion("1.0.0");
        let input = make_test_data().with_workspace_version_conversion(Some(conversion.clone()));

        SagaStep::compensate(&step, &ctx, input)?;

        assert_eq!(
            manifest_writer.restored_manifests(),
            snapshot_entries(&conversion)
        );

        Ok(())
    }

    #[test]
    fn convert_inherited_versions_compensation_restores_remaining_manifests_after_a_failed_restore()
    {
        let manifest_writer = Arc::new(
            MockManifestWriter::new().with_restore_manifest_failure(PathBuf::from(PKG_A_MANIFEST)),
        );
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );
        let step = TestConvertInheritedStep::new();
        let conversion = make_test_conversion("1.0.0");
        let input = make_test_data().with_workspace_version_conversion(Some(conversion.clone()));

        let result = SagaStep::compensate(&step, &ctx, input);

        let Err(OperationError::ManifestRestoreFailed { failures }) = result else {
            panic!("expected ManifestRestoreFailed, got {result:?}");
        };
        let failed_paths: Vec<_> = failures.iter().map(|f| f.manifest_path.clone()).collect();
        assert_eq!(failed_paths, vec![PathBuf::from(PKG_A_MANIFEST)]);
        assert_eq!(
            manifest_writer.restored_manifests(),
            snapshot_entries(&conversion)[1..].to_vec()
        );
    }

    #[test]
    fn convert_inherited_versions_rollback_restores_inline_table_inheritance_byte_identically()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let manifest_path = dir.path().join(CARGO_MANIFEST_FILENAME);
        let original = "[package]\nname = \"pkg-a\"\nversion = { workspace = true } # inherited\nedition = \"2021\"\n";
        std::fs::write(&manifest_path, original)?;
        let manifest_writer = Arc::new(FileSystemManifestWriter::new());
        let conversion = WorkspaceVersionConversion {
            workspace_version: "1.0.0".parse()?,
            inheriting_packages: vec![InheritingPackage {
                name: "pkg-a".to_string(),
                original_content: manifest_writer.read_manifest(&manifest_path)?,
                manifest_path: manifest_path.clone(),
            }],
        };
        let ctx = ReleaseSagaContext::new(
            dir.path().to_path_buf(),
            Arc::new(MockGitProvider::new()),
            manifest_writer,
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
            Arc::new(MockChangelogWriter::new()),
        );
        let step: ConvertInheritedVersionsStep<
            MockGitProvider,
            FileSystemManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = ConvertInheritedVersionsStep::new();
        let input = make_test_data().with_workspace_version_conversion(Some(conversion));

        SagaStep::execute(&step, &ctx, input.clone())?;
        let converted = std::fs::read_to_string(&manifest_path)?;
        assert!(
            converted.contains(r#"version = "1.0.0""#),
            "execute should write an explicit version: {converted}"
        );
        SagaStep::compensate(&step, &ctx, input)?;

        assert_eq!(std::fs::read_to_string(&manifest_path)?, original);

        Ok(())
    }

    #[test]
    fn stage_files_includes_converted_manifests_and_root_manifest() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );
        let step: StageFilesStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = StageFilesStep::new();
        let released_manifest = PathBuf::from("/mock/project/crates/pkg-a/Cargo.toml");
        let mut input =
            make_test_data().with_workspace_version_conversion(Some(make_test_conversion("1.0.0")));
        input.manifest_updates.push(ManifestUpdate {
            manifest_path: released_manifest.clone(),
            old_version: "1.0.0".parse()?,
            new_version: "1.0.1".parse()?,
            written: true,
        });

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(result.files_were_staged);
        assert!(
            result
                .staged_files
                .contains(&PathBuf::from("/mock/project/Cargo.toml")),
            "root manifest should be staged"
        );
        assert!(
            result
                .staged_files
                .contains(&PathBuf::from("/mock/project/crates/pkg-b/Cargo.toml")),
            "converted manifest without release should be staged"
        );
        assert_eq!(
            result
                .staged_files
                .iter()
                .filter(|p| **p == released_manifest)
                .count(),
            1,
            "released and converted manifest should be staged once"
        );

        Ok(())
    }

    #[test]
    fn write_manifest_versions_updates_manifests() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteManifestVersionsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteManifestVersionsStep::new();
        let input = make_test_data();

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert_eq!(result.manifest_updates.len(), 1);
        assert!(result.manifest_updates[0].written);
        assert_eq!(manifest_writer.written_versions().len(), 1);

        Ok(())
    }

    #[test]
    fn write_manifest_versions_compensate_restores_versions() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteManifestVersionsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteManifestVersionsStep::new();
        let mut input = make_test_data();
        input.manifest_updates.push(ManifestUpdate {
            manifest_path: PathBuf::from("/mock/project/crates/pkg-a/Cargo.toml"),
            old_version: "1.0.0".parse()?,
            new_version: "1.0.1".parse()?,
            written: true,
        });

        SagaStep::compensate(&step, &ctx, input)?;

        let written = manifest_writer.written_versions();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].1.to_string(), "1.0.0");

        Ok(())
    }

    #[test]
    fn update_dependency_versions_records_updates() -> anyhow::Result<()> {
        let manifest_writer =
            Arc::new(MockManifestWriter::new().with_dependency_updates_returning_true());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: UpdateDependencyVersionsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = UpdateDependencyVersionsStep::new();
        let input = make_test_data();

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(
            !result.dependency_updates.is_empty(),
            "dependency updates should be recorded"
        );
        let updates = manifest_writer.dependency_version_updates();
        assert!(
            !updates.is_empty(),
            "mock should record update_dependency_version calls"
        );
        let (_, dep_name, version) = &updates[0];
        assert_eq!(dep_name, "pkg-a");
        assert_eq!(version.to_string(), "1.0.1");

        Ok(())
    }

    #[test]
    fn update_dependency_versions_compensate_restores_versions() -> anyhow::Result<()> {
        let manifest_writer =
            Arc::new(MockManifestWriter::new().with_dependency_updates_returning_true());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: UpdateDependencyVersionsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = UpdateDependencyVersionsStep::new();
        let input = make_test_data();

        SagaStep::compensate(&step, &ctx, input)?;

        let updates = manifest_writer.dependency_version_updates();
        assert!(
            !updates.is_empty(),
            "compensate should call update_dependency_version"
        );
        let (_, dep_name, version) = &updates[0];
        assert_eq!(dep_name, "pkg-a");
        assert_eq!(
            version.to_string(),
            "1.0.0",
            "compensate should restore the current (old) version"
        );

        Ok(())
    }

    #[test]
    fn stage_files_includes_dependency_update_files() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: StageFilesStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = StageFilesStep::new();
        let mut input = make_test_data();
        input.dependency_updates.push(DependencyUpdate {
            manifest_path: PathBuf::from("/mock/project/crates/pkg-b/Cargo.toml"),
            dependency_name: "pkg-a".to_string(),
            old_version: "1.0.0".parse()?,
            new_version: "1.0.1".parse()?,
        });

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(result.files_were_staged);
        assert!(
            result
                .staged_files
                .contains(&PathBuf::from("/mock/project/crates/pkg-b/Cargo.toml")),
            "dependency update manifest should be staged"
        );

        Ok(())
    }

    #[test]
    fn stage_files_deduplicates_manifest_and_dependency_updates() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: StageFilesStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = StageFilesStep::new();
        let mut input = make_test_data();
        let shared_path = PathBuf::from("/mock/project/crates/pkg-a/Cargo.toml");
        input.manifest_updates.push(ManifestUpdate {
            manifest_path: shared_path.clone(),
            old_version: "1.0.0".parse()?,
            new_version: "1.0.1".parse()?,
            written: true,
        });
        input.dependency_updates.push(DependencyUpdate {
            manifest_path: shared_path.clone(),
            dependency_name: "pkg-a".to_string(),
            old_version: "1.0.0".parse()?,
            new_version: "1.0.1".parse()?,
        });

        let result = SagaStep::execute(&step, &ctx, input)?;

        let count = result
            .staged_files
            .iter()
            .filter(|p| **p == shared_path)
            .count();
        assert_eq!(count, 1, "duplicate paths should be deduplicated");

        Ok(())
    }

    #[test]
    fn stage_files_stages_manifest_and_changelog_files() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: StageFilesStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = StageFilesStep::new();
        let mut input = make_test_data();
        input.manifest_updates.push(ManifestUpdate {
            manifest_path: PathBuf::from("/mock/project/crates/pkg-a/Cargo.toml"),
            old_version: "1.0.0".parse()?,
            new_version: "1.0.1".parse()?,
            written: true,
        });

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(result.files_were_staged);
        assert!(!result.staged_files.is_empty());
        assert!(!git_provider.staged_files().is_empty());

        Ok(())
    }

    #[test]
    fn update_lockfile_updates_when_committing() -> anyhow::Result<()> {
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: UpdateLockfileStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = UpdateLockfileStep::new();
        let input = make_test_data();

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert_eq!(
            result.lockfile_path,
            Some(PathBuf::from("/mock/project/Cargo.lock"))
        );

        Ok(())
    }

    #[test]
    fn update_lockfile_skips_when_no_commit() -> anyhow::Result<()> {
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: UpdateLockfileStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = UpdateLockfileStep::new();
        let mut input = make_test_data();
        input.git_options.should_commit = false;

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(result.lockfile_path.is_none());
        assert!(result.lockfile_backup.is_none());

        Ok(())
    }

    #[test]
    fn update_lockfile_compensate_restores_from_backup() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(
            MockManifestWriter::new().with_lockfile_content(b"original-lockfile".to_vec()),
        );
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: UpdateLockfileStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = UpdateLockfileStep::new();
        let mut input = make_test_data();
        input.lockfile_backup = Some(b"original-lockfile".to_vec());

        SagaStep::compensate(&step, &ctx, input)?;

        assert_eq!(
            manifest_writer.lockfile_restored(),
            Some(b"original-lockfile".to_vec()),
        );
        assert!(!manifest_writer.lockfile_removed());

        Ok(())
    }

    #[test]
    fn update_lockfile_compensate_removes_when_no_backup() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: UpdateLockfileStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = UpdateLockfileStep::new();
        let mut input = make_test_data();
        input.lockfile_path = Some(PathBuf::from("/mock/project/Cargo.lock"));

        SagaStep::compensate(&step, &ctx, input)?;

        assert!(manifest_writer.lockfile_removed());
        assert!(manifest_writer.lockfile_restored().is_none());

        Ok(())
    }

    #[test]
    fn update_lockfile_compensate_noop_when_nothing_to_restore() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: UpdateLockfileStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = UpdateLockfileStep::new();
        let input = make_test_data();

        SagaStep::compensate(&step, &ctx, input)?;

        assert!(!manifest_writer.lockfile_removed());
        assert!(manifest_writer.lockfile_restored().is_none());

        Ok(())
    }

    #[test]
    fn stage_files_includes_lockfile_when_present() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: StageFilesStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = StageFilesStep::new();
        let mut input = make_test_data();
        input.lockfile_path = Some(PathBuf::from("/mock/project/Cargo.lock"));

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(result.files_were_staged);
        assert!(
            result
                .staged_files
                .contains(&PathBuf::from("/mock/project/Cargo.lock")),
            "lockfile should be staged"
        );

        Ok(())
    }

    #[test]
    fn create_commit_creates_commit_when_files_staged() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: CreateCommitStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = CreateCommitStep::new("Release {new-version}".to_string(), false);
        let mut input = make_test_data();
        input.files_were_staged = true;

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(result.commit_result.is_some());
        assert_eq!(git_provider.commits().len(), 1);

        Ok(())
    }

    #[test]
    fn create_commit_compensate_resets_to_parent() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: CreateCommitStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = CreateCommitStep::new("Release {new-version}".to_string(), false);
        let mut input = make_test_data();
        input.commit_result = Some(CommitResult::new(
            "abc123".to_string(),
            "Release".to_string(),
        ));

        SagaStep::compensate(&step, &ctx, input)?;

        assert_eq!(git_provider.reset_count(), 1);

        Ok(())
    }

    #[test]
    fn create_tags_creates_tags_when_commit_exists() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: CreateTagsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = CreateTagsStep::new(&VersionOnlyTagNamer);
        let mut input = make_test_data();
        input.commit_result = Some(CommitResult::new(
            "abc123".to_string(),
            "Release".to_string(),
        ));

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert_eq!(result.tags_created.len(), 1);
        assert_eq!(git_provider.tags_created().len(), 1);

        Ok(())
    }

    #[test]
    fn create_tags_compensate_deletes_tags() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: CreateTagsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = CreateTagsStep::new(&VersionOnlyTagNamer);
        let mut input = make_test_data();
        input.tags_created = vec![TagResult::new("v1.0.1".to_string(), "abc123".to_string())];

        SagaStep::compensate(&step, &ctx, input)?;

        assert_eq!(git_provider.deleted_tags().len(), 1);
        assert_eq!(git_provider.deleted_tags()[0], "v1.0.1");

        Ok(())
    }

    #[test]
    fn create_tags_partial_failure_deletes_first_tag_when_second_fails() {
        let git_provider = Arc::new(MockGitProvider::new());
        git_provider.set_fail_on_create_tag_nth(1);

        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: CreateTagsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = CreateTagsStep::new(&CratePrefixedTagNamer);

        let mut package_paths = IndexMap::new();
        package_paths.insert(
            "pkg-a".to_string(),
            PathBuf::from("/mock/project/crates/pkg-a"),
        );
        package_paths.insert(
            "pkg-b".to_string(),
            PathBuf::from("/mock/project/crates/pkg-b"),
        );

        let mut input = ReleaseSagaData::new(
            PathBuf::from("/mock/project/.changeset"),
            PathBuf::from("/mock/project/Cargo.toml"),
            vec![
                make_test_release("pkg-a", "1.0.0", "1.0.1"),
                make_test_release("pkg-b", "2.0.0", "2.0.1"),
            ],
            package_paths,
            Vec::new(),
            Vec::new(),
        )
        .with_options(SagaReleaseOptions {
            classification: ReleaseClassification {
                is_prerelease_release: false,
                is_graduating: false,
                is_prerelease_graduation: false,
            },
            git_options: GitOptions {
                should_commit: true,
                should_create_tags: true,
                should_delete_changesets: true,
            },
        });
        input.commit_result = Some(CommitResult::new(
            "abc123".to_string(),
            "Release".to_string(),
        ));

        let result = SagaStep::execute(&step, &ctx, input);
        assert!(result.is_err(), "should fail on second tag creation");

        assert_eq!(
            git_provider.tags_created().len(),
            1,
            "first tag should have been created before failure"
        );
        assert_eq!(
            git_provider.deleted_tags().len(),
            1,
            "first tag should be deleted during cleanup"
        );
        assert_eq!(
            git_provider.deleted_tags()[0],
            "pkg-a@v1.0.1",
            "deleted tag should be the first tag that was created"
        );
    }

    #[test]
    fn create_tags_partial_failure_deletes_multiple_tags_when_third_fails() {
        let git_provider = Arc::new(MockGitProvider::new());
        git_provider.set_fail_on_create_tag_nth(2);

        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: CreateTagsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = CreateTagsStep::new(&CratePrefixedTagNamer);

        let mut package_paths = IndexMap::new();
        package_paths.insert(
            "pkg-a".to_string(),
            PathBuf::from("/mock/project/crates/pkg-a"),
        );
        package_paths.insert(
            "pkg-b".to_string(),
            PathBuf::from("/mock/project/crates/pkg-b"),
        );
        package_paths.insert(
            "pkg-c".to_string(),
            PathBuf::from("/mock/project/crates/pkg-c"),
        );

        let mut input = ReleaseSagaData::new(
            PathBuf::from("/mock/project/.changeset"),
            PathBuf::from("/mock/project/Cargo.toml"),
            vec![
                make_test_release("pkg-a", "1.0.0", "1.0.1"),
                make_test_release("pkg-b", "2.0.0", "2.0.1"),
                make_test_release("pkg-c", "3.0.0", "3.0.1"),
            ],
            package_paths,
            Vec::new(),
            Vec::new(),
        )
        .with_options(SagaReleaseOptions {
            classification: ReleaseClassification {
                is_prerelease_release: false,
                is_graduating: false,
                is_prerelease_graduation: false,
            },
            git_options: GitOptions {
                should_commit: true,
                should_create_tags: true,
                should_delete_changesets: true,
            },
        });
        input.commit_result = Some(CommitResult::new(
            "abc123".to_string(),
            "Release".to_string(),
        ));

        let result = SagaStep::execute(&step, &ctx, input);
        assert!(result.is_err(), "should fail on third tag creation");

        assert_eq!(
            git_provider.tags_created().len(),
            2,
            "first two tags should have been created before failure"
        );
        assert_eq!(
            git_provider.deleted_tags().len(),
            2,
            "both successful tags should be deleted during cleanup"
        );

        let deleted = git_provider.deleted_tags();
        assert!(
            deleted.contains(&"pkg-a@v1.0.1".to_string()),
            "first tag should be in deleted list"
        );
        assert!(
            deleted.contains(&"pkg-b@v2.0.1".to_string()),
            "second tag should be in deleted list"
        );
    }

    fn make_additional_manifest_info(
        manifest_path: &str,
        format: changeset_core::ManifestFormat,
        version_field_path: &str,
    ) -> AdditionalManifestInfo {
        AdditionalManifestInfo {
            manifest_path: PathBuf::from(manifest_path),
            format,
            version_field_path: version_field_path.to_string(),
        }
    }

    #[test]
    fn write_manifest_versions_uses_external_writer_for_additional_packages() -> anyhow::Result<()>
    {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteManifestVersionsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteManifestVersionsStep::new();

        let mut additional = IndexMap::new();
        additional.insert(
            "my-chart".to_string(),
            make_additional_manifest_info(
                "/mock/project/charts/my-chart/Chart.yaml",
                changeset_core::ManifestFormat::Yaml,
                "version",
            ),
        );

        let mut package_paths = IndexMap::new();
        package_paths.insert(
            "my-chart".to_string(),
            PathBuf::from("/mock/project/charts/my-chart"),
        );

        let input = ReleaseSagaData::new(
            PathBuf::from("/mock/project/.changeset"),
            PathBuf::from("/mock/project/Cargo.toml"),
            vec![make_test_release("my-chart", "1.0.0", "1.0.1")],
            package_paths,
            Vec::new(),
            Vec::new(),
        )
        .with_additional_packages(additional);

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert_eq!(result.manifest_updates.len(), 1);
        assert!(result.manifest_updates[0].written);
        assert!(
            manifest_writer.written_versions().is_empty(),
            "Cargo write_version should not be called for additional packages"
        );
        assert_eq!(
            manifest_writer.external_written_versions().len(),
            1,
            "external writer should be called for additional packages"
        );

        Ok(())
    }

    #[test]
    fn write_manifest_versions_compensate_uses_external_writer_for_additional() -> anyhow::Result<()>
    {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteManifestVersionsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteManifestVersionsStep::new();

        let mut additional = IndexMap::new();
        additional.insert(
            "my-chart".to_string(),
            make_additional_manifest_info(
                "/mock/project/charts/my-chart/Chart.yaml",
                changeset_core::ManifestFormat::Yaml,
                "version",
            ),
        );

        let mut package_paths = IndexMap::new();
        package_paths.insert(
            "my-chart".to_string(),
            PathBuf::from("/mock/project/charts/my-chart"),
        );

        let input = ReleaseSagaData::new(
            PathBuf::from("/mock/project/.changeset"),
            PathBuf::from("/mock/project/Cargo.toml"),
            vec![make_test_release("my-chart", "1.0.0", "1.0.1")],
            package_paths,
            Vec::new(),
            Vec::new(),
        )
        .with_additional_packages(additional);

        SagaStep::compensate(&step, &ctx, input)?;

        assert!(
            manifest_writer.written_versions().is_empty(),
            "Cargo write_version should not be called during compensate for additional packages"
        );
        let restores = manifest_writer.restore_calls();
        assert_eq!(restores.len(), 1);
        assert_eq!(
            restores[0].version_str, "1.0.0",
            "compensate should restore old version via restore_external_version"
        );

        Ok(())
    }

    #[test]
    fn update_dependency_versions_skips_additional_packages() -> anyhow::Result<()> {
        let manifest_writer =
            Arc::new(MockManifestWriter::new().with_dependency_updates_returning_true());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: UpdateDependencyVersionsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = UpdateDependencyVersionsStep::new();

        let mut additional = IndexMap::new();
        additional.insert(
            "my-chart".to_string(),
            make_additional_manifest_info(
                "/mock/project/charts/my-chart/Chart.yaml",
                changeset_core::ManifestFormat::Yaml,
                "version",
            ),
        );

        let mut package_paths = IndexMap::new();
        package_paths.insert(
            "pkg-a".to_string(),
            PathBuf::from("/mock/project/crates/pkg-a"),
        );
        package_paths.insert(
            "my-chart".to_string(),
            PathBuf::from("/mock/project/charts/my-chart"),
        );

        let input = ReleaseSagaData::new(
            PathBuf::from("/mock/project/.changeset"),
            PathBuf::from("/mock/project/Cargo.toml"),
            vec![
                make_test_release("pkg-a", "1.0.0", "1.0.1"),
                make_test_release("my-chart", "2.0.0", "2.0.1"),
            ],
            package_paths,
            Vec::new(),
            Vec::new(),
        )
        .with_additional_packages(additional);

        let result = SagaStep::execute(&step, &ctx, input)?;

        let dep_names: Vec<_> = result
            .dependency_updates
            .iter()
            .map(|d| d.dependency_name.as_str())
            .collect();
        assert!(
            !dep_names.contains(&"my-chart"),
            "additional packages should not appear in dependency updates"
        );

        let update_calls = manifest_writer.dependency_version_updates();
        let chart_calls: Vec<_> = update_calls
            .iter()
            .filter(|(_, name, _)| name == "my-chart")
            .collect();
        assert!(
            chart_calls.is_empty(),
            "update_dependency_version should not be called for additional packages"
        );

        let manifest_paths: Vec<_> = update_calls.iter().map(|(p, _, _)| p.clone()).collect();
        let chart_manifest =
            PathBuf::from("/mock/project/charts/my-chart").join(CARGO_MANIFEST_FILENAME);
        assert!(
            !manifest_paths.contains(&chart_manifest),
            "additional package manifest path should not be in scanned manifests"
        );

        Ok(())
    }

    #[test]
    fn mixed_cargo_and_additional_packages_write_correct_manifests() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteManifestVersionsStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteManifestVersionsStep::new();

        let mut additional = IndexMap::new();
        additional.insert(
            "my-chart".to_string(),
            make_additional_manifest_info(
                "/mock/project/charts/my-chart/Chart.yaml",
                changeset_core::ManifestFormat::Yaml,
                "version",
            ),
        );

        let mut package_paths = IndexMap::new();
        package_paths.insert(
            "pkg-a".to_string(),
            PathBuf::from("/mock/project/crates/pkg-a"),
        );
        package_paths.insert(
            "my-chart".to_string(),
            PathBuf::from("/mock/project/charts/my-chart"),
        );

        let input = ReleaseSagaData::new(
            PathBuf::from("/mock/project/.changeset"),
            PathBuf::from("/mock/project/Cargo.toml"),
            vec![
                make_test_release("pkg-a", "1.0.0", "1.0.1"),
                make_test_release("my-chart", "2.0.0", "2.0.1"),
            ],
            package_paths,
            Vec::new(),
            Vec::new(),
        )
        .with_additional_packages(additional);

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert_eq!(result.manifest_updates.len(), 2);

        assert!(
            result
                .manifest_updates
                .iter()
                .any(|u| u.manifest_path.ends_with("Cargo.toml")),
            "should have a Cargo manifest update"
        );
        assert!(
            result
                .manifest_updates
                .iter()
                .any(|u| u.manifest_path.ends_with("Chart.yaml")),
            "should have an external manifest update"
        );

        assert_eq!(manifest_writer.written_versions().len(), 1);
        assert_eq!(manifest_writer.external_written_versions().len(), 1);

        Ok(())
    }

    #[test]
    fn stage_files_includes_additional_package_manifests() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: StageFilesStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = StageFilesStep::new();
        let mut input = make_test_data();
        input.manifest_updates.push(ManifestUpdate {
            manifest_path: PathBuf::from("/mock/project/charts/my-chart/Chart.yaml"),
            old_version: "2.0.0".parse()?,
            new_version: "2.0.1".parse()?,
            written: true,
        });

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(result.files_were_staged);
        assert!(
            result
                .staged_files
                .contains(&PathBuf::from("/mock/project/charts/my-chart/Chart.yaml")),
            "additional package manifest should be staged"
        );

        Ok(())
    }

    #[test]
    fn write_version_tracking_writes_dependency_version() -> anyhow::Result<()> {
        let tracking_manifest_path = PathBuf::from("/mock/project/charts/my-chart/Chart.yaml");
        let manifest_writer = Arc::new(MockManifestWriter::new().with_external_version_to_read(
            tracking_manifest_path.clone(),
            changeset_core::ManifestFormat::Yaml,
            "appVersion".to_string(),
            "0.0.0".to_string(),
        ));
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteVersionTrackingStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteVersionTrackingStep::new();
        let mut input = make_test_data();
        input.version_tracking_writes = vec![super::super::saga_data::VersionTrackingWrite {
            manifest_path: tracking_manifest_path,
            format: changeset_core::ManifestFormat::Yaml,
            version_field_path: "appVersion".to_string(),
            new_dependency_version: "1.0.1".parse()?,
        }];

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert_eq!(result.version_tracking_records.len(), 1);
        assert_eq!(result.version_tracking_records[0].old_value, "0.0.0");
        assert!(result.version_tracking_records[0].written);
        assert_eq!(manifest_writer.external_written_versions().len(), 1);

        Ok(())
    }

    #[test]
    fn write_version_tracking_compensate_restores_old_version() -> anyhow::Result<()> {
        let tracking_manifest_path = PathBuf::from("/mock/project/charts/my-chart/Chart.yaml");
        let manifest_writer = Arc::new(MockManifestWriter::new().with_external_version_to_read(
            tracking_manifest_path.clone(),
            changeset_core::ManifestFormat::Yaml,
            "appVersion".to_string(),
            "0.5.0".to_string(),
        ));
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteVersionTrackingStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteVersionTrackingStep::new();
        let mut input = make_test_data();
        input.version_tracking_writes = vec![super::super::saga_data::VersionTrackingWrite {
            manifest_path: tracking_manifest_path.clone(),
            format: changeset_core::ManifestFormat::Yaml,
            version_field_path: "appVersion".to_string(),
            new_dependency_version: "1.0.1".parse()?,
        }];

        let result = SagaStep::execute(&step, &ctx, input)?;
        assert_eq!(manifest_writer.external_written_versions().len(), 1);

        SagaStep::compensate(&step, &ctx, result)?;

        assert_eq!(manifest_writer.external_written_versions().len(), 1);

        Ok(())
    }

    #[test]
    fn stage_files_includes_version_tracking_paths() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: StageFilesStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = StageFilesStep::new();
        let mut input = make_test_data();
        input.version_tracking_records =
            vec![super::super::saga_data::VersionTrackingWriteRecord {
                manifest_path: PathBuf::from("/mock/project/charts/dep/values.yaml"),
                format: changeset_core::ManifestFormat::Yaml,
                version_field_path: "appVersion".to_string(),
                old_value: "0.0.0".to_string(),
                written: true,
            }];

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(result.files_were_staged);
        assert!(
            result
                .staged_files
                .contains(&PathBuf::from("/mock/project/charts/dep/values.yaml")),
            "version tracking manifest should be staged"
        );

        Ok(())
    }

    #[test]
    fn write_version_tracking_step_writes_dependency_version() -> anyhow::Result<()> {
        let tracking_path = PathBuf::from("/mock/project/charts/dep/Chart.yaml");
        let manifest_writer = Arc::new(MockManifestWriter::new().with_external_version_to_read(
            tracking_path.clone(),
            changeset_core::ManifestFormat::Yaml,
            "appVersion".to_string(),
            "0.9.0".to_string(),
        ));
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteVersionTrackingStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteVersionTrackingStep::new();
        let mut input = make_test_data();
        input.version_tracking_writes = vec![super::super::saga_data::VersionTrackingWrite {
            manifest_path: tracking_path,
            format: changeset_core::ManifestFormat::Yaml,
            version_field_path: "appVersion".to_string(),
            new_dependency_version: "1.0.1".parse()?,
        }];

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert_eq!(result.version_tracking_records.len(), 1);
        assert!(result.version_tracking_records[0].written);
        assert_eq!(result.version_tracking_records[0].old_value, "0.9.0");

        Ok(())
    }

    #[test]
    fn write_version_tracking_step_skips_empty_writes() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteVersionTrackingStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteVersionTrackingStep::new();
        let input = make_test_data();

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(result.version_tracking_records.is_empty());
        assert!(manifest_writer.external_written_versions().is_empty());

        Ok(())
    }

    #[test]
    fn write_version_tracking_step_compensate_restores_written_records() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteVersionTrackingStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteVersionTrackingStep::new();
        let mut input = make_test_data();
        input.version_tracking_records =
            vec![super::super::saga_data::VersionTrackingWriteRecord {
                manifest_path: PathBuf::from("/mock/project/charts/dep/Chart.yaml"),
                format: changeset_core::ManifestFormat::Yaml,
                version_field_path: "appVersion".to_string(),
                old_value: "0.9.0".to_string(),
                written: true,
            }];

        SagaStep::compensate(&step, &ctx, input)?;

        let restores = manifest_writer.restore_calls();
        assert_eq!(restores.len(), 1);
        assert_eq!(restores[0].version_str, "0.9.0");
        assert_eq!(
            restores[0].manifest_path,
            PathBuf::from("/mock/project/charts/dep/Chart.yaml")
        );

        Ok(())
    }

    #[test]
    fn write_version_tracking_step_compensate_skips_unwritten_records() -> anyhow::Result<()> {
        let manifest_writer = Arc::new(MockManifestWriter::new());
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::clone(&manifest_writer),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: WriteVersionTrackingStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = WriteVersionTrackingStep::new();
        let mut input = make_test_data();
        input.version_tracking_records =
            vec![super::super::saga_data::VersionTrackingWriteRecord {
                manifest_path: PathBuf::from("/mock/project/charts/dep/Chart.yaml"),
                format: changeset_core::ManifestFormat::Yaml,
                version_field_path: "appVersion".to_string(),
                old_value: "0.9.0".to_string(),
                written: false,
            }];

        SagaStep::compensate(&step, &ctx, input)?;

        assert!(
            manifest_writer.restore_calls().is_empty(),
            "restore_external_version should not be called for unwritten records"
        );

        Ok(())
    }

    #[test]
    fn stage_files_step_includes_version_tracking_manifest_paths() -> anyhow::Result<()> {
        let git_provider = Arc::new(MockGitProvider::new());
        let ctx = make_test_context(
            Arc::clone(&git_provider),
            Arc::new(MockManifestWriter::new()),
            Arc::new(MockChangesetReader::new()),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: StageFilesStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = StageFilesStep::new();
        let mut input = make_test_data();
        input.version_tracking_records =
            vec![super::super::saga_data::VersionTrackingWriteRecord {
                manifest_path: PathBuf::from("/mock/project/charts/tracked/values.yaml"),
                format: changeset_core::ManifestFormat::Yaml,
                version_field_path: "appVersion".to_string(),
                old_value: "0.0.0".to_string(),
                written: true,
            }];

        let result = SagaStep::execute(&step, &ctx, input)?;

        assert!(result.files_were_staged);
        assert!(
            result
                .staged_files
                .contains(&PathBuf::from("/mock/project/charts/tracked/values.yaml")),
            "version-tracking manifest path should be staged"
        );

        Ok(())
    }

    #[allow(clippy::items_after_statements)]
    mod rollback_integration {
        use changeset_core::{ChangeCategory, Changeset, PackageRelease};
        use changeset_saga::SagaBuilder;

        use crate::operations::release::steps::ChangesetFileState;

        use super::*;

        fn make_test_changeset(name: &str) -> Changeset {
            Changeset::new(
                format!("Fix {name}"),
                vec![PackageRelease::new(name.to_string(), BumpType::Patch)],
                ChangeCategory::Fixed,
            )
        }

        #[test]
        fn rollback_restores_manifests_when_commit_fails() {
            let git_provider = Arc::new(MockGitProvider::new());
            let manifest_writer = Arc::new(MockManifestWriter::new());
            let changeset_rw = Arc::new(MockChangesetReader::new().with_changeset(
                PathBuf::from("/mock/project/.changeset/changesets/fix.md"),
                make_test_changeset("pkg-a"),
            ));

            git_provider.set_fail_on_commit(true);

            let ctx = make_test_context(
                Arc::clone(&git_provider),
                Arc::clone(&manifest_writer),
                Arc::clone(&changeset_rw),
                Arc::new(MockReleaseStateIO::new()),
            );

            type WriteManifests = WriteManifestVersionsStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Stage = StageFilesStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Commit = CreateCommitStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;

            let saga = SagaBuilder::new()
                .first_step(WriteManifests::new())
                .then(Stage::new())
                .then(Commit::new("Release {new-version}".to_string(), false))
                .build();

            let input = make_test_data();

            let result = saga.execute(&ctx, input);
            assert!(result.is_err(), "saga should fail on commit");

            let written_versions = manifest_writer.written_versions();
            assert!(
                written_versions.len() >= 2,
                "should have written new version then restored old version"
            );

            let last_write = written_versions.last().expect("should have writes");
            assert_eq!(
                last_write.1.to_string(),
                "1.0.0",
                "last write should restore original version"
            );
        }

        #[test]
        fn rollback_resets_commit_when_tag_creation_fails() {
            let git_provider = Arc::new(MockGitProvider::new());
            let manifest_writer = Arc::new(MockManifestWriter::new());
            let changeset_rw = Arc::new(MockChangesetReader::new().with_changeset(
                PathBuf::from("/mock/project/.changeset/changesets/fix.md"),
                make_test_changeset("pkg-a"),
            ));

            git_provider.set_fail_on_create_tag(true);

            let ctx = make_test_context(
                Arc::clone(&git_provider),
                Arc::clone(&manifest_writer),
                Arc::clone(&changeset_rw),
                Arc::new(MockReleaseStateIO::new()),
            );

            type WriteManifests = WriteManifestVersionsStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Stage = StageFilesStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Commit = CreateCommitStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Tags = CreateTagsStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;

            let saga = SagaBuilder::new()
                .first_step(WriteManifests::new())
                .then(Stage::new())
                .then(Commit::new("Release {new-version}".to_string(), false))
                .then(Tags::new(&VersionOnlyTagNamer))
                .build();

            let input = make_test_data();

            let result = saga.execute(&ctx, input);
            assert!(result.is_err(), "saga should fail on tag creation");

            assert_eq!(git_provider.reset_count(), 1, "should have reset commit");
        }

        #[test]
        fn rollback_restores_deleted_changesets_on_failure() {
            let git_provider = Arc::new(MockGitProvider::new());
            let manifest_writer = Arc::new(MockManifestWriter::new());
            let changeset_path = PathBuf::from("/mock/project/.changeset/changesets/fix.md");
            let original_changeset = make_test_changeset("pkg-a");

            let changeset_rw = Arc::new(
                MockChangesetReader::new()
                    .with_changeset(changeset_path.clone(), original_changeset.clone()),
            );

            git_provider.set_fail_on_commit(true);

            let ctx = make_test_context(
                Arc::clone(&git_provider),
                Arc::clone(&manifest_writer),
                Arc::clone(&changeset_rw),
                Arc::new(MockReleaseStateIO::new()),
            );

            type WriteManifests = WriteManifestVersionsStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type DeleteChangesets = DeleteChangesetFilesStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Stage = StageFilesStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Commit = CreateCommitStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;

            let saga = SagaBuilder::new()
                .first_step(WriteManifests::new())
                .then(DeleteChangesets::new())
                .then(Stage::new())
                .then(Commit::new("Release {new-version}".to_string(), false))
                .build();

            let input = make_test_data();

            let result = saga.execute(&ctx, input);
            assert!(result.is_err(), "saga should fail on commit");

            let restored = changeset_rw.read_changeset(&changeset_path);
            assert!(
                restored.is_ok(),
                "changeset file should be restored after rollback"
            );
            let restored = restored.expect("changeset should exist");
            assert_eq!(restored.summary(), original_changeset.summary());
            assert_eq!(restored.category(), original_changeset.category());
        }

        #[test]
        fn remove_workspace_version_compensation_restores_conversion_version() {
            let git_provider = Arc::new(MockGitProvider::new());
            let manifest_writer = Arc::new(
                MockManifestWriter::new()
                    .with_workspace_version("2.0.0".parse().expect("valid version")),
            );
            let changeset_rw = Arc::new(MockChangesetReader::new());

            git_provider.set_fail_on_stage_files(true);

            let ctx = make_test_context(
                Arc::clone(&git_provider),
                Arc::clone(&manifest_writer),
                Arc::clone(&changeset_rw),
                Arc::new(MockReleaseStateIO::new()),
            );

            type RemoveWorkspace = RemoveWorkspaceVersionStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Stage = StageFilesStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;

            let saga = SagaBuilder::new()
                .first_step(RemoveWorkspace::new())
                .then(Stage::new())
                .build();

            let input = make_test_data()
                .with_workspace_version_conversion(Some(make_test_conversion("2.0.0")));

            let result = saga.execute(&ctx, input);
            assert!(result.is_err(), "saga should fail on stage");

            assert_eq!(
                manifest_writer.get_workspace_version(),
                Some("2.0.0".parse().expect("valid version")),
                "workspace version should be restored from the conversion, not from the first release"
            );
            assert!(
                !manifest_writer.workspace_version_removed(),
                "workspace version should be marked as not removed"
            );
        }

        #[test]
        fn rollback_restores_consumed_status_on_graduation_failure() {
            let git_provider = Arc::new(MockGitProvider::new());
            let manifest_writer = Arc::new(MockManifestWriter::new());
            let changeset_path = PathBuf::from("/mock/project/.changeset/changesets/fix.md");

            let mut consumed_changeset = make_test_changeset("pkg-a");
            consumed_changeset.set_consumed_for_prerelease(Some("1.0.1-alpha.1".to_string()));

            let changeset_rw = Arc::new(MockChangesetReader::new().with_consumed_changeset(
                changeset_path.clone(),
                consumed_changeset.clone(),
                "1.0.1-alpha.1".to_string(),
            ));

            git_provider.set_fail_on_commit(true);

            let ctx = make_test_context(
                Arc::clone(&git_provider),
                Arc::clone(&manifest_writer),
                Arc::clone(&changeset_rw),
                Arc::new(MockReleaseStateIO::new()),
            );

            type WriteManifests = WriteManifestVersionsStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type ClearConsumed = ClearChangesetsConsumedStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Stage = StageFilesStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Commit = CreateCommitStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;

            let saga = SagaBuilder::new()
                .first_step(WriteManifests::new())
                .then(ClearConsumed::new())
                .then(Stage::new())
                .then(Commit::new("Release {new-version}".to_string(), false))
                .build();

            let mut input = make_test_data();
            input.classification.is_graduating = true;
            input.consumed_files_cleared = vec![ChangesetFileState {
                path: changeset_path.clone(),
                original_consumed_status: Some("1.0.1-alpha.1".to_string()),
                backup: None,
            }];

            let result = saga.execute(&ctx, input);
            assert!(result.is_err(), "saga should fail on commit");

            let status = changeset_rw.get_consumed_status(&changeset_path);
            assert_eq!(
                status,
                Some("1.0.1-alpha.1".to_string()),
                "consumed status should be restored after rollback"
            );
        }

        #[test]
        fn rollback_restores_prerelease_consumed_marking_on_failure() {
            let git_provider = Arc::new(MockGitProvider::new());
            let manifest_writer = Arc::new(MockManifestWriter::new());
            let changeset_path = PathBuf::from("/mock/project/.changeset/changesets/fix.md");

            let changeset_rw = Arc::new(
                MockChangesetReader::new()
                    .with_changeset(changeset_path.clone(), make_test_changeset("pkg-a")),
            );

            git_provider.set_fail_on_commit(true);

            let ctx = make_test_context(
                Arc::clone(&git_provider),
                Arc::clone(&manifest_writer),
                Arc::clone(&changeset_rw),
                Arc::new(MockReleaseStateIO::new()),
            );

            type WriteManifests = WriteManifestVersionsStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type MarkConsumed = MarkChangesetsConsumedStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Stage = StageFilesStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;
            type Commit = CreateCommitStep<
                MockGitProvider,
                MockManifestWriter,
                MockChangesetReader,
                MockReleaseStateIO,
                MockChangelogWriter,
            >;

            let saga = SagaBuilder::new()
                .first_step(WriteManifests::new())
                .then(MarkConsumed::new())
                .then(Stage::new())
                .then(Commit::new("Release {new-version}".to_string(), false))
                .build();

            let mut input = make_test_data();
            input.classification.is_prerelease_release = true;
            input.changeset_files = vec![ChangesetFileState {
                path: changeset_path.clone(),
                original_consumed_status: None,
                backup: None,
            }];

            let result = saga.execute(&ctx, input);
            assert!(result.is_err(), "saga should fail on commit");

            let status = changeset_rw.get_consumed_status(&changeset_path);
            assert!(
                status.is_none(),
                "consumed status should be cleared after rollback (was not consumed before)"
            );
        }
    }

    #[test]
    fn clear_changesets_consumed_compensate_restores_consumed_status() -> anyhow::Result<()> {
        let changeset_path = PathBuf::from(".changeset/some-changeset.md");
        let changeset = changeset_core::Changeset::new(
            "test change".to_string(),
            vec![],
            changeset_core::ChangeCategory::Fixed,
        );
        let changeset_rw = Arc::new(MockChangesetReader::new().with_consumed_changeset(
            changeset_path.clone(),
            changeset,
            "1.0.0-alpha.1".to_string(),
        ));
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::new(MockManifestWriter::new()),
            Arc::clone(&changeset_rw),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: ClearChangesetsConsumedStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = ClearChangesetsConsumedStep::new();
        let mut input = make_test_data();
        input.consumed_files_cleared =
            vec![crate::operations::release::types::ChangesetFileState {
                path: changeset_path.clone(),
                original_consumed_status: Some("1.0.0-alpha.1".to_string()),
                backup: None,
            }];

        SagaStep::compensate(&step, &ctx, input)?;

        assert_eq!(
            changeset_rw.get_consumed_status(&changeset_path),
            Some("1.0.0-alpha.1".to_string()),
            "consumed status should be restored to the original version string"
        );

        Ok(())
    }

    #[test]
    fn clear_changesets_consumed_compensate_skips_files_without_original_status()
    -> anyhow::Result<()> {
        let changeset_path = PathBuf::from(".changeset/some-changeset.md");
        let changeset = changeset_core::Changeset::new(
            "test change".to_string(),
            vec![],
            changeset_core::ChangeCategory::Fixed,
        );
        let changeset_rw =
            Arc::new(MockChangesetReader::new().with_changeset(changeset_path.clone(), changeset));
        let ctx = make_test_context(
            Arc::new(MockGitProvider::new()),
            Arc::new(MockManifestWriter::new()),
            Arc::clone(&changeset_rw),
            Arc::new(MockReleaseStateIO::new()),
        );

        let step: ClearChangesetsConsumedStep<
            MockGitProvider,
            MockManifestWriter,
            MockChangesetReader,
            MockReleaseStateIO,
            MockChangelogWriter,
        > = ClearChangesetsConsumedStep::new();
        let mut input = make_test_data();
        input.consumed_files_cleared =
            vec![crate::operations::release::types::ChangesetFileState {
                path: changeset_path.clone(),
                original_consumed_status: None,
                backup: None,
            }];

        SagaStep::compensate(&step, &ctx, input)?;

        assert_eq!(
            changeset_rw.get_consumed_status(&changeset_path),
            None,
            "consumed status should remain absent when original was absent"
        );

        Ok(())
    }
}
