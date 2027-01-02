use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Subcommand, ValueEnum};

use crate::{
    cli::styles,
    core::{
        CompileError, Files, Job, Limits, REQUEST, RenderOptions, TEMPLATE, brand_from, compile,
    },
    storage::parse_id,
};

/// The part of the publish response worth showing. Everything else the server
/// sends back is either already known here or only interesting on failure.
#[derive(serde::Deserialize)]
struct PublishedVersion {
    version: u32,
    content_hash: String,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Validate a local template directory.
    ///
    /// By convention, the directory contains `main.typ` as its entrypoint,
    /// `__data/request.json` as its example request, and `template.json` if it
    /// reads a brand or produces invoices. It may contain assets and nested
    /// component directories.
    ///
    /// Only the page is rendered. The data of an invoice is first checked at
    /// publish.
    #[command(after_help = "\
Examples:
  document template check ./documents/invoice
  document template check ./documents/invoice --entrypoint src/main.typ
  document template check ./documents/invoice --data examples/reverse-charge.json
  document template check ./documents/sales/invoice --brand ./documents/brand
")]
    Check {
        /// Root directory of the template bundle.
        directory: PathBuf,

        /// Entrypoint relative to the template directory.
        #[arg(long, default_value = "main.typ")]
        entrypoint: PathBuf,

        /// Example render request, relative to the current directory.
        ///
        /// Defaults to `__data/request.json` beside the entrypoint.
        #[arg(long)]
        data: Option<PathBuf>,

        /// Brand directory to use instead of the one `template.json` names.
        #[arg(long, value_name = "DIRECTORY")]
        brand: Option<PathBuf>,
    },

    /// Publish a local template directory as a new immutable version.
    ///
    /// All files below the directory are uploaded while preserving their
    /// relative paths. The server stores them only if the example request
    /// renders. For a template with the type `invoice`, its data must also be a
    /// valid invoice.
    #[command(after_help = "\
Examples:
  document template publish invoice ./documents/invoice
  document template publish invoice ./documents/invoice --server https://documents.example.com
  document template publish invoice ./documents/invoice --data examples/reverse-charge.json
  document template publish invoice ./documents/invoice --brand acme@1
")]
    Publish {
        /// Stable identifier of the template.
        #[arg(value_parser = parse_id)]
        template_id: String,

        /// Root directory of the template bundle.
        directory: PathBuf,

        /// Document server base URL.
        #[arg(long, default_value = "http://localhost:8080")]
        server: String,

        /// Entrypoint relative to the template directory.
        #[arg(long, default_value = "main.typ")]
        entrypoint: PathBuf,

        /// Example render request, relative to the current directory.
        ///
        /// Defaults to `__data/request.json` beside the entrypoint.
        #[arg(long)]
        data: Option<PathBuf>,

        /// Published brand for the validation.
        ///
        /// Replaces a brand named in the example request. It is not stored with
        /// the template.
        #[arg(long, value_name = "ID@VERSION", value_parser = parse_brand)]
        brand: Option<(String, u32)>,
    },

    /// Print the content hash of a local template directory.
    ///
    /// The same address the server derives at publish time, so a bundle can be
    /// compared against a published version without uploading it.
    #[command(after_help = "\
Examples:
  document template hash ./example
  test \"$(document template hash ./example)\" = \"$(curl -s $SERVER/templates/example/1 | jq -r .content_hash)\"
")]
    Hash {
        /// Root directory of the template bundle.
        directory: PathBuf,

        /// Entrypoint relative to the template directory.
        #[arg(long, default_value = "main.typ")]
        entrypoint: PathBuf,
    },

    /// List published templates and their versions.
    #[command(after_help = "\
Examples:
  document template list
  document template list --server https://documents.example.com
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
  document template get example 1
  document template get invoice 3 --server https://documents.example.com
")]
    Get {
        /// Stable identifier of the template.
        #[arg(value_parser = parse_id)]
        template_id: String,

        /// Version to show.
        version: u32,

        /// Document server base URL.
        #[arg(long, default_value = "http://localhost:8080")]
        server: String,
    },

