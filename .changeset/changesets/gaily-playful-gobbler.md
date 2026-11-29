---
changeset-operations: major
---
`AddOperation`, `StatusOperation`, `VerifyOperation`, `ReleaseOperation`, and `InitOperation` now take a `LoadedProject` instead of a start path; `InitOperation::prepare_simple` is replaced by `InitPlan::build`
