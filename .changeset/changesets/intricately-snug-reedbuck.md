---
category: fixed
changeset-operations: patch
---
Rolling back a failed release now restores `Cargo.lock`, deleted changeset files, and changesets whose prerelease consumption was cleared during graduation exactly as they were, and removes a `Cargo.lock` the release created