    /// Create a starter template directory.
    ///
    /// Writes a built-in template. Nothing is downloaded -- the templates ship
    /// in the binary. Pass `--compile` to render it straight away.
    #[command(after_help = "\
Examples:
  document template init ./hello
  document template init ./documents/sales/invoice --template invoice --brand ./documents/brand
  document template init ./documents/invoice --template invoice --brand ./documents/brand --compile
")]
    Init {
        /// Directory to write into. An existing `main.typ` is never replaced.
        directory: PathBuf,

        /// Which built-in template to write.
        #[arg(long, value_enum, default_value_t = Starter::Minimal)]
        template: Starter,

        /// Render the template once after writing it.
        #[arg(long)]
        compile: bool,

        /// Brand directory the template reads. It does not have to exist yet.
        ///
        /// Its path relative to the template is written to `template.json`. For
        /// the invoice template, the file also contains `profile` and `type`. The
        /// template has to lie below the directory that contains the brand, at
        /// most 4 levels deep.
        /// Required for the invoice template.
        #[arg(long, value_name = "DIRECTORY")]
        brand: Option<PathBuf>,
    },
}

pub(crate) fn run(command: Command) -> ExitCode {
    match command {
        Command::Check {
            directory,
            entrypoint,
            data,
            brand,
        } => check(&directory, &entrypoint, data.as_deref(), brand.as_deref()),

        Command::Publish {
            template_id,
            directory,
            server,
            entrypoint,
            data,
            brand,
        } => publish(
            &template_id,
            &directory,
            &server,
            &entrypoint,
            data.as_deref(),
            brand,
        ),

        Command::Hash {
            directory,
            entrypoint,
        } => hash(&directory, &entrypoint),

        Command::List { server } => show(&server, "/templates"),

        Command::Get {
            template_id,
            version,
            server,
        } => show(&server, &format!("/templates/{template_id}/{version}")),

        Command::Init {
            directory,
            template,
            compile,
            brand,
        } => init(&directory, template, compile, brand.as_deref()),
    }
}

/// Parses `<id>@<version>`.
fn parse_brand(value: &str) -> Result<(String, u32), String> {
    let (id, version) = value
        .rsplit_once('@')
        .filter(|(id, _)| !id.is_empty())
        .and_then(|(id, version)| Some((id, version.parse().ok()?)))
        .ok_or_else(|| "expected `<id>@<version>`, for example `acme@1`".to_owned())?;

    Ok((parse_id(id)?, version))
}

/// Compiles a bundle against its fixture without touching a server.
///
/// Exit code only: this is a CI gate, and the diagnostics go to stderr where a
/// build log already looks for them.
fn check(
    directory: &Path,
    entrypoint: &Path,
    fixture: Option<&Path>,
    brand: Option<&Path>,
) -> ExitCode {
    // The output names the template and its files without the directories above.
    let name = Path::new(directory.file_name().unwrap_or(".".as_ref()));
    let prefix = format!("`{}", directory.join("").display());
    let fail = |error: String| broken(name, &[error.replace(&prefix, "`")], &[]);

    let Some(entrypoint) = entrypoint.to_str() else {
        return fail("entrypoint is not valid utf-8".to_owned());
    };

    let mut files = match Files::read_template(directory, entrypoint) {
        Ok(files) => files,
        Err(error) => return fail(error.to_string()),
    };

    // Before the brand is added: it is not part of what gets published.
    let files_count = files.content.len();
    let files_hash = files.hash();

    if let Err(error) = files.add_brand(directory, brand) {
        return fail(error.to_string());
    }

    // A template is validated against sample data, so this is required rather
    // than optional: without it, "it compiles" is the only guarantee.
    let path = fixture.map_or_else(
        || directory.join(entrypoint).with_file_name(REQUEST),
        Path::to_path_buf,
    );

    let request: serde_json::Value = match std::fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(error) => return fail(format!("`{}`: {error}", path.display())),
        },
        Err(error) => return fail(format!("`{}`: {error}", path.display())),
    };

    let data = request.get("data").cloned();

    // A fixed timestamp: a template that only renders with a live one is a
    // defect, and this is where it surfaces. Only the page is checked here --
    // publishing also checks what `template.json` asks for, such as the invoice
    // data and its XML.
    let job = Job {
        files,
        data,
        xml: None,
        options: RenderOptions {
            timestamp: Some(0),
            ..RenderOptions::default()
        },
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    // Verdict line, so a human scanning a build log sees the outcome without
    // reading the diagnostics underneath it.
    //
    // Two states, not three: a template either renders or it does not. A
    // warning is worth printing but does not make the template broken, or the
    // gate would start failing on things nobody chose to fix.
    match runtime.block_on(compile(&job, Limits::default())) {
        Ok(document) => {
            for warning in &document.warnings {
                eprintln!("warning: {warning}");
            }

            println!(
                "{}  {} {} ({} files, {} bytes, {} warnings)",
                styles::ok("PASSED"),
                name.display(),
                &files_hash.to_string()[..12],
                files_count,
                document.pdf.len(),
                document.warnings.len(),
            );

            ExitCode::SUCCESS
        }
        Err(CompileError::Template { errors, warnings }) => broken(name, &errors, &warnings),
        Err(error) => fail(error.to_string()),
    }
}

