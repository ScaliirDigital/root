//! HTTP intake and responses for the document service.
//!
//! Two render paths are exposed, and the difference between them is the single
//! question "does this have to be reproducible in ten years?"
//!
//!   POST /render                            ad hoc: source AND data in the
//!                                           request, nothing stored. Previews,
//!                                           live reload in an editor, trying
//!                                           things out. Arbitrarily dynamic.
//!
//!   POST /templates/{id}                    publish, gated by a validation
//!   POST /templates/{id}/{version}/render   data only, against a published
//!                                           template and, if one is selected,
//!                                           a published brand. Everything
//!                                           archived goes here.
//!
//!   GET  /templates                         what is published
//!   GET  /templates/{id}/{version}          the manifest of one version
//!
//!   POST /brands/{id}                       publish an identity and a logo
//!   GET  /brands                            what is published
//!   GET  /brands/{id}/{version}             the manifest of one version
//!
//! Transport stays here. Rendering, validation and document-specific work live
//! behind the core facade.

use std::collections::BTreeMap;

use axum::{
    Json,
    body::Bytes,
    extract::{FromRequest, Multipart, Path, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    core::{self, Data, Files, MAX_FILE_BYTES, MAX_FILES},
    server::runtime::ServerState,
    storage::{Id, Manifest, StorageError, Version, VersionSummary, parse_id},
};

// ---------------------------------------------------------------------------
// Multipart intake
//
//   curl -X POST localhost:8080/templates/example \
//     -F 'data=<assets/templates/minimal/example/data.json' \
//     -F 'file=@assets/templates/minimal/main.typ'
//
// Fixed names carry the metadata, `file` repeats for content. The virtual path
// comes from each part's filename, so `#import "layout.typ"` still resolves and
// subdirectories survive. `entrypoint` may be given as a field; it defaults to
// `main.typ`.
// ---------------------------------------------------------------------------

/// Part name that carries file content. Everything else is metadata.
const FILE_FIELD: &str = "file";

/// A parsed multipart body, split into metadata and file content.
struct Form {
    fields: BTreeMap<String, Vec<u8>>,
    files: BTreeMap<String, Vec<u8>>,
}

impl Form {
    /// Reads a multipart body into fields and files.
    ///
    /// The body limit layer caps the request as a whole, but parts arrive as a
    /// stream: one request could still carry ten thousand tiny files. The count
    /// and per-file ceilings from [`Files`] apply here, so an upload and a
    /// directory read accept the same thing.
    async fn read(request: Request) -> Result<Self, ErrorResponse> {
        let mut multipart = Multipart::from_request(request, &())
            .await
            .map_err(|rejection| ErrorResponse::BadRequest(rejection.to_string()))?;

        let mut fields = BTreeMap::new();
        let mut files = BTreeMap::new();

        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|error| ErrorResponse::BadRequest(error.to_string()))?
        {
            // Both borrow from `field`, which `bytes()` consumes.
            let name = field.name().unwrap_or_default().to_owned();
            let filename = field.file_name().map(ToOwned::to_owned);

            let bytes = field
                .bytes()
                .await
                .map_err(|error| ErrorResponse::BadRequest(error.to_string()))?;

            if name != FILE_FIELD {
                fields.insert(name, bytes.to_vec());
                continue;
            }

            // Client-controlled path. `Files::validate()` rejects absolute
            // paths and `..` in core -- that check is not optional.
            let path = filename.ok_or_else(|| {
                ErrorResponse::BadRequest("file part without a filename".to_owned())
            })?;

            if files.len() >= MAX_FILES {
                return Err(ErrorResponse::BadRequest(format!(
                    "too many files, limit is {MAX_FILES}"
                )));
            }

            if bytes.len() as u64 > MAX_FILE_BYTES {
                return Err(ErrorResponse::BadRequest(format!(
                    "`{path}` exceeds the per-file limit of {MAX_FILE_BYTES} bytes"
                )));
            }

            files.insert(path, bytes.to_vec());
        }

        Ok(Self { fields, files })
    }

    /// The parsed field `name`, or `None` if the form does not have it.
    fn json<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, ErrorResponse> {
        self.fields
            .get(name)
            .map(|bytes| serde_json::from_slice(bytes))
            .transpose()
            .map_err(|error| ErrorResponse::BadRequest(format!("field `{name}`: {error}")))
    }

    /// The parsed field `data`, or `None` if the form does not have it.
    fn data(&self) -> Result<Option<Data>, ErrorResponse> {
        self.fields
            .get("data")
            .map(|bytes| core::parse_data(bytes))
            .transpose()
            .map_err(|problem| ErrorResponse::BadRequest(format!("field `data`: {problem}")))
    }

    /// Consumes the form into the files of a template.
    ///
    /// A file that cannot be part of a template is refused. So is example data,
    /// because it would have no effect: the data of a render takes its place.
    fn into_template(self) -> Result<Files, ErrorResponse> {
        let entrypoint = form_entrypoint(&self)?;
        let files = self.into_files(entrypoint);

        if let Some(path) = files
            .content
            .keys()
            .find(|path| !core::is_template_file(path.as_ref()))
        {
            return Err(ErrorResponse::BadRequest(format!(
                "`{path}` is not part of a template: \
                 a file name must end in `.gif`, `.jpeg`, `.jpg`, `.json`, \
                 `.png`, `.svg`, `.typ` or `.webp`"
            )));
        }

        let path = files.example_path();

        if files.content.contains_key(&path) {
            return Err(ErrorResponse::BadRequest(format!(
                "`{path}` is not part of a template: send the data in the field `data`"
            )));
        }

        Ok(files)
    }

    /// Consumes the form into the file set the core renders from.
    fn into_files(self, entrypoint: String) -> Files {
        Files {
            entrypoint,
            content: self.files,
        }
    }
}

