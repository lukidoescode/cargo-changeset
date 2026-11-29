---
category: fixed
cargo-changeset: patch
---
Fix `release` leaving already-updated `Cargo.toml` files behind when writing versions fails partway, and restore released manifests exactly as they were on rollback
