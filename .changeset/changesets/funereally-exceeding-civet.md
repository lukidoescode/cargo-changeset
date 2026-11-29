---
changeset-operations: major
---
Split `ProjectProvider` into `ProjectDiscoverer`, `ChangesetConfigLoader`, `ChangesetDirectoryProvider`, and `AdditionalPackageDiscoverer` so operations and implementors depend only on what they use