// ---------------------------------------------------------------------------
// Ad hoc render
// ---------------------------------------------------------------------------

/// A template and the data of one document. Both are required.
pub struct AdhocRequest {
    pub files: Files,
    pub data: Data,
}

impl<S: Send + Sync> FromRequest<S> for AdhocRequest {
    type Rejection = ErrorResponse;

    async fn from_request(request: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let form = Form::read(request).await?;
        let data = form
            .data()?
            .ok_or_else(|| ErrorResponse::BadRequest("missing field `data`".to_owned()))?;

        Ok(Self {
            data,
            files: form.into_template()?,
        })
    }
}

/// Preview path. No storage, no version, no guarantees beyond "here is a PDF".
pub async fn render_adhoc(
    State(state): State<ServerState>,
    request: AdhocRequest,
) -> Result<Response, ErrorResponse> {
    let pdf = core::render_adhoc(request.files, request.data, state.limits).await?;
    Ok(pdf_response(Bytes::from(pdf)))
}

// ---------------------------------------------------------------------------
// Publish
// ---------------------------------------------------------------------------

/// A template is uploaded together with what its validation renders.
///
/// The optional fields `data`, `brand` and `archival` serve only the validation:
/// the published version retains none of them. Missing data means an empty
/// object, for a template that reads none.
pub struct PublishRequest {
    pub files: Files,
    /// The same request a real render takes. Its data should exercise the awkward
    /// cases: long names, many line items, zero-rated items, reverse charge.
    pub validation: PublishedRenderRequest,
}

impl<S: Send + Sync> FromRequest<S> for PublishRequest {
    type Rejection = ErrorResponse;

    async fn from_request(request: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let form = Form::read(request).await?;

        let validation = PublishedRenderRequest {
            archival: form.json("archival")?.unwrap_or_default(),
            brand: form.json("brand")?,
            lang: None,
            data: form.data()?.unwrap_or_default(),
        };

        Ok(Self {
            validation,
            files: form.into_template()?,
        })
    }
}

