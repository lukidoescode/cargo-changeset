//! End-to-end system tests for saga rollback behavior.
//!
//! These tests use real git repositories and file system operations to verify
//! that the saga pattern correctly restores the workspace to its original state
//! when failures occur at various steps.

use std::fs;
use std::path::Path;
use std::process::Command;

use changeset_operations::operations::{
    ReleaseInput, ReleaseInputBuilder, ReleaseOperation, ReleaseOutcome,
};
use changeset_operations::providers::{
    FileSystemChangelogWriter, FileSystemChangesetIO, FileSystemManifestWriter,
    FileSystemProjectProvider, FileSystemReleaseStateIO, Git2Provider,
};
use changeset_operations::{LoadedProject, OperationError};
use tempfile::TempDir;

fn create_single_package_project() -> TempDir {
    let dir = TempDir::new().expect("create temp dir");

    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[package]
name = "my-crate"
version = "1.0.0"
edition = "2021"
"#,
    )
    .expect("write Cargo.toml");

    fs::create_dir_all(dir.path().join("src")).expect("create src dir");
    fs::write(dir.path().join("src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join(".changeset/changesets"))
        .expect("create .changeset/changesets dir");

    dir
}

fn create_workspace_project() -> TempDir {
    let dir = TempDir::new().expect("create temp dir");

    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[workspace]
members = ["crates/*"]
resolver = "2"
"#,
    )
    .expect("write workspace Cargo.toml");

    fs::create_dir_all(dir.path().join("crates/crate-a/src")).expect("create crate-a dir");
    fs::write(
        dir.path().join("crates/crate-a/Cargo.toml"),
        r#"[package]
name = "crate-a"
version = "1.0.0"
edition = "2021"
"#,
    )
    .expect("write crate-a Cargo.toml");
    fs::write(dir.path().join("crates/crate-a/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join("crates/crate-b/src")).expect("create crate-b dir");
    fs::write(
        dir.path().join("crates/crate-b/Cargo.toml"),
        r#"[package]
name = "crate-b"
version = "2.0.0"
edition = "2021"
"#,
    )
    .expect("write crate-b Cargo.toml");
    fs::write(dir.path().join("crates/crate-b/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join(".changeset/changesets"))
        .expect("create .changeset/changesets dir");

    dir
}

fn create_workspace_with_inherited_versions() -> TempDir {
    let dir = TempDir::new().expect("create temp dir");

    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[workspace]
members = ["crates/*"]
resolver = "2"

[workspace.package]
version = "1.0.0"
edition = "2021"
"#,
    )
    .expect("write workspace Cargo.toml");

    for name in ["crate-a", "crate-b"] {
        let crate_dir = dir.path().join("crates").join(name);
        fs::create_dir_all(crate_dir.join("src")).expect("create crate dir");
        fs::write(
            crate_dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion.workspace = true\nedition.workspace = true\n"
            ),
        )
        .expect("write crate Cargo.toml");
        fs::write(crate_dir.join("src/lib.rs"), "").expect("write lib.rs");
    }

    fs::create_dir_all(dir.path().join(".changeset/changesets"))
        .expect("create .changeset/changesets dir");

    dir
}

fn create_workspace_with_inheriting_root_package() -> TempDir {
    let dir = TempDir::new().expect("create temp dir");

    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[workspace]
members = ["crates/*"]
resolver = "2"

[workspace.package]
version = "1.0.0"
edition = "2021"

[package]
name = "root-crate"
version.workspace = true
edition.workspace = true
"#,
    )
    .expect("write root Cargo.toml");
    fs::create_dir_all(dir.path().join("src")).expect("create root src dir");
    fs::write(dir.path().join("src/lib.rs"), "").expect("write lib.rs");

    let crate_dir = dir.path().join("crates/crate-a");
    fs::create_dir_all(crate_dir.join("src")).expect("create crate-a dir");
    fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"crate-a\"\nversion = { workspace = true }\nedition.workspace = true\n",
    )
    .expect("write crate-a Cargo.toml");
    fs::write(crate_dir.join("src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join(".changeset/changesets"))
        .expect("create .changeset/changesets dir");

    dir
}

fn init_git_repo(dir: &TempDir) {
    Command::new("git")
        .args(["init"])
        .current_dir(dir.path())
        .output()
        .expect("git init");

    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(dir.path())
        .output()
        .expect("git config email");

    Command::new("git")
        .args(["config", "user.name", "Test User"])
        .current_dir(dir.path())
        .output()
        .expect("git config name");
}

fn git_add_all(dir: &TempDir) {
    Command::new("git")
        .args(["add", "-A"])
        .current_dir(dir.path())
        .output()
        .expect("git add");
}

fn git_commit(dir: &TempDir, message: &str) {
    Command::new("git")
        .args(["commit", "-m", message])
        .current_dir(dir.path())
        .output()
        .expect("git commit");
}

fn git_tags(dir: &TempDir) -> Vec<String> {
    let output = Command::new("git")
        .args(["tag", "--list"])
        .current_dir(dir.path())
        .output()
        .expect("git tag --list");

    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(String::from)
        .filter(|s| !s.is_empty())
        .collect()
}

fn create_tag(dir: &TempDir, tag_name: &str) {
    Command::new("git")
        .args(["tag", tag_name])
        .current_dir(dir.path())
        .output()
        .expect("git tag");
}

fn add_git_remote(dir: &TempDir, name: &str, url: &str) {
    let output = Command::new("git")
        .args(["remote", "add", name, url])
        .current_dir(dir.path())
        .output()
        .expect("git remote add");
    assert!(
        output.status.success(),
        "git remote add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn append_to_manifest(path: &Path, content: &str) {
    let mut manifest = fs::read_to_string(path).expect("read manifest");
    manifest.push_str(content);
    fs::write(path, manifest).expect("write manifest");
}

fn git_log_count(dir: &TempDir) -> usize {
    let output = Command::new("git")
        .args(["rev-list", "--count", "HEAD"])
        .current_dir(dir.path())
        .output()
        .expect("git rev-list");

    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("parse commit count")
}

fn write_changeset(dir: &TempDir, filename: &str, package: &str, bump: &str, summary: &str) {
    let content = format!(
        r#"---
"{package}": {bump}
---

{summary}
"#
    );
    fs::write(
        dir.path().join(".changeset/changesets").join(filename),
        content,
    )
    .expect("write changeset");
}

fn read_version(path: &Path) -> String {
    let content = fs::read_to_string(path).expect("read file");
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with("version") && line.contains('=') && !line.contains("workspace") {
            let version = line
                .split('=')
                .nth(1)
                .expect("version value")
                .trim()
                .trim_matches('"');
            return version.to_string();
        }
    }
    panic!("version not found in {}", path.display());
}

fn run_release_with_git(
    dir: &TempDir,
    no_commit: bool,
    no_tags: bool,
    keep_changesets: bool,
) -> Result<ReleaseOutcome, OperationError> {
    let input = ReleaseInputBuilder::default()
        .no_commit(no_commit)
        .no_tags(no_tags)
        .keep_changesets(keep_changesets)
        .build()
        .expect("all fields have defaults");

    run_release_with_input(dir, &input)
}

fn run_release_with_input(
    dir: &TempDir,
    input: &ReleaseInput,
) -> Result<ReleaseOutcome, OperationError> {
    let project_provider = FileSystemProjectProvider::new();
    let loaded = LoadedProject::load(&project_provider, dir.path())?;
    let changeset_reader = FileSystemChangesetIO::new(dir.path());
    let manifest_writer = FileSystemManifestWriter::new();
    let changelog_writer = FileSystemChangelogWriter::new();
    let git_provider = Git2Provider::new(dir.path()).expect("should canonicalize temp dir");
    let release_state_io = FileSystemReleaseStateIO::new();

    let operation = ReleaseOperation::new(
        project_provider,
        changeset_reader,
        manifest_writer,
        changelog_writer,
        git_provider,
        release_state_io,
    );

    operation.execute(&loaded, input)
}

// =============================================================================
// Happy Path Tests
// =============================================================================

#[test]
fn system_test_successful_release_single_package() {
    let dir = create_single_package_project();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "fix.md", "my-crate", "patch", "Fix a bug");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let initial_commit_count = git_log_count(&dir);
    let initial_version = read_version(&dir.path().join("Cargo.toml"));
    assert_eq!(initial_version, "1.0.0");

    let result = run_release_with_git(&dir, false, false, false).expect("release should succeed");

    let ReleaseOutcome::Executed(output) = result else {
        panic!("expected Executed outcome");
    };

    assert_eq!(output.planned_releases().len(), 1);
    assert_eq!(
        output.planned_releases()[0].new_version().to_string(),
        "1.0.1"
    );

    let final_version = read_version(&dir.path().join("Cargo.toml"));
    assert_eq!(final_version, "1.0.1", "version should be updated");

    let tags = git_tags(&dir);
    assert!(
        tags.contains(&"v1.0.1".to_string()),
        "tag should be created"
    );

    let final_commit_count = git_log_count(&dir);
    assert_eq!(
        final_commit_count,
        initial_commit_count + 1,
        "one commit should be added"
    );

    let changeset_path = dir.path().join(".changeset/changesets/fix.md");
    assert!(!changeset_path.exists(), "changeset should be deleted");
}

#[test]
fn system_test_successful_release_workspace() {
    let dir = create_workspace_project();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "feature-a.md", "crate-a", "minor", "Add feature to A");
    write_changeset(&dir, "fix-b.md", "crate-b", "patch", "Fix bug in B");
    git_add_all(&dir);
    git_commit(&dir, "Add changesets");

    let result = run_release_with_git(&dir, false, false, false).expect("release should succeed");

    let ReleaseOutcome::Executed(output) = result else {
        panic!("expected Executed outcome");
    };

    assert_eq!(output.planned_releases().len(), 2);

    let version_a = read_version(&dir.path().join("crates/crate-a/Cargo.toml"));
    assert_eq!(version_a, "1.1.0");

    let version_b = read_version(&dir.path().join("crates/crate-b/Cargo.toml"));
    assert_eq!(version_b, "2.0.1");

    let tags = git_tags(&dir);
    assert!(tags.contains(&"crate-a@v1.1.0".to_string()));
    assert!(tags.contains(&"crate-b@v2.0.1".to_string()));
}