/// Prints the bundle's content address and nothing else.
///
/// Bare stdout on purpose: this is meant to be captured by a shell and compared
/// against what a server reports, so a decorated line would only get in the way.
fn hash(directory: &Path, entrypoint: &Path) -> ExitCode {
    let Some(entrypoint) = entrypoint.to_str() else {
        eprintln!("error: entrypoint is not valid utf-8");
        return ExitCode::FAILURE;
    };

    match Files::read_template(directory, entrypoint) {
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

/// Prints the verdict for a rejected template or brand.
///
/// Same shape however far the run got, so the last line is the answer and a
/// build log can be read without knowing where it stopped.
pub(crate) fn broken(directory: &Path, errors: &[String], warnings: &[String]) -> ExitCode {
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
    for error in errors {
        eprintln!("error: {error}");
    }

    println!(
        "{}  {} ({} errors)",
        styles::failed("FAILED"),
        directory.display(),
        errors.len(),
    );
    ExitCode::FAILURE
}

/// Uploads a bundle. The server renders the example request and assigns the
/// version.
///
/// Nothing is compiled here: the server's validation is the real render, and a
/// rejection there comes back as diagnostics, not as a mystery. Sending first
/// and asking later is the cheaper order for the caller.
fn publish(
    template_id: &str,
    directory: &Path,
    server: &str,
    entrypoint: &Path,
    fixture: Option<&Path>,
    brand: Option<(String, u32)>,
) -> ExitCode {
    let Some(entrypoint) = entrypoint.to_str() else {
        return broken(
            directory,
            &["entrypoint is not valid utf-8".to_owned()],
            &[],
        );
    };

    let files = match Files::read_template(directory, entrypoint) {
        Ok(files) => files,
        Err(error) => return broken(directory, &[error.to_string()], &[]),
    };

    let path = fixture.map_or_else(
        || directory.join(entrypoint).with_file_name(REQUEST),
        Path::to_path_buf,
    );
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return broken(directory, &[format!("{}: {error}", path.display())], &[]);
        }
    };

    let mut request: serde_json::Map<String, serde_json::Value> =
        match serde_json::from_slice(&bytes) {
            Ok(request) => request,
            Err(error) => {
                return broken(directory, &[format!("{}: {error}", path.display())], &[]);
            }
        };

    // Without a brand to add, the bytes are sent as they are, so the server
    // sees exactly what is on disk.
    let fixture = match brand {
        Some((id, version)) => {
            request.insert(
                "brand".to_owned(),
                serde_json::json!({ "id": id, "version": version }),
            );
            serde_json::Value::Object(request).to_string().into_bytes()
        }
        None => bytes,
    };

    let form = reqwest::blocking::multipart::Form::new()
        .text("entrypoint", files.entrypoint.clone())
        .part(
            "fixture",
            reqwest::blocking::multipart::Part::bytes(fixture).file_name(REQUEST),
        );

    upload("templates", template_id, directory, server, form, files)
}