#[derive(Serialize)]
pub struct PublishResponse {
    #[serde(flatten)]
    pub id: Id,
    pub content_hash: String,
    pub accepted: bool,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<Version>,

    /// Omitted when empty: a successful publish should not carry two empty
    /// arrays that a reader has to check before ignoring them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Render first, store only on success. Diagnostics come back either way, so
/// the caller can fix the template without guessing.
///
/// The validation is the render a caller would get, once in every language the
/// template states, but its PDFs are dropped. The brand goes into a copy of the
/// files, so it is neither hashed nor stored.
///
/// The ID is checked first: nothing is rendered that could not be stored.
pub async fn publish_template(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    request: PublishRequest,
) -> Result<(StatusCode, Json<PublishResponse>), ErrorResponse> {
    let id = parse_id(&id).map_err(ErrorResponse::BadRequest)?;

    let validated = match load(&state, request.files.clone(), request.validation).await {
        Ok(request) => core::validate(request, state.limits).await,
        Err(error) => Err(error),
    };
    let accepted = validated.is_ok();

    let (errors, warnings) = match validated {
        Ok(warnings) => (Vec::new(), warnings),
        Err(error) => error.into_messages(),
    };

    let response = PublishResponse {
        id: Id::Template(id),
        content_hash: request.files.hash().to_string(),
        accepted,
        version: None,
        errors,
        warnings,
    };

    Ok(publish(&state, &request.files, response).await)
}

/// Checked, but not compiled: a brand renders only as part of a template.
pub async fn publish_brand(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<(StatusCode, Json<PublishResponse>), ErrorResponse> {
    let files = Form::read(request).await?.into_files(String::new());
    let id = parse_id(&id).map_err(ErrorResponse::BadRequest)?;
    let checked = files.check_brand(std::path::Path::new(""));

    let response = PublishResponse {
        id: Id::Brand(id),
        content_hash: files.hash().to_string(),
        accepted: checked.is_ok(),
        version: None,
        errors: checked.err().iter().map(ToString::to_string).collect(),
        warnings: Vec::new(),
    };

    Ok(publish(&state, &files, response).await)
}

/// Stores the files if their check accepted them, and completes the response.
///
/// Rejected files are the caller's input, not a server fault, so they answer
/// 422 -- the status alone is enough to branch on, without parsing the body.
async fn publish(
    state: &ServerState,
    files: &Files,
    mut response: PublishResponse,
) -> (StatusCode, Json<PublishResponse>) {
    if !response.accepted {
        return (StatusCode::UNPROCESSABLE_ENTITY, Json(response));
    }

    match state.storage.publish(&response.id, files).await {
        Ok(version) => {
            response.version = Some(version);
            (StatusCode::CREATED, Json(response))
        }
        // A server fault, so it must not answer 422: that would tell the caller
        // to go fix their files.
        Err(error) => {
            tracing::error!(%error, id = %response.id, "publish failed after validation");
            response.accepted = false;
            response.errors = vec![error.to_string()];
            (StatusCode::INTERNAL_SERVER_ERROR, Json(response))
        }
    }
}

// ---------------------------------------------------------------------------
// Published render
//
// JSON, because nothing here is a file: the template and the brand are already
// stored, only the data of this one document comes in.
// ---------------------------------------------------------------------------

/// The data of one document, and the reserved names that control its render.
///
/// `template.json` decides what kind of document the template produces, not the
/// request.
#[derive(Deserialize)]
pub struct PublishedRenderRequest {
    /// Set for anything that will be archived. Fixed timestamp + PDF/A-3.
    #[serde(default)]
    pub archival: bool,
    /// The published brand, placed where `template.json` names it.
    ///
    /// Required for a template that names a brand, and ignored for any other.
    #[serde(default)]
    pub brand: Option<BrandVersion>,
    /// One of the languages in `template.json`, whose first one is the default.
    ///
    /// Publishing ignores it, because the validation covers every language.
    #[serde(default)]
    pub lang: Option<String>,
    /// Every other field.
    #[serde(flatten)]
    pub data: Data,
}

/// The version is required: a render must not change when a brand does.
#[derive(Deserialize)]
pub struct BrandVersion {
    pub id: String,
    pub version: Version,
}

pub async fn render(
    State(state): State<ServerState>,
    Path((template_id, version)): Path<(String, Version)>,
    Json(request): Json<PublishedRenderRequest>,
) -> Result<Response, ErrorResponse> {
    let (_manifest, files) = state
        .storage
        .get(&Id::Template(template_id.clone()), version)
        .await
        .map_err(|error| ErrorResponse::NotFound(error.to_string()))?;

    let request = load(&state, (*files).clone(), request).await?;
    let document = core::render(request, state.limits).await?;

    if document.archival {
        state
            .storage
            .put_artifact(&template_id, version, &document.pdf)
            .await
            .map_err(|error| ErrorResponse::Internal(error.to_string()))?;
    }

    Ok(pdf_response(Bytes::from(document.pdf)))

    // What the archival path still owes you, and what a renderer alone will
    // never give you:
    //   - the invoice number, drawn from a gapless sequence
    //   - idempotency, so a retry does not mint a second document
    //   - a receipt stored next to the PDF: data + template version + renderer
    //     build, so the document can be reproduced and defended later
    //   - for ZUGFeRD: the CII XML embedded as an attachment
}

/// Checks the files and the language, and loads the selected brand for a
/// template that names one.
///
/// Publishing and rendering share this path, so the validation at publish
/// cannot accept what a real render refuses.
async fn load(
    state: &ServerState,
    files: Files,
    request: PublishedRenderRequest,
) -> Result<core::RenderRequest, core::Error> {
    let settings = files
        .validate()
        .and_then(|()| files.settings())
        .map_err(|error| core::Error::InvalidFiles(error.to_string()))?;

    let lang = settings
        .language(request.lang)
        .map_err(|problem| core::Error::InvalidData(vec![problem]))?;

    let brand =
        match request.brand {
            Some(BrandVersion { id, version }) if settings.brand.is_some() => {
                let (_manifest, brand) = state.storage.get(&Id::Brand(id), version).await.map_err(
                    |error| match error {
                        StorageError::NotFound(..) => {
                            core::Error::InvalidData(vec![error.to_string()])
                        }
                        _ => core::Error::Internal(error.to_string()),
                    },
                )?;

                Some((*brand).clone())
            }
            _ => None,
        };

    Ok(core::RenderRequest {
        files,
        settings,
        brand,
        lang,
        data: request.data,
        archival: request.archival,
        timestamp: None,
    })
}

// ---------------------------------------------------------------------------
// Browsing
//
// All answer from the index, so none costs an object access. Enough to see
// what is published and to compare a version against a local bundle; the file
// contents themselves are only reachable by rendering.
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct Published {
    #[serde(flatten)]
    pub id: Id,
    pub versions: Vec<VersionSummary>,
}

pub async fn list_templates(State(state): State<ServerState>) -> Json<Vec<Published>> {
    list(&state, |id| matches!(id, Id::Template(_)))
}

pub async fn list_brands(State(state): State<ServerState>) -> Json<Vec<Published>> {
    list(&state, |id| matches!(id, Id::Brand(_)))
}

fn list(state: &ServerState, wanted: fn(&Id) -> bool) -> Json<Vec<Published>> {
    Json(
        state
            .storage
            .list()
            .into_iter()
            .filter(|(id, _)| wanted(id))
            .map(|(id, versions)| Published { id, versions })
            .collect(),
    )
}

pub async fn get_template(
    State(state): State<ServerState>,
    Path((id, version)): Path<(String, Version)>,
) -> Result<Json<Manifest>, ErrorResponse> {
    manifest(&state, &Id::Template(id), version)
}

pub async fn get_brand(
    State(state): State<ServerState>,
    Path((id, version)): Path<(String, Version)>,
) -> Result<Json<Manifest>, ErrorResponse> {
    manifest(&state, &Id::Brand(id), version)
}

/// The manifest for one version: what it contains, what produced it, when.
/// File contents are not included -- the manifest carries their hashes.
fn manifest(
    state: &ServerState,
    id: &Id,
    version: Version,
) -> Result<Json<Manifest>, ErrorResponse> {
    state
        .storage
        .manifest(id, version)
        .map(Json)
        .map_err(|error| ErrorResponse::NotFound(error.to_string()))
}

// ---------------------------------------------------------------------------
// Shared
// ---------------------------------------------------------------------------

/// Liveness, readiness and health all answer the same way: the process is up.
/// Nothing behind it can be half-ready, because the port only opens once the
/// engine and the index are known to work.
pub async fn health() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// Default when no entrypoint is named. The overwhelmingly common case, and
/// naming it explicitly stays possible for file sets with several roots.
const DEFAULT_ENTRYPOINT: &str = "main.typ";

/// Resolves the entrypoint and checks it against the uploaded files, so a
/// missing root fails here with a clear message instead of surfacing as a
/// confusing compiler error further down.
fn form_entrypoint(form: &Form) -> Result<String, ErrorResponse> {
    let (name, named) = match form.fields.get("entrypoint") {
        Some(bytes) => (
            String::from_utf8(bytes.clone()).map_err(|_| {
                ErrorResponse::BadRequest("field `entrypoint` is not valid utf-8".to_owned())
            })?,
            true,
        ),
        None => (DEFAULT_ENTRYPOINT.to_owned(), false),
    };

    if form.files.contains_key(&name) {
        Ok(name)
    } else if named {
        Err(ErrorResponse::BadRequest(format!(
            "entrypoint `{name}` is not among the uploaded files"
        )))
    } else {
        Err(ErrorResponse::BadRequest(format!(
            "no entrypoint given and no `{DEFAULT_ENTRYPOINT}` among the uploaded files"
        )))
    }
}

fn pdf_response(pdf: Bytes) -> Response {
    ([(header::CONTENT_TYPE, "application/pdf")], pdf).into_response()
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub enum ErrorResponse {
    BadRequest(String),
    Unauthorized,
    NotFound(String),
    TemplateFailed(Vec<String>),
    Internal(String),
    /// The data is not what this document type requires. Every problem at once,
    /// because fixing an integration one field per request is a guessing game.
    InvalidData(Vec<String>),
}

impl From<core::Error> for ErrorResponse {
    fn from(error: core::Error) -> Self {
        match error {
            core::Error::InvalidFiles(message) => Self::BadRequest(message),
            core::Error::TemplateFailed { errors, .. } => Self::TemplateFailed(errors),
            core::Error::InvalidData(problems) => Self::InvalidData(problems),
            core::Error::Internal(message) => Self::Internal(message),
        }
    }
}

impl IntoResponse for ErrorResponse {
    fn into_response(self) -> Response {
        let (status, body) = match self {
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, vec![message]),
            Self::NotFound(message) => (StatusCode::NOT_FOUND, vec![message]),
            // The template is the caller's input, so a compile failure is a 422,
            // not a 500.
            Self::TemplateFailed(errors) => (StatusCode::UNPROCESSABLE_ENTITY, errors),
            Self::Internal(message) => (StatusCode::INTERNAL_SERVER_ERROR, vec![message]),
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                vec!["missing or invalid token".to_owned()],
            ),
            Self::InvalidData(problems) => (StatusCode::UNPROCESSABLE_ENTITY, problems),
        };

        (status, Json(serde_json::json!({ "errors": body }))).into_response()
    }
}