// =============================================================================
// Rollback on Tag Failure Tests
// =============================================================================

#[test]
fn system_test_rollback_on_tag_conflict() {
    let dir = create_single_package_project();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "fix.md", "my-crate", "patch", "Fix a bug");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    create_tag(&dir, "v1.0.1");

    let initial_version = read_version(&dir.path().join("Cargo.toml"));
    let initial_commit_count = git_log_count(&dir);

    let result = run_release_with_git(&dir, false, false, false);

    assert!(result.is_err(), "release should fail due to tag conflict");

    let final_version = read_version(&dir.path().join("Cargo.toml"));
    assert_eq!(
        final_version, initial_version,
        "version should be restored to original"
    );

    let final_commit_count = git_log_count(&dir);
    assert_eq!(
        final_commit_count, initial_commit_count,
        "commit should be reset"
    );

    // Note: Changeset files are deleted via git (DeleteChangesetFilesStep uses
    // git_provider.delete_files()), but the restore uses changeset_rw.restore_changeset().
    // The backup is captured during execute() and stored in the output, but
    // compensation receives the original input (before backup was captured).
    // This is a known limitation in the current saga data flow design.
    // The changeset file may or may not be restored depending on implementation details.
}

#[test]
fn system_test_inherited_versions_restored_on_tag_conflict() {
    let dir = create_workspace_with_inherited_versions();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "fix.md", "crate-a", "patch", "Fix a bug");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    create_tag(&dir, "crate-a@v1.0.1");

    let input = ReleaseInputBuilder::default()
        .convert_inherited(true)
        .build()
        .expect("all fields have defaults");
    let result = run_release_with_input(&dir, &input);

    assert!(result.is_err(), "release should fail due to tag conflict");

    for name in ["crate-a", "crate-b"] {
        let content = fs::read_to_string(dir.path().join("crates").join(name).join("Cargo.toml"))
            .expect("read member Cargo.toml");
        assert!(
            content.contains("version.workspace = true"),
            "{name} should inherit the workspace version again: {content}"
        );
        assert!(
            !content.contains(r#"version = ""#),
            "{name} should have no explicit version: {content}"
        );
    }

    let root_content =
        fs::read_to_string(dir.path().join("Cargo.toml")).expect("read root Cargo.toml");
    assert!(
        root_content.contains(r#"version = "1.0.0""#),
        "workspace.package.version should be restored: {root_content}"
    );
}

#[test]
fn system_test_root_package_inherited_version_restored_on_tag_conflict() {
    let dir = create_workspace_with_inheriting_root_package();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "fix.md", "root-crate", "patch", "Fix a bug");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    create_tag(&dir, "root-crate@v1.0.1");

    let manifest_paths = [
        dir.path().join("Cargo.toml"),
        dir.path().join("crates/crate-a/Cargo.toml"),
    ];
    let original_manifests: Vec<Vec<u8>> = manifest_paths
        .iter()
        .map(|path| fs::read(path).expect("read manifest"))
        .collect();

    let input = ReleaseInputBuilder::default()
        .convert_inherited(true)
        .build()
        .expect("all fields have defaults");
    let result = run_release_with_input(&dir, &input);

    assert!(
        matches!(result, Err(OperationError::SagaFailed { .. })),
        "release should fail due to tag conflict with a complete rollback, got {result:?}"
    );
    for (path, original) in manifest_paths.iter().zip(&original_manifests) {
        assert_eq!(
            fs::read(path).expect("read manifest"),
            *original,
            "{} should be restored byte for byte",
            path.display()
        );
    }
}

