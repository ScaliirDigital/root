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
//!   - [`template`] the settings in `template.json`: the brand, the languages and
//!     the kind of document
//!   - [`brand`]    the identity and the logo, shared by several templates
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

mod brand;
mod engine;
mod files;
mod invoice;
mod process;
mod profile;
mod protocol;
mod template;
mod zugferd;

pub use brand::{IDENTITY, LOGO, brand_from};
pub use engine::{CompileError, Document, Engine, Pdf, RENDERER, RenderOptions};
pub use files::{Data, Files, MAX_FILE_BYTES, MAX_FILES, is_template_file, parse_data};
pub use invoice::{Identity, Invoice, factur_x};
pub use process::{Limits, initialize, run_worker, shutdown, start};
pub use profile::Profile;
pub use template::{Settings, TEMPLATE};

use process::{compile, compile_each};
use protocol::Job;

/// Input for rendering a template, published or about to be.
pub struct RenderRequest {
    /// Already validated.
    pub files: Files,
    /// The settings of `files`.
    pub settings: Settings,
    /// The selected brand. Ignored if the template does not name one.
    pub brand: Option<Files>,
    /// One of the languages in `settings`, or `None` if they state none.
    /// [`render_each`] and [`validate`] ignore it.
    pub lang: Option<String>,
    pub data: Data,
    pub archival: bool,
    /// Unix timestamp of a document that is not archival. `None` means now.
    pub timestamp: Option<i64>,
}

/// A finished document plus the persistence guarantee it requires.
pub struct RenderedDocument {
    pub pdf: Vec<u8>,
    pub archival: bool,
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

impl Error {
    /// The errors and the warnings to show to the author of a template.
    pub fn into_messages(self) -> (Vec<String>, Vec<String>) {
        match self {
            Self::TemplateFailed { errors, warnings } => (errors, warnings),
            Self::InvalidData(problems) => (problems, Vec::new()),
            Self::InvalidFiles(message) | Self::Internal(message) => (vec![message], Vec::new()),
        }
    }
}

impl From<CompileError> for Error {
    fn from(error: CompileError) -> Self {
        match error {
            CompileError::Template { errors, warnings } => {
                Self::TemplateFailed { errors, warnings }
            }
            error => Self::Internal(error.to_string()),
        }
    }
}

/// Preview path. No storage, no version and no reproducibility guarantee.
pub async fn render_adhoc(files: Files, data: Data, limits: Limits) -> Result<Vec<u8>, Error> {
    let names_brand = files
        .validate()
        .and_then(|()| files.names_brand())
        .map_err(|error| Error::InvalidFiles(error.to_string()))?;

    let job = Job {
        files,
        data,
        xml: None,
        names_brand,
        // Live timestamp is fine here: nothing is being archived.
        options: RenderOptions {
            timestamp: None,
            standard: Pdf::Plain,
            lang: None,
        },
    };

    Ok(compile(&job, limits).await?.pdf)
}

/// Renders data against a template in the language of the request, and returns
/// the finished PDF.
pub async fn render(request: RenderRequest, limits: Limits) -> Result<RenderedDocument, Error> {
    let profile = request.settings.profile;
    let job = prepare(request)?;
    let document = compile(&job, limits).await?;

    finalize_pdf(document.pdf, profile).map(|pdf| RenderedDocument {
        pdf,
        archival: job.options.standard == Pdf::A3b,
    })
}

/// Renders data against a template in each of `languages`, and returns the
/// finished documents in this order.
///
/// Everything except the language is the same as in [`render`].
pub async fn render_each(
    request: RenderRequest,
    languages: Vec<Option<String>>,
    limits: Limits,
) -> Result<Vec<Document>, Error> {
    let profile = request.settings.profile;
    let job = prepare(request)?;

    compile_each(job, languages, limits)
        .await?
        .into_iter()
        .map(|Document { pdf, warnings }| {
            finalize_pdf(pdf, profile).map(|pdf| Document { pdf, warnings })
        })
        .collect()
}

/// Renders data against a template in every language it states, and returns the
/// warnings.
///
/// Publishing runs this as its validation. It cannot accept what a real render
/// refuses, because both take the same steps.
pub async fn validate(request: RenderRequest, limits: Limits) -> Result<Vec<String>, Error> {
    let languages = request.settings.every_language();
    let documents = render_each(request, languages, limits).await?;

    Ok(documents
        .into_iter()
        .flat_map(|document| document.warnings)
        .collect())
}

/// Turns a request into the job that renders it.
///
/// Document-specific work belongs here and in [`finalize_pdf`]: schema
/// validation, Factur-X generation, PDF/A selection and `ZUGFeRD` metadata are
/// one pipeline and are deliberately hidden from the HTTP layer.
fn prepare(request: RenderRequest) -> Result<Job, Error> {
    let mut files = request.files;
    let Settings { brand, profile, .. } = request.settings;

    if let Some(path) = &brand {
        let Some(brand) = &request.brand else {
            return Err(Error::InvalidData(vec![
                "the template needs a brand: select one with `brand` in the request".to_owned(),
            ]));
        };

        files.insert_brand(path, brand);
    }

    // An invoice is not just a rendered template: the data has to hold up as an
    // invoice before anything is produced from it, and the XML is generated
    // from the same data and identity the page is drawn from, so the two cannot
    // disagree. A template with a profile always names a brand.
    let xml = match (&brand, profile) {
        (Some(path), Some(profile)) => {
            let path = format!("{path}/{IDENTITY}");

            // A published brand was checked, so a broken one is not something
            // the caller can do anything about.
            let identity = files
                .content
                .get(&path)
                .ok_or_else(|| Error::Internal(format!("`{path}`: file is missing")))?;
            let identity: Identity = serde_json::from_slice(identity)
                .map_err(|error| Error::Internal(format!("`{path}`: {error}")))?;

            let invoice: Invoice = serde_json::from_value(request.data.clone().into())
                .map_err(|error| Error::InvalidData(vec![error.to_string()]))?;

            invoice
                .validate(&identity, profile)
                .map_err(|error| Error::InvalidData(error.problems))?;

            Some(factur_x::generate(&identity, &invoice, profile))
        }
        _ => None,
    };

    // An invoice is always archival: a hybrid invoice has to be PDF/A-3 to
    // carry its attachment, and a document that has to hold up later cannot be
    // stamped with the current time.
    let archival = request.archival || profile.is_some();

    let options = if archival {
        RenderOptions {
            timestamp: Some(0),
            standard: Pdf::A3b,
            lang: request.lang,
        }
    } else {
        RenderOptions {
            timestamp: request.timestamp,
            standard: Pdf::Plain,
            lang: request.lang,
        }
    };

    Ok(Job {
        files,
        data: request.data,
        xml,
        names_brand: brand.is_some(),
        options,
    })
}

/// Applies document-specific post-processing to an already rendered PDF.
///
/// Its own boundary, so that unit tests can exercise metadata failures without
/// going through HTTP.
fn finalize_pdf(pdf: Vec<u8>, profile: Option<Profile>) -> Result<Vec<u8>, Error> {
    match profile {
        Some(profile) => zugferd::add_metadata(&pdf, &zugferd::Zugferd::new(profile))
            .map_err(|error| Error::Internal(error.to_string())),
        None => Ok(pdf),
    }
}

#[cfg(test)]
mod tests;
