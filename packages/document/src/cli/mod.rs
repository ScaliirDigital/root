mod brand;
mod compile;
mod styles;
mod template;

use crate::{core, server};
use clap::{Parser, Subcommand};
use std::{path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(
    name = "document",
    version,
    about = "Deterministic PDFs from Typst templates | check, publish, compile"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Render a Typst template into PDF.
    ///
    /// For a template with the type `invoice` in `template.json`, the example data
    /// must be a valid invoice of its profile, and the PDF is the one the server
    /// renders, with the XML attached.
    #[command(after_help = "\
Examples:
  document compile example/main.typ
  document compile example/main.typ --output example.pdf
  document compile documents/sales/invoice/main.typ --brand documents/brand
  document compile documents/sales/invoice/main.typ --lang en
")]
    Compile {
        /// Typst entrypoint.
        input: PathBuf,

        /// Output PDF path. Defaults to the input with a .pdf extension.
        ///
        /// For a template with `languages` in `template.json`, each PDF has its
        /// language in the name: `example.pdf` becomes `example.de.pdf`.
        #[arg(short, long)]
        output: Option<PathBuf>,

        /// Brand directory to use instead of the one `template.json` names.
        #[arg(long, value_name = "DIRECTORY")]
        brand: Option<PathBuf>,

        /// Render only this language instead of every one `template.json` lists.
        #[arg(long, value_name = "LANGUAGE")]
        lang: Option<String>,
    },

    /// Create, check, and publish the identity and the logo that templates share.
    Brand {
        #[command(subcommand)]
        command: brand::Command,
    },

    /// Validate and publish document templates.
    Template {
        #[command(subcommand)]
        command: template::Command,
    },

    /// Serve document rendering over HTTP.
    #[command(after_help = "\
Examples:
  document serve
  document serve --listen 127.0.0.1:8080
")]
    Serve {
        /// Address the server listens on.
        #[arg(long, default_value = "0.0.0.0:8080")]
        listen: String,
    },

    /// Internal isolated rendering worker.
    #[command(hide = true)]
    Worker,
    // TODO: Convert supported structured document formats into compliant PDFs.
    //
    // Examples:
    //   document convert invoice.ledes
    //   document convert invoice.ledes --output invoice.pdf
}

pub fn run() -> ExitCode {
    match Cli::parse().command {
        Command::Compile {
            input,
            output,
            brand,
            lang,
        } => with_pool(|| compile::run(input, output, brand.as_deref(), lang)),
        Command::Brand { command } => brand::run(command),
        Command::Template { command } => with_pool(|| template::run(command)),

        // `serve` owns the pool end to end, including shutdown.
        Command::Serve { listen } => server::start(&listen),

        Command::Worker => {
            let mut stdin = std::io::stdin().lock();
            let mut stdout = std::io::stdout().lock();

            core::run_worker(&mut stdin, &mut stdout)
        }
    }
}

/// Configures the worker pool before running a command that renders.
fn with_pool(run: impl FnOnce() -> ExitCode) -> ExitCode {
    match core::initialize() {
        Ok(()) => run(),
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