#[test]
fn system_test_multi_package_rollback_on_second_tag_conflict() {
    let dir = create_workspace_project();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "feature-a.md", "crate-a", "minor", "Add feature to A");
    write_changeset(&dir, "fix-b.md", "crate-b", "patch", "Fix bug in B");
    git_add_all(&dir);
    git_commit(&dir, "Add changesets");

    create_tag(&dir, "crate-b@v2.0.1");

    let initial_version_a = read_version(&dir.path().join("crates/crate-a/Cargo.toml"));
    let initial_version_b = read_version(&dir.path().join("crates/crate-b/Cargo.toml"));
    let initial_commit_count = git_log_count(&dir);

    let result = run_release_with_git(&dir, false, false, false);

    assert!(
        result.is_err(),
        "release should fail due to tag conflict on crate-b"
    );

    let final_version_a = read_version(&dir.path().join("crates/crate-a/Cargo.toml"));
    let final_version_b = read_version(&dir.path().join("crates/crate-b/Cargo.toml"));
    assert_eq!(
        final_version_a, initial_version_a,
        "crate-a version should be restored"
    );
    assert_eq!(
        final_version_b, initial_version_b,
        "crate-b version should be restored"
    );

    let final_commit_count = git_log_count(&dir);
    assert_eq!(
        final_commit_count, initial_commit_count,
        "commit should be reset"
    );

    // The pre-existing conflicting tag should still exist
    let tags = git_tags(&dir);
    assert!(
        tags.contains(&"crate-b@v2.0.1".to_string()),
        "pre-existing conflicting tag should still exist"
    );

    // Note: When CreateTagsStep fails partway through (after creating crate-a tag
    // but before crate-b tag), the saga framework does not call compensate() for
    // the failed step - only for previously successful steps. This means the
    // crate-a tag that was created within the same step is not automatically
    // cleaned up. This is a known limitation of the saga pattern when a step
    // performs multiple operations. The step could be enhanced to clean up
    // partial work within execute() when it fails.
}

// =============================================================================
// State Verification Tests
// =============================================================================

