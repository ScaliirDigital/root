use std::{path::PathBuf, process::ExitCode};

use clap::Subcommand;

use crate::{
    cli::template::{StarterFile, write_files},
    core::{ISSUER, LOGO},
};

/// The issuer and logo of the built-in invoice template, so there is one
/// example company to maintain.
const SAMPLE: &[StarterFile] = &[
    (
        ISSUER,
        include_bytes!("../../assets/templates/invoice/fixture.json"),
    ),
    (
        LOGO,
        include_bytes!("../../assets/templates/invoice/logo.svg"),
    ),
];

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Create a brand directory with example data and a sample logo.
    #[command(after_help = "\
Examples:
  document brand init ./brand
")]
    Init {
        /// Directory to write into. Existing brand files are never replaced.
        directory: PathBuf,
    },
}

pub(crate) fn run(command: Command) -> ExitCode {
    let Command::Init { directory } = command;

    for (name, _) in SAMPLE {
        let path = directory.join(name);

        // Not `exists`: it misses a dangling link, and the write would follow it.
        if path.symlink_metadata().is_ok() {
            eprintln!("error: {} already exists", path.display());
            return ExitCode::FAILURE;
        }
    }

    write_files(&directory, SAMPLE)
}
