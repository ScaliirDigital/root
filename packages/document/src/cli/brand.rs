use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::Subcommand;

use crate::{
    cli::{
        styles,
        template::{StarterFile, broken, show, upload, write_files},
    },
    core::{Files, IDENTITY, LOGO},
    storage::parse_id,
};

/// The example company. The tests render the built-in invoice template with it.
const SAMPLE: &[StarterFile] = &[
    (IDENTITY, include_bytes!("../../assets/brand/identity.json")),
    (LOGO, include_bytes!("../../assets/brand/logo.svg")),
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

    /// Validate a local brand directory.
    #[command(after_help = "\
Examples:
  document brand check ./brand
")]
    Check {
        /// Directory with `identity.json` and `logo.svg`.
        directory: PathBuf,
    },

    /// Print the content hash of a local brand directory.
    ///
    /// The same address the server derives at publish time, so a brand can be
    /// compared against a published version without uploading it. An invalid
    /// brand has no hash, because it cannot be published either.
    #[command(after_help = "\
Examples:
  document brand hash ./brand
  test \"$(document brand hash ./brand)\" = \"$(document brand get acme 1 | jq -r .content_hash)\"
")]
    Hash {
        /// Directory with `identity.json` and `logo.svg`.
        directory: PathBuf,
    },

    /// Publish a local brand directory as a new immutable version.
    ///
    /// The brand is checked completely before anything is uploaded.
    #[command(after_help = "\
Examples:
  document brand publish acme ./brand
  document brand publish acme ./brand --server https://documents.example.com
")]
    Publish {
        /// Stable identifier of the brand.
        #[arg(value_parser = parse_id)]
        brand_id: String,

        /// Directory with `identity.json` and `logo.svg`.
        directory: PathBuf,

        /// Document server base URL.
        #[arg(long, default_value = "http://localhost:8080")]
        server: String,
    },

    /// List published brands and their versions.
    #[command(after_help = "\
Examples:
  document brand list
  document brand list --server https://documents.example.com
")]
    List {
        /// Document server base URL.
        #[arg(long, default_value = "http://localhost:8080")]
        server: String,
    },

    /// Show the manifest of one published version.
    ///
    /// File contents are not included -- the manifest carries their hashes.
    #[command(after_help = "\
Examples:
  document brand get acme 1
  document brand get acme 3 --server https://documents.example.com
")]
    Get {
        /// Stable identifier of the brand.
        #[arg(value_parser = parse_id)]
        brand_id: String,

        /// Version to show.
        version: u32,

        /// Document server base URL.
        #[arg(long, default_value = "http://localhost:8080")]
        server: String,
    },
}

pub(crate) fn run(command: Command) -> ExitCode {
    match command {
        Command::Init { directory } => init(&directory),
        Command::Check { directory } => check(&directory),
        Command::Hash { directory } => hash(&directory),

        Command::Publish {
            brand_id,
            directory,
            server,
        } => match Files::read_brand(&directory) {
            Ok(files) => upload(
                "brands",
                &brand_id,
                &directory,
                &server,
                reqwest::blocking::multipart::Form::new(),
                files,
            ),
            Err(error) => broken(&directory, &[error.to_string()], &[]),
        },

        Command::List { server } => show(&server, "/brands"),

        Command::Get {
            brand_id,
            version,
            server,
        } => show(&server, &format!("/brands/{brand_id}/{version}")),
    }
}

fn check(directory: &Path) -> ExitCode {
    match Files::read_brand(directory) {
        Ok(files) => {
            println!(
                "{}  {} {} ({} files)",
                styles::ok("PASSED"),
                directory.display(),
                &files.hash().to_string()[..12],
                files.content.len(),
            );
            ExitCode::SUCCESS
        }
        Err(error) => broken(directory, &[error.to_string()], &[]),
    }
}

/// Prints the hash and nothing else, so a shell can capture it.
fn hash(directory: &Path) -> ExitCode {
    match Files::read_brand(directory) {
        Ok(files) => {
            println!("{}", files.hash());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn init(directory: &Path) -> ExitCode {
    for (name, _) in SAMPLE {
        let path = directory.join(name);

        // Not `exists`: it misses a dangling link, and the write would follow it.
        if path.symlink_metadata().is_ok() {
            eprintln!("error: {} already exists", path.display());
            return ExitCode::FAILURE;
        }
    }

    write_files(directory, SAMPLE)
}
