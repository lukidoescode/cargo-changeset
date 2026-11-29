use std::path::Path;

use changeset_operations::LoadedProject;
use changeset_operations::operations::StatusOperation;
use changeset_operations::providers::{
    FileSystemChangesetIO, FileSystemManifestWriter, FileSystemProjectProvider,
};

use crate::error::Result;
use crate::output::{CliWriter, PlainTextStatusFormatter, StatusFormatter};

pub(super) fn run(start_path: &Path, writer: &dyn CliWriter) -> Result<()> {
    let project_provider = FileSystemProjectProvider::new();
    let loaded = LoadedProject::load(&project_provider, start_path)?;
    let changeset_reader = FileSystemChangesetIO::new(loaded.project().root());
    let inherited_checker = FileSystemManifestWriter::new();

    let operation = StatusOperation::new(project_provider, changeset_reader, inherited_checker);
    let output = operation.execute(&loaded)?;

    let formatter = PlainTextStatusFormatter;
    writer.raw(&formatter.format_status(&output));

    Ok(())
}