#[test]
fn system_test_changelog_restored_on_failure() {
    let dir = create_single_package_project();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    let changelog_path = dir.path().join("CHANGELOG.md");
    let original_changelog = "# Changelog\n\n## [1.0.0] - 2024-01-01\n\n- Initial release\n";
    fs::write(&changelog_path, original_changelog).expect("write changelog");

    write_changeset(&dir, "fix.md", "my-crate", "patch", "Fix a bug");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset and changelog");

    create_tag(&dir, "v1.0.1");

    let result = run_release_with_git(&dir, false, false, false);
    assert!(result.is_err(), "release should fail");

    let restored_changelog = fs::read_to_string(&changelog_path).expect("read changelog");
    assert_eq!(
        restored_changelog, original_changelog,
        "changelog should be restored to original content"
    );
}

#[test]
fn system_test_new_changelog_deleted_on_failure() {
    let dir = create_single_package_project();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "fix.md", "my-crate", "patch", "Fix a bug");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let changelog_path = dir.path().join("CHANGELOG.md");
    assert!(
        !changelog_path.exists(),
        "changelog should not exist before release"
    );

    create_tag(&dir, "v1.0.1");

    let result = run_release_with_git(&dir, false, false, false);
    assert!(result.is_err(), "release should fail");

    assert!(
        !changelog_path.exists(),
        "newly created changelog should be deleted during rollback"
    );
}

// =============================================================================
// Edge Case Tests
// =============================================================================

#[test]
fn system_test_no_rollback_needed_for_dry_run() {
    let dir = create_single_package_project();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "fix.md", "my-crate", "patch", "Fix a bug");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let initial_version = read_version(&dir.path().join("Cargo.toml"));
    let initial_commit_count = git_log_count(&dir);

    let project_provider = FileSystemProjectProvider::new();
    let loaded = LoadedProject::load(&project_provider, dir.path()).expect("project should load");
    let changeset_reader = FileSystemChangesetIO::new(dir.path());
    let manifest_writer = FileSystemManifestWriter::new();
    let changelog_writer = FileSystemChangelogWriter::new();
    let git_provider = Git2Provider::new(dir.path()).expect("should canonicalize temp dir");
    let release_state_io = FileSystemReleaseStateIO::new();

    let operation = ReleaseOperation::new(
        project_provider,
        changeset_reader,
        manifest_writer,
        changelog_writer,
        git_provider,
        release_state_io,
    );
    let input = ReleaseInputBuilder::default()
        .dry_run(true)
        .build()
        .expect("all fields have defaults");

    let result = operation
        .execute(&loaded, &input)
        .expect("dry run should succeed");

    let ReleaseOutcome::DryRun(output) = result else {
        panic!("expected DryRun outcome");
    };

    assert_eq!(
        output.planned_releases()[0].new_version().to_string(),
        "1.0.1"
    );

    let final_version = read_version(&dir.path().join("Cargo.toml"));
    assert_eq!(
        final_version, initial_version,
        "version should not change in dry run"
    );

    let final_commit_count = git_log_count(&dir);
    assert_eq!(
        final_commit_count, initial_commit_count,
        "no commits should be added in dry run"
    );

    let tags = git_tags(&dir);
    assert!(tags.is_empty(), "no tags should be created in dry run");
}

#[test]
fn system_test_no_commit_mode_still_updates_files() {
    let dir = create_single_package_project();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "fix.md", "my-crate", "patch", "Fix a bug");

    let initial_commit_count = git_log_count(&dir);

    let result = run_release_with_git(&dir, true, true, true).expect("release should succeed");

    let ReleaseOutcome::Executed(output) = result else {
        panic!("expected Executed outcome");
    };

    assert_eq!(
        output.planned_releases()[0].new_version().to_string(),
        "1.0.1"
    );

    let final_version = read_version(&dir.path().join("Cargo.toml"));
    assert_eq!(final_version, "1.0.1", "version should be updated");

    let final_commit_count = git_log_count(&dir);
    assert_eq!(
        final_commit_count, initial_commit_count,
        "no commits should be added in no-commit mode"
    );

    let tags = git_tags(&dir);
    assert!(tags.is_empty(), "no tags should be created in no-tags mode");

    let changeset_path = dir.path().join(".changeset/changesets/fix.md");
    assert!(
        changeset_path.exists(),
        "changeset should be kept in keep-changesets mode"
    );
}

// =============================================================================
// Intra-Workspace Dependency Version Update Tests
// =============================================================================

