---
category: fixed
cargo-changeset: patch
---
Fix `release --convert` removing `workspace.package.version` while crates without pending changes still inherited it, and restore every converted `Cargo.toml` exactly as it was when the release is rolled back
