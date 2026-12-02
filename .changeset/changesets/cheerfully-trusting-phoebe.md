---
changeset-operations: major
---
Split `InitOperation` by the collaborators each step needs: `InitOperation::new` now takes the manifest writer and only offers `execute_plan`, the new `InitDirectoryOperation` creates the changeset directory without writing configuration (replacing `execute_simple`), and the new `InteractiveInitPlanner` builds an `InitPlan` with interactive prompts (replacing `prepare`); `with_manifest_writer`, `with_interaction_provider`, `execute`, and `execute_simple_plan` are removed