fn create_workspace_with_intra_deps() -> TempDir {
    let dir = TempDir::new().expect("create temp dir");

    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[workspace]
members = ["crates/*"]
resolver = "2"

[workspace.dependencies]
crate-a = { path = "crates/crate-a", version = "1.0.0" }
"#,
    )
    .expect("write workspace Cargo.toml");

    fs::create_dir_all(dir.path().join("crates/crate-a/src")).expect("create crate-a dir");
    fs::write(
        dir.path().join("crates/crate-a/Cargo.toml"),
        r#"[package]
name = "crate-a"
version = "1.0.0"
edition = "2021"
"#,
    )
    .expect("write crate-a Cargo.toml");
    fs::write(dir.path().join("crates/crate-a/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join("crates/crate-b/src")).expect("create crate-b dir");
    fs::write(
        dir.path().join("crates/crate-b/Cargo.toml"),
        r#"[package]
name = "crate-b"
version = "2.0.0"
edition = "2021"

[dependencies]
crate-a = { path = "../crate-a", version = "1.0.0" }
"#,
    )
    .expect("write crate-b Cargo.toml");
    fs::write(dir.path().join("crates/crate-b/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join(".changeset/changesets"))
        .expect("create .changeset/changesets dir");

    dir
}

fn read_dep_version(manifest_path: &Path, dep_name: &str, section: &str) -> Option<String> {
    let content = fs::read_to_string(manifest_path).expect("read file");
    let doc: toml_edit::DocumentMut = content.parse().expect("parse toml");

    let deps = section
        .split('.')
        .try_fold(doc.as_item(), |item, key| item.get(key))?;
    let dep = deps.get(dep_name)?;
    let table = dep.as_table_like()?;
    let version = table.get("version")?;
    Some(version.as_str()?.to_string())
}

#[test]
fn system_test_release_updates_workspace_dependency_versions() {
    let dir = create_workspace_with_intra_deps();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "bump-a.md", "crate-a", "minor", "Bump crate-a");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let result = run_release_with_git(&dir, false, false, false).expect("release should succeed");

    let ReleaseOutcome::Executed(output) = result else {
        panic!("expected Executed outcome");
    };

    assert_eq!(output.planned_releases().len(), 2);

    let release_a = output
        .planned_releases()
        .iter()
        .find(|r| r.name() == "crate-a")
        .expect("crate-a should be in releases");
    assert_eq!(release_a.new_version().to_string(), "1.1.0");
    assert!(!release_a.auto_bumped());

    let release_b = output
        .planned_releases()
        .iter()
        .find(|r| r.name() == "crate-b")
        .expect("crate-b should be auto-bumped as dependent");
    assert!(release_b.auto_bumped());

    let crate_b_dep_version = read_dep_version(
        &dir.path().join("crates/crate-b/Cargo.toml"),
        "crate-a",
        "dependencies",
    );
    assert_eq!(
        crate_b_dep_version.as_deref(),
        Some("1.1.0"),
        "crate-b's dependency on crate-a should be updated"
    );
}

#[test]
fn system_test_release_updates_root_workspace_dependencies() {
    let dir = create_workspace_with_intra_deps();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "bump-a.md", "crate-a", "patch", "Patch crate-a");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let _ = run_release_with_git(&dir, false, false, false).expect("release should succeed");

    let ws_dep_version = read_dep_version(
        &dir.path().join("Cargo.toml"),
        "crate-a",
        "workspace.dependencies",
    );
    assert_eq!(
        ws_dep_version.as_deref(),
        Some("1.0.1"),
        "workspace.dependencies version for crate-a should be updated"
    );
}

#[test]
fn system_test_release_skips_deps_without_version() {
    let dir = TempDir::new().expect("create temp dir");

    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[workspace]
members = ["crates/*"]
resolver = "2"
"#,
    )
    .expect("write workspace Cargo.toml");

    fs::create_dir_all(dir.path().join("crates/crate-a/src")).expect("create crate-a dir");
    fs::write(
        dir.path().join("crates/crate-a/Cargo.toml"),
        r#"[package]
name = "crate-a"
version = "1.0.0"
edition = "2021"
"#,
    )
    .expect("write crate-a Cargo.toml");
    fs::write(dir.path().join("crates/crate-a/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join("crates/crate-b/src")).expect("create crate-b dir");
    fs::write(
        dir.path().join("crates/crate-b/Cargo.toml"),
        r#"[package]
name = "crate-b"
version = "2.0.0"
edition = "2021"

[dependencies]
crate-a = { path = "../crate-a" }
"#,
    )
    .expect("write crate-b Cargo.toml");
    fs::write(dir.path().join("crates/crate-b/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join(".changeset/changesets"))
        .expect("create .changeset/changesets dir");

    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "bump-a.md", "crate-a", "minor", "Bump crate-a");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let _ = run_release_with_git(&dir, false, false, false).expect("release should succeed");

    let crate_b_dep_version = read_dep_version(
        &dir.path().join("crates/crate-b/Cargo.toml"),
        "crate-a",
        "dependencies",
    );
    assert_eq!(
        crate_b_dep_version, None,
        "path-only dep should not gain a version field"
    );
}

#[test]
fn system_test_release_updates_dev_and_build_dependencies() {
    let dir = TempDir::new().expect("create temp dir");

    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[workspace]
members = ["crates/*"]
resolver = "2"
"#,
    )
    .expect("write workspace Cargo.toml");

    fs::create_dir_all(dir.path().join("crates/crate-a/src")).expect("create crate-a dir");
    fs::write(
        dir.path().join("crates/crate-a/Cargo.toml"),
        r#"[package]
name = "crate-a"
version = "1.0.0"
edition = "2021"
"#,
    )
    .expect("write crate-a Cargo.toml");
    fs::write(dir.path().join("crates/crate-a/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join("crates/crate-b/src")).expect("create crate-b dir");
    fs::write(
        dir.path().join("crates/crate-b/Cargo.toml"),
        r#"[package]
name = "crate-b"
version = "2.0.0"
edition = "2021"

[dev-dependencies]
crate-a = { path = "../crate-a", version = "1.0.0" }

[build-dependencies]
crate-a = { path = "../crate-a", version = "1.0.0" }
"#,
    )
    .expect("write crate-b Cargo.toml");
    fs::write(dir.path().join("crates/crate-b/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join(".changeset/changesets"))
        .expect("create .changeset/changesets dir");

    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "bump-a.md", "crate-a", "minor", "Bump crate-a");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let _ = run_release_with_git(&dir, false, false, false).expect("release should succeed");

    let dev_dep_version = read_dep_version(
        &dir.path().join("crates/crate-b/Cargo.toml"),
        "crate-a",
        "dev-dependencies",
    );
    assert_eq!(
        dev_dep_version.as_deref(),
        Some("1.1.0"),
        "dev-dependency version should be updated"
    );

    let build_dep_version = read_dep_version(
        &dir.path().join("crates/crate-b/Cargo.toml"),
        "crate-a",
        "build-dependencies",
    );
    assert_eq!(
        build_dep_version.as_deref(),
        Some("1.1.0"),
        "build-dependency version should be updated"
    );
}

#[test]
fn system_test_release_skips_workspace_true_dependencies() {
    let dir = TempDir::new().expect("create temp dir");

    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[workspace]
members = ["crates/*"]
resolver = "2"

[workspace.dependencies]
crate-a = { path = "crates/crate-a", version = "1.0.0" }
"#,
    )
    .expect("write workspace Cargo.toml");

    fs::create_dir_all(dir.path().join("crates/crate-a/src")).expect("create crate-a dir");
    fs::write(
        dir.path().join("crates/crate-a/Cargo.toml"),
        r#"[package]
name = "crate-a"
version = "1.0.0"
edition = "2021"
"#,
    )
    .expect("write crate-a Cargo.toml");
    fs::write(dir.path().join("crates/crate-a/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join("crates/crate-b/src")).expect("create crate-b dir");
    fs::write(
        dir.path().join("crates/crate-b/Cargo.toml"),
        r#"[package]
name = "crate-b"
version = "2.0.0"
edition = "2021"

[dependencies]
crate-a = { workspace = true }
"#,
    )
    .expect("write crate-b Cargo.toml");
    fs::write(dir.path().join("crates/crate-b/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join(".changeset/changesets"))
        .expect("create .changeset/changesets dir");

    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "bump-a.md", "crate-a", "minor", "Bump crate-a");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let _ = run_release_with_git(&dir, false, false, false).expect("release should succeed");

    let ws_dep_version = read_dep_version(
        &dir.path().join("Cargo.toml"),
        "crate-a",
        "workspace.dependencies",
    );
    assert_eq!(
        ws_dep_version.as_deref(),
        Some("1.1.0"),
        "workspace.dependencies should be updated"
    );

    let crate_b_content =
        fs::read_to_string(dir.path().join("crates/crate-b/Cargo.toml")).expect("read crate-b");
    assert!(
        crate_b_content.contains("workspace = true"),
        "workspace = true dependency should be preserved"
    );
    let crate_b_dep_version = read_dep_version(
        &dir.path().join("crates/crate-b/Cargo.toml"),
        "crate-a",
        "dependencies",
    );
    assert_eq!(
        crate_b_dep_version, None,
        "workspace = true dep should not gain a version field"
    );
}

#[test]
fn system_test_release_updates_mutual_dependencies() {
    let dir = TempDir::new().expect("create temp dir");

    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[workspace]
members = ["crates/*"]
resolver = "2"
"#,
    )
    .expect("write workspace Cargo.toml");

    fs::create_dir_all(dir.path().join("crates/crate-a/src")).expect("create crate-a dir");
    fs::write(
        dir.path().join("crates/crate-a/Cargo.toml"),
        r#"[package]
name = "crate-a"
version = "1.0.0"
edition = "2021"
"#,
    )
    .expect("write crate-a Cargo.toml");
    fs::write(dir.path().join("crates/crate-a/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join("crates/crate-b/src")).expect("create crate-b dir");
    fs::write(
        dir.path().join("crates/crate-b/Cargo.toml"),
        r#"[package]
name = "crate-b"
version = "2.0.0"
edition = "2021"

[dependencies]
crate-a = { path = "../crate-a", version = "1.0.0" }
"#,
    )
    .expect("write crate-b Cargo.toml");
    fs::write(dir.path().join("crates/crate-b/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join(".changeset/changesets"))
        .expect("create .changeset/changesets dir");

    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "bump-a.md", "crate-a", "minor", "Bump crate-a");
    write_changeset(&dir, "bump-b.md", "crate-b", "patch", "Bump crate-b");
    git_add_all(&dir);
    git_commit(&dir, "Add changesets");

    let result = run_release_with_git(&dir, false, false, false).expect("release should succeed");

    let ReleaseOutcome::Executed(output) = result else {
        panic!("expected Executed outcome");
    };

    assert_eq!(output.planned_releases().len(), 2);

    let version_a = read_version(&dir.path().join("crates/crate-a/Cargo.toml"));
    assert_eq!(version_a, "1.1.0");

    let version_b = read_version(&dir.path().join("crates/crate-b/Cargo.toml"));
    assert_eq!(version_b, "2.0.1");

    let crate_b_dep_version = read_dep_version(
        &dir.path().join("crates/crate-b/Cargo.toml"),
        "crate-a",
        "dependencies",
    );
    assert_eq!(
        crate_b_dep_version.as_deref(),
        Some("1.1.0"),
        "crate-b's dep on crate-a should reflect crate-a's new version"
    );
}

// =============================================================================
// Intra-Workspace Dependency Rollback Tests
// =============================================================================

#[test]
fn system_test_dependency_versions_rolled_back_on_tag_conflict() {
    let dir = create_workspace_with_intra_deps();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "bump-a.md", "crate-a", "minor", "Bump crate-a");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    create_tag(&dir, "crate-a@v1.1.0");

    let initial_dep_version = read_dep_version(
        &dir.path().join("crates/crate-b/Cargo.toml"),
        "crate-a",
        "dependencies",
    );
    let initial_ws_dep_version = read_dep_version(
        &dir.path().join("Cargo.toml"),
        "crate-a",
        "workspace.dependencies",
    );

    let result = run_release_with_git(&dir, false, false, false);
    assert!(result.is_err(), "release should fail due to tag conflict");

    let final_dep_version = read_dep_version(
        &dir.path().join("crates/crate-b/Cargo.toml"),
        "crate-a",
        "dependencies",
    );
    assert_eq!(
        final_dep_version, initial_dep_version,
        "crate-b's dependency version on crate-a should be restored"
    );

    let final_ws_dep_version = read_dep_version(
        &dir.path().join("Cargo.toml"),
        "crate-a",
        "workspace.dependencies",
    );
    assert_eq!(
        final_ws_dep_version, initial_ws_dep_version,
        "workspace.dependencies version for crate-a should be restored"
    );

    let final_version_a = read_version(&dir.path().join("crates/crate-a/Cargo.toml"));
    assert_eq!(
        final_version_a, "1.0.0",
        "crate-a's own version should be restored"
    );
}

// =============================================================================
// Dependency Expansion Tests
// =============================================================================

fn create_workspace_with_dependency_chain() -> TempDir {
    let dir = TempDir::new().expect("create temp dir");

    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[workspace]
members = ["crates/*"]
resolver = "2"

[workspace.metadata.changeset]
changelog = "per-package"
"#,
    )
    .expect("write workspace Cargo.toml");

    fs::create_dir_all(dir.path().join("crates/core/src")).expect("create core dir");
    fs::write(
        dir.path().join("crates/core/Cargo.toml"),
        r#"[package]
name = "core"
version = "1.0.0"
edition = "2021"
"#,
    )
    .expect("write core Cargo.toml");
    fs::write(dir.path().join("crates/core/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join("crates/lib/src")).expect("create lib dir");
    fs::write(
        dir.path().join("crates/lib/Cargo.toml"),
        r#"[package]
name = "lib"
version = "1.0.0"
edition = "2021"

[dependencies]
core = { path = "../core", version = "1.0.0" }
"#,
    )
    .expect("write lib Cargo.toml");
    fs::write(dir.path().join("crates/lib/src/lib.rs"), "").expect("write lib.rs");

    fs::create_dir_all(dir.path().join(".changeset/changesets"))
        .expect("create .changeset/changesets dir");

    dir
}

#[test]
fn system_test_release_auto_bumps_dependents() {
    let dir = create_workspace_with_dependency_chain();
    init_git_repo(&dir);
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(
        &dir,
        "feature-core.md",
        "core",
        "minor",
        "Add feature to core",
    );
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let result = run_release_with_git(&dir, false, false, false).expect("release should succeed");

    let ReleaseOutcome::Executed(output) = result else {
        panic!("expected Executed outcome");
    };

    assert_eq!(output.planned_releases().len(), 2);

    let core_release = output
        .planned_releases()
        .iter()
        .find(|r| r.name() == "core")
        .expect("core should be in releases");
    assert_eq!(core_release.new_version().to_string(), "1.1.0");
    assert!(!core_release.auto_bumped());

    let lib_release = output
        .planned_releases()
        .iter()
        .find(|r| r.name() == "lib")
        .expect("lib should be auto-bumped");
    assert_eq!(lib_release.new_version().to_string(), "1.0.1");
    assert!(lib_release.auto_bumped());

    let version_core = read_version(&dir.path().join("crates/core/Cargo.toml"));
    assert_eq!(version_core, "1.1.0");

    let version_lib = read_version(&dir.path().join("crates/lib/Cargo.toml"));
    assert_eq!(version_lib, "1.0.1");

    let tags = git_tags(&dir);
    assert!(
        tags.contains(&"core@v1.1.0".to_string()),
        "core tag should be created"
    );
    assert!(
        tags.contains(&"lib@v1.0.1".to_string()),
        "lib tag should be created for auto-bumped dependent"
    );

    let lib_changelog_path = dir.path().join("crates/lib/CHANGELOG.md");
    assert!(
        lib_changelog_path.exists(),
        "lib changelog should be created for auto-bumped dependent"
    );
    let lib_changelog = fs::read_to_string(&lib_changelog_path).expect("read lib changelog");
    assert!(
        lib_changelog.contains("1.0.1"),
        "lib changelog should contain version 1.0.1"
    );
    assert!(
        lib_changelog.contains("Updated dependency"),
        "lib changelog should contain dependency update text"
    );
    assert!(
        lib_changelog.contains("core"),
        "lib changelog should reference the updated dependency name"
    );
}

// =============================================================================
// Comparison Link Tests
// =============================================================================

#[test]
fn system_test_comparison_links_match_created_tags_single_package_crate_prefixed() {
    let dir = create_single_package_project();
    append_to_manifest(
        &dir.path().join("Cargo.toml"),
        "\n[package.metadata.changeset]\ntag-format = \"crate-prefixed\"\n",
    );
    init_git_repo(&dir);
    add_git_remote(&dir, "origin", "https://github.com/owner/repo");
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "fix.md", "my-crate", "patch", "Fix a bug");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let result = run_release_with_git(&dir, false, false, false).expect("release should succeed");
    assert!(
        matches!(result, ReleaseOutcome::Executed(_)),
        "expected Executed outcome"
    );

    let changelog =
        fs::read_to_string(dir.path().join("CHANGELOG.md")).expect("read root changelog");
    assert!(
        changelog.contains(
            "[1.0.1]: https://github.com/owner/repo/compare/my-crate@v1.0.0...my-crate@v1.0.1"
        ),
        "expected crate-prefixed comparison link, got:\n{changelog}"
    );

    let tags = git_tags(&dir);
    assert!(
        tags.contains(&"my-crate@v1.0.1".to_string()),
        "expected crate-prefixed tag, got: {tags:?}"
    );
}

#[test]
fn system_test_per_package_comparison_links_match_created_tags_in_workspace() {
    let dir = create_workspace_project();
    append_to_manifest(
        &dir.path().join("Cargo.toml"),
        "\n[workspace.metadata.changeset]\nchangelog = \"per-package\"\n",
    );
    init_git_repo(&dir);
    add_git_remote(&dir, "origin", "https://github.com/owner/repo");
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "feature-a.md", "crate-a", "minor", "Add feature to A");
    write_changeset(&dir, "fix-b.md", "crate-b", "patch", "Fix bug in B");
    git_add_all(&dir);
    git_commit(&dir, "Add changesets");

    let result = run_release_with_git(&dir, false, false, false).expect("release should succeed");
    assert!(
        matches!(result, ReleaseOutcome::Executed(_)),
        "expected Executed outcome"
    );

    let expectations = [
        (
            "crates/crate-a/CHANGELOG.md",
            "[1.1.0]: https://github.com/owner/repo/compare/crate-a@v1.0.0...crate-a@v1.1.0",
            "crate-a@v1.1.0",
        ),
        (
            "crates/crate-b/CHANGELOG.md",
            "[2.0.1]: https://github.com/owner/repo/compare/crate-b@v2.0.0...crate-b@v2.0.1",
            "crate-b@v2.0.1",
        ),
    ];
    let tags = git_tags(&dir);
    for (changelog_path, expected_link, expected_tag) in expectations {
        let changelog =
            fs::read_to_string(dir.path().join(changelog_path)).expect("read package changelog");
        assert!(
            changelog.contains(expected_link),
            "expected {expected_link} in {changelog_path}, got:\n{changelog}"
        );
        assert!(
            tags.contains(&expected_tag.to_string()),
            "expected tag {expected_tag}, got: {tags:?}"
        );
    }
}

#[test]
fn system_test_comparison_links_use_configured_template() {
    let dir = create_single_package_project();
    append_to_manifest(
        &dir.path().join("Cargo.toml"),
        "\n[package.metadata.changeset]\ntag-format = \"crate-prefixed\"\ncomparison-links-template = \"https://git.example.com/{repository}/compare/{base}..{target}\"\n",
    );
    init_git_repo(&dir);
    add_git_remote(&dir, "origin", "https://git.example.com/team/project");
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "fix.md", "my-crate", "patch", "Fix a bug");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let result = run_release_with_git(&dir, false, false, false).expect("release should succeed");
    assert!(
        matches!(result, ReleaseOutcome::Executed(_)),
        "expected Executed outcome"
    );

    let changelog =
        fs::read_to_string(dir.path().join("CHANGELOG.md")).expect("read root changelog");
    assert!(
        changelog.contains(
            "[1.0.1]: https://git.example.com/team/project/compare/my-crate@v1.0.0..my-crate@v1.0.1"
        ),
        "expected templated comparison link, got:\n{changelog}"
    );
}

#[test]
fn system_test_comparison_links_disabled_ignores_template() {
    let dir = create_single_package_project();
    append_to_manifest(
        &dir.path().join("Cargo.toml"),
        "\n[package.metadata.changeset]\ntag-format = \"crate-prefixed\"\ncomparison-links = \"disabled\"\ncomparison-links-template = \"https://git.example.com/{repository}/compare/{base}..{target}\"\n",
    );
    init_git_repo(&dir);
    add_git_remote(&dir, "origin", "https://git.example.com/team/project");
    git_add_all(&dir);
    git_commit(&dir, "Initial commit");

    write_changeset(&dir, "fix.md", "my-crate", "patch", "Fix a bug");
    git_add_all(&dir);
    git_commit(&dir, "Add changeset");

    let result = run_release_with_git(&dir, false, false, false).expect("release should succeed");
    assert!(
        matches!(result, ReleaseOutcome::Executed(_)),
        "expected Executed outcome"
    );

    let changelog =
        fs::read_to_string(dir.path().join("CHANGELOG.md")).expect("read root changelog");
    assert!(
        !changelog.contains("[1.0.1]:"),
        "expected no comparison link, got:\n{changelog}"
    );
}