/// Adds checked files to `form`, sends it to `/{collection}/{id}`, and prints
/// the version.
///
/// The server checks the files again and assigns the version. A rejection there
/// comes back as diagnostics, not as a mystery.
pub(crate) fn upload(
    collection: &str,
    id: &str,
    directory: &Path,
    server: &str,
    mut form: reqwest::blocking::multipart::Form,
    files: Files,
) -> ExitCode {
    for (path, bytes) in files.content {
        form = form.part(
            "file",
            reqwest::blocking::multipart::Part::bytes(bytes).file_name(path),
        );
    }

    let url = format!("{}/{collection}/{id}", server.trim_end_matches('/'));
    let mut request = reqwest::blocking::Client::new().post(&url).multipart(form);

    // Same variable the server reads, so a configured shell needs no flag.
    if let Ok(token) = std::env::var("DOCUMENT_TOKEN")
        && !token.is_empty()
    {
        request = request.bearer_auth(token);
    }

    let response = match request.send() {
        Ok(response) => response,
        Err(error) => return broken(directory, &[format!("{url}: {error}")], &[]),
    };

    let status = response.status();
    let body = response.text().unwrap_or_default();

    if !status.is_success() {
        let errors = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|value| {
                value
                    .get("errors")?
                    .as_array()?
                    .iter()
                    .map(|entry| entry.as_str().map(ToOwned::to_owned))
                    .collect::<Option<Vec<_>>>()
            })
            .unwrap_or_else(|| vec![format!("server answered {status}")]);

        return broken(directory, &errors, &[]);
    }

    // The response is small and known: pull the two fields worth showing and
    // drop the rest. Printing the raw body would make the caller read JSON to
    // learn a version number.
    let published: PublishedVersion = match serde_json::from_str(&body) {
        Ok(published) => published,
        Err(error) => return broken(directory, &[format!("{url}: {error}")], &[]),
    };

    println!(
        "{}  {id} v{} ({})",
        styles::ok("PUBLISHED"),
        published.version,
        &published.content_hash[..12],
    );

    ExitCode::SUCCESS
}

/// Prints what the server answers as indented JSON.
///
/// The server's shape is the shape: reformatting it here would mean keeping a
/// second view of a schema that still moves, and it would break `| jq`.
pub(crate) fn show(server: &str, path: &str) -> ExitCode {
    let body = fetch(server, path).and_then(|body| {
        serde_json::from_str::<serde_json::Value>(&body).map_err(|error| error.to_string())
    });

    match body {
        Ok(value) => {
            println!("{value:#}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Shared GET: base URL, bearer token, and turning a bad status into a message.
fn fetch(server: &str, path: &str) -> Result<String, String> {
    let url = format!("{}{path}", server.trim_end_matches('/'));
    let mut request = reqwest::blocking::Client::new().get(&url);

    if let Ok(token) = std::env::var("DOCUMENT_TOKEN")
        && !token.is_empty()
    {
        request = request.bearer_auth(token);
    }

    let response = request.send().map_err(|error| format!("{url}: {error}"))?;
    let status = response.status();
    let body = response.text().unwrap_or_default();

    if status.is_success() {
        Ok(body)
    } else {
        Err(format!("server answered {status}: {body}"))
    }
}

/// The built-in templates, compiled into the binary.
///
/// `minimal` is two files: where data comes from, and what it looks like.
/// `invoice` is the one that matters -- it is what produces a valid Factur-X
/// document, and a reader should not need the repository to get at it.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Starter {
    Minimal,
    Invoice,
}

pub(crate) type StarterFile = (&'static str, &'static [u8]);

/// Bundles one built-in template. Paths are relative to the template directory.
/// `minimal` has no `template.json`, because `init` generates it for a brand.
///
/// The literal `__data/request.json` duplicates [`REQUEST`] because `concat!`
/// only takes literals. The test below pins them together.
macro_rules! starter {
    ($name:literal, $($file:literal),+ $(,)?) => {
        &[$((
            $file,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/assets/templates/", $name, "/", $file
            )) as &'static [u8],
        )),+]
    };
}

const MINIMAL: &[StarterFile] = starter!("minimal", "__data/request.json", "main.typ");

const INVOICE: &[StarterFile] = starter!(
    "invoice",
    "__data/request.json",
    "de.json",
    "en.json",
    "format.typ",
    "layout.typ",
    "main.typ",
    "template.json",
);

impl Starter {
    fn files(self) -> &'static [StarterFile] {
        match self {
            Self::Minimal => MINIMAL,
            Self::Invoice => INVOICE,
        }
    }
}

