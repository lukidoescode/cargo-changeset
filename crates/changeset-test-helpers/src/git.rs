use std::process::Command;

use tempfile::TempDir;

pub fn init_git_repo(dir: &TempDir) {
    Command::new("git")
        .args(["init", "--initial-branch=main"])
        .current_dir(dir.path())
        .output()
        .expect("failed to init git repo");
    Command::new("git")
        .args(["config", "core.autocrlf", "false"])
        .current_dir(dir.path())
        .output()
        .expect("failed to configure git autocrlf");
    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(dir.path())
        .output()
        .expect("failed to configure git email");
    Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(dir.path())
        .output()
        .expect("failed to configure git name");
}

pub fn git_add_and_commit(dir: &TempDir, message: &str) {
    Command::new("git")
        .args(["add", "-A"])
        .current_dir(dir.path())
        .output()
        .expect("failed to git add");
    Command::new("git")
        .args(["commit", "-m", message])
        .current_dir(dir.path())
        .output()
        .expect("failed to git commit");
}

pub fn create_branch(dir: &TempDir, name: &str) {
    Command::new("git")
        .args(["checkout", "-b", name])
        .current_dir(dir.path())
        .output()
        .expect("failed to create branch");
}

pub fn lockfile_hash(dir: &TempDir) -> Vec<u8> {
    let output = Command::new("git")
        .args(["hash-object", "Cargo.lock"])
        .current_dir(dir.path())
        .output()
        .expect("failed to hash Cargo.lock");

    output.stdout
}

pub fn create_tag(dir: &TempDir, tag_name: &str, message: &str) {
    Command::new("git")
        .args(["tag", "-a", tag_name, "-m", message])
        .current_dir(dir.path())
        .output()
        .expect("failed to create tag");
}

pub fn add_git_remote(dir: &TempDir, name: &str, url: &str) {
    let output = Command::new("git")
        .args(["remote", "add", name, url])
        .current_dir(dir.path())
        .output()
        .expect("failed to add git remote");
    assert!(
        output.status.success(),
        "git remote add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_git_remote_configures_remote_url() {
        let dir = TempDir::new().expect("create temp dir");
        init_git_repo(&dir);

        add_git_remote(&dir, "origin", "https://github.com/owner/repo");

        let output = Command::new("git")
            .args(["remote", "get-url", "origin"])
            .current_dir(dir.path())
            .output()
            .expect("failed to read git remote");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "https://github.com/owner/repo"
        );
    }
}
