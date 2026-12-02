---
category: fixed
changeset-operations: patch
---
Converting inherited versions now rewrites every crate that inherits `workspace.package.version` before removing it, and rolling back a failed release, including a conversion that fails partway, restores every converted manifest byte for byte
