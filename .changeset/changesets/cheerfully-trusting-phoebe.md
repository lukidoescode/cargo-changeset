---
changeset-operations: major
---
`InitOperation::with_manifest_writer` and `InitOperation::with_interaction_provider` now set the operation's declared writer and interaction provider types instead of changing them, and `InitOperation::execute_simple` works on any configured operation