/// Writes built-in files and lists them.
pub(crate) fn write_files(directory: &Path, files: &[(&str, impl AsRef<[u8]>)]) -> ExitCode {
    // One call, not a check followed by a create: the gap between the two is a
    // race, and this reports the same cases the check would have.
    if let Err(error) = std::fs::create_dir_all(directory) {
        eprintln!("error: {}: {error}", directory.display());
        return ExitCode::FAILURE;
    }

    for (name, content) in files {
        let path = directory.join(name);

        if let Some(parent) = path.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            eprintln!("error: {}: {error}", parent.display());
            return ExitCode::FAILURE;
        }

        if let Err(error) = std::fs::write(&path, content) {
            eprintln!("error: {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    }

    println!("{}  {}", styles::ok("CREATED"), directory.display());
    for (name, _) in files {
        println!("         {}/{name}", directory.display());
    }

    ExitCode::SUCCESS
}

fn init(directory: &Path, template: Starter, compile: bool, brand: Option<&Path>) -> ExitCode {
    if matches!(template, Starter::Invoice) && brand.is_none() {
        eprintln!(
            "error: the invoice template needs a brand: add `--brand <directory>`, \
             for example `--brand ./documents/brand`"
        );
        return ExitCode::FAILURE;
    }

    // Refuses to clobber an existing template, not to use an existing
    // directory: `init .` in a prepared project directory is the common case,
    // and overwriting someone's `main.typ` is the thing that actually hurts.
    if directory.join("main.typ").exists() {
        eprintln!("error: {} already holds a template", directory.display());
        return ExitCode::FAILURE;
    }

    let mut files: Vec<(&str, Vec<u8>)> = template
        .files()
        .iter()
        .map(|(name, content)| (*name, content.to_vec()))
        .collect();

    if let Some(brand) = brand {
        let path = match brand_from(directory, brand) {
            Ok(path) => path,
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::FAILURE;
            }
        };

        // JSON and Typst escape a quote and a backslash in the same way.
        let path = serde_json::Value::from(path).to_string();
        // Without the closing quote, because the sources name files in the brand.
        let start = &path[..path.len() - 1];

        for (_, content) in &mut files {
            *content = String::from_utf8_lossy(content)
                .replace("\"../../brand", start)
                .into_bytes();
        }

        if matches!(template, Starter::Minimal) {
            files.push((
                TEMPLATE,
                format!("{{\n  \"brand\": {path}\n}}\n").into_bytes(),
            ));
        }
    }

    if write_files(directory, &files) != ExitCode::SUCCESS {
        return ExitCode::FAILURE;
    }

    // The directory name doubles as the name of the rendered file: `init
    // ./invoice` should not leave a `hello.pdf` behind. It is also the template
    // ID in the hint below, if it is a valid one.
    let name = directory
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("template");

    let main = directory.join("main.typ");

    if compile {
        println!();

        let output = directory.join(format!("{name}.pdf"));

        if crate::cli::compile::run(main.clone(), Some(output), None) != ExitCode::SUCCESS {
            return ExitCode::FAILURE;
        }
    }

    println!("\nnext:");

    if let Some(brand) = brand
        && !brand.exists()
    {
        println!("  document brand init {}", brand.display());
    }

    println!("  document template check {}", directory.display());
    println!("  document compile {}", main.display());

    let template_id = parse_id(name).unwrap_or_else(|_| "template".to_owned());
    let publish = format!(
        "document template publish {template_id} {}",
        directory.display()
    );

    if let Some(brand) = brand {
        println!("  document brand publish acme {}", brand.display());
        println!("  {publish} --brand acme@1");
    } else {
        println!("  {publish}");
    }

    ExitCode::SUCCESS
}
