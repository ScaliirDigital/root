//! Document rendering and how it is executed.
//!
//! Everything Typst-specific lives inside this module and nowhere else. That is
//! deliberate: the Typst library API is pre-1.0 and breaks between minor
//! versions, so an upgrade should be a local change here, not a refactor across
//! the service.
//!
//! The module is split by what runs where:
//!   - [`files`]    what the compiler may see: an immutable, content-addressed
//!     set of virtual files
//!   - [`brand`]    the identity and the logo, checked on their own or added to
//!     those files
//!   - [`engine`]   turning those files plus data into a PDF
//!   - [`protocol`] the wire format between server and worker
//!   - [`process`]  the server and child side: worker pool plus one engine per worker
//!   - [`invoice`]  the canonical invoice and the Factur-X XML generated from it
//!   - [`profile`]  which Factur-X profile a document claims to be
//!   - [`zugferd`]  the XMP metadata Typst cannot write, added afterwards
//!
//! Callers use the functions and types exported from this module. The modules
//! underneath are implementation details: HTTP, CLI and storage code should not
//! assemble rendering jobs or document pipelines themselves.

use serde::Deserialize;

mod brand;
mod engine;
mod files;
mod invoice;
mod process;
mod profile;
mod protocol;
mod zugferd;

pub use brand::{IDENTITY, LOGO};
pub use engine::{CompileError, Document, Engine, Pdf, RENDERER, RenderOptions};
pub use files::{Files, MAX_FILE_BYTES, MAX_FILES, REQUEST};
pub use invoice::{Identity, Invoice, factur_x};
pub use process::{Limits, compile, initialize, run_worker, shutdown, start};
pub use profile::Profile;
pub use protocol::Job;

/// What kind of document the caller wants produced.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentKind {
    Invoice,
}

/// Document semantics that affect validation and the generated PDF.
#[derive(Deserialize)]
pub struct DocumentSpec {
    #[serde(rename = "type")]
    pub kind: DocumentKind,
    pub profile: Profile,
}

/// Input for rendering a template, published or about to be.
///
/// `files` already contains the brand, if one was selected.
pub struct RenderRequest {
    pub files: Files,
    pub data: serde_json::Value,
    pub archival: bool,
    pub document: Option<DocumentSpec>,
}

/// A finished document plus the persistence guarantee it requires.
pub struct RenderedDocument {
    pub pdf: Vec<u8>,
    pub archival: bool,
    pub warnings: Vec<String>,
}

/// Failures from the core document pipeline, independent of any transport.
#[derive(Debug)]
pub enum Error {
    InvalidFiles(String),
    TemplateFailed {
        errors: Vec<String>,
        warnings: Vec<String>,
    },
    InvalidData(Vec<String>),
    Internal(String),
}

/// Preview path. No storage, no version and no reproducibility guarantee.
pub async fn render_adhoc(
    files: Files,
    data: serde_json::Value,
    limits: Limits,
) -> Result<Vec<u8>, Error> {
    files
        .validate()
        .map_err(|error| Error::InvalidFiles(error.to_string()))?;

    let job = Job {
        files,
        data: Some(data),
        xml: None,
        // Live timestamp is fine here: nothing is being archived.
        options: RenderOptions {
            timestamp: None,
            standard: Pdf::Plain,
        },
    };

    produce(&job, limits).await.map(|document| document.pdf)
}

/// Renders data against a template and returns the finished PDF.
///
/// Publishing runs the same function as its test and drops the PDF.
///
/// Document-specific work belongs here: schema validation, Factur-X generation,
/// PDF/A selection and `ZUGFeRD` metadata are one pipeline and are deliberately
/// hidden from the HTTP layer.
pub async fn render(request: RenderRequest, limits: Limits) -> Result<RenderedDocument, Error> {
    // Structure first: no compiler needed, so it is the cheapest gate.
    request
        .files
        .validate()
        .map_err(|error| Error::InvalidFiles(error.to_string()))?;

    let document = request.document;

    // An invoice is not just a rendered template: the data has to hold up as an
    // invoice before anything is produced from it, and the XML is generated
    // from the same data and identity the page is drawn from, so the two cannot
    // disagree.
    let xml = match document.as_ref() {
        None => None,
        Some(spec) => {
            let DocumentKind::Invoice = spec.kind;

            let path = format!("brand/{IDENTITY}");

            let identity: Identity = match request.files.content.get(&path) {
                Some(bytes) => serde_json::from_slice(bytes).map_err(|error| {
                    // A published brand was checked, so this is the template's
                    // own file: not something the caller can do anything about.
                    Error::Internal(format!("`{path}` in the template: {error}"))
                })?,
                None => {
                    return Err(Error::InvalidData(vec![format!(
                        "an invoice needs an identity: select a brand, or publish the template with its own `{path}`"
                    )]));
                }
            };

            let invoice: Invoice = serde_json::from_value(request.data.clone())
                .map_err(|error| Error::InvalidData(vec![error.to_string()]))?;

            invoice
                .validate(&identity, spec.profile)
                .map_err(|error| Error::InvalidData(error.problems))?;

            Some(factur_x::generate(&identity, &invoice, spec.profile))
        }
    };

    // An invoice is always archival: a hybrid invoice has to be PDF/A-3 to
    // carry its attachment, and a document that has to hold up later cannot be
    // stamped with the current time.
    let archival = request.archival || document.is_some();

    let options = if archival {
        RenderOptions {
            timestamp: Some(0),
            standard: Pdf::A3b,
        }
    } else {
        RenderOptions {
            timestamp: None,
            standard: Pdf::Plain,
        }
    };

    let job = Job {
        files: request.files,
        data: Some(request.data),
        xml,
        options,
    };

    let Document { pdf, warnings } = produce(&job, limits).await?;

    // Keep metadata finalization as its own boundary. Besides being the natural
    // separation between renderer output and post-processing, it lets core unit
    // tests exercise metadata failures without going through HTTP.
    finalize_pdf(pdf, document.as_ref()).map(|pdf| RenderedDocument {
        pdf,
        archival,
        warnings,
    })
}

/// Runs a job through the sandbox and normalizes engine failures for callers of
/// the core facade.
async fn produce(job: &Job, limits: Limits) -> Result<Document, Error> {
    compile(job, limits).await.map_err(|error| match error {
        CompileError::Template { errors, warnings } => Error::TemplateFailed { errors, warnings },
        error => Error::Internal(error.to_string()),
    })
}

/// Applies document-specific post-processing to an already rendered PDF.
fn finalize_pdf(pdf: Vec<u8>, document: Option<&DocumentSpec>) -> Result<Vec<u8>, Error> {
    match document {
        Some(spec) => zugferd::add_metadata(&pdf, &zugferd::Zugferd::new(spec.profile))
            .map_err(|error| Error::Internal(error.to_string())),
        None => Ok(pdf),
    }
}

#[cfg(test)]
mod tests;
