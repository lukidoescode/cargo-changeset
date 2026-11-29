---
category: fixed
cargo-changeset: patch
---
Fix `release` reporting a successful rollback when restoring files failed; it now lists each step that could not be undone and every file it could not restore
