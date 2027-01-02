//! Template and brand storage: append-only, versioned.
//!
//! "Immutable" does not mean "static". Publishing is a runtime API -- you can
//! upload a new layout at three in the morning without a deploy. What is
//! forbidden is mutating a version in place.
//!
//! The reason is concrete, not aesthetic: if `invoice/v2` can be overwritten,
//! last year's invoice can no longer be reproduced. Changed content gets a new
//! version; `v2` stays what it was.
//!
//! Everything is objects. Memory is the default so a fresh binary runs without
//! configuration; persistence is either the local filesystem or S3, never both.
//!
//! Layout:
//!
//!   `templates/{id}/files/{content_hash}/{path`}   file content, deduplicated
//!   templates/{id}/{version}/manifest.json       written last, the commit point
//!   `brands/{id}/`                                 the same two, for a brand
//!   `artifacts/{id}/{version}/{pdf_hash}.pdf`      archived renders
//!
//! Files go under their content hash rather than under the version, because the
//! version is only settled once the manifest lands. A half-written bundle is
//! invisible without its manifest; a manifest without its files would not be,
//! which is why the order is never reversed.
//!
//! Artifacts sit under their own root rather than beside the template: the two
//! have different lifecycles, and a retention rule should be able to reach one
//! without touching the other.
//!
//! Neighbour: [`s3`] -- building and probing an S3-compatible object store.

pub mod s3;

use std::{
    collections::BTreeMap,
    fmt,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};

use futures_util::StreamExt;
use lru::LruCache;
use object_store::{ObjectStore, ObjectStoreExt, PutMode, PutPayload, path::Path as ObjectPath};
use serde::{Deserialize, Serialize};

use crate::core::{Files, RENDERER};

pub type Version = u32;

/// File sets kept after their first render. Bounded, or it grows with history.
const CACHE_ENTRIES: usize = 64;

/// Concurrent publishers race for the next version number. Each loss costs one
/// listing, so this ceiling catches a broken backend, not contention.
const MAX_ATTEMPTS: u32 = 8;

/// Longest ID of a template or a brand.
const MAX_ID_LENGTH: usize = 64;

// ---------------------------------------------------------------------------
// What a version is
// ---------------------------------------------------------------------------

/// Names what is versioned. A template and a brand may share an ID, so the kind
/// is part of the key, and it stays visible as the name of the JSON field.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Id {
    #[serde(rename = "template_id")]
    Template(String),
    #[serde(rename = "brand_id")]
    Brand(String),
}

impl Id {
    fn directory(&self) -> String {
        match self {
            Self::Template(id) => format!("templates/{id}"),
            Self::Brand(id) => format!("brands/{id}"),
        }
    }
}

/// Checks the ID of a template or a brand.
///
/// An ID is one segment of a URL and of a storage path. These characters need
/// no escaping in either, so an ID has the same spelling everywhere.
///
/// # Errors
///
/// The rule, worded for the caller.
pub fn parse_id(value: &str) -> Result<String, String> {
    let valid = (1..=MAX_ID_LENGTH).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));

    if valid {
        Ok(value.to_owned())
    } else {
        Err(format!(
            "an ID consists of 1 to {MAX_ID_LENGTH} ASCII letters, digits, `-` and `_`"
        ))
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Template(id) => write!(f, "template `{id}`"),
            Self::Brand(id) => write!(f, "brand `{id}`"),
        }
    }
}

/// What makes a version.
///
/// Written last during a publish, so its existence means the files are
/// complete: an object store has no transaction, and this is the only atomic
/// switch available. The version is assigned and the renderer comes from
/// outside the file set -- neither can be derived from the content, which is
/// why content addressing alone is not enough.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(flatten)]
    pub id: Id,
    pub version: Version,

    /// Where a template's compilation starts. A brand has none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entrypoint: String,

    /// Hash over the whole file set. Doubles as the directory the files live
    /// in, because it is known before the version is.
    pub content_hash: String,

    /// Path -> hash. Carries the check on load and records which objects
    /// belong to this version.
    pub files: BTreeMap<String, String>,

    /// The build that produced this version. Cannot be reconstructed
    /// afterwards, and without it a stored document cannot be defended later.
    pub renderer: String,

    pub created_at: String,
}

impl Manifest {
    /// Builds the manifest for a set of files about to be published.
    ///
    /// Hashes each file separately: the bundle hash proves the set is intact,
    /// the per-file hashes say which object went wrong when it is not.
    #[must_use]
    pub fn new(id: &Id, version: Version, files: &Files) -> Self {
        Self {
            id: id.clone(),
            version,
            entrypoint: files.entrypoint.clone(),
            content_hash: files.hash().to_string(),
            files: files
                .content
                .iter()
                .map(|(path, bytes)| (path.clone(), blake3::hash(bytes).to_hex().to_string()))
                .collect(),
            renderer: RENDERER.to_owned(),
            created_at: time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
        }
    }
}

/// One published version, without its file list.
///
/// Enough to recognise and compare a version -- the content hash is what a
/// caller matches against a local bundle. The full manifest is one request
/// away and carries the rest.
#[derive(Clone, Debug, Serialize)]
pub struct VersionSummary {
    pub version: Version,
    pub content_hash: String,
    pub created_at: String,
}

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

/// One object store, one index, one cache.
///
/// The index exists so a render needs no network call: it is built once at
/// startup and only appended to. The cache holds file sets after their first
/// render, for the same reason -- with S3 behind this, a per-render fetch would
/// dominate the response time.
pub struct Storage {
    objects: Arc<dyn ObjectStore>,
    index: RwLock<BTreeMap<(Id, Version), Manifest>>,
    cache: Mutex<LruCache<String, Arc<Files>>>,
}

impl Storage {
    fn new(objects: Arc<dyn ObjectStore>) -> Self {
        let entries = NonZeroUsize::new(CACHE_ENTRIES).expect("cache size is a non-zero constant");

        Self {
            objects,
            index: RwLock::new(BTreeMap::new()),
            cache: Mutex::new(LruCache::new(entries)),
        }
    }

    /// In-process. Nothing survives a restart -- the default, and what tests use.
    #[must_use]
    pub fn memory() -> Self {
        Self::new(Arc::new(object_store::memory::InMemory::new()))
    }

    /// # Errors
    ///
    /// [`StorageError::LocalDirectory`] if `root` cannot be created,
    /// [`StorageError::Backend`] if it cannot be opened.
    pub fn local(root: &Path) -> Result<Self, StorageError> {
        create_local_directory(root)?;
        open_local_storage(root)
    }

    #[must_use]
    pub fn s3(bucket: Arc<dyn ObjectStore>) -> Self {
        Self::new(bucket)
    }

    /// Reads every manifest into the index.
    ///
    /// Runs once at startup, and again when a version number was claimed by
    /// someone else. A manifest that will not parse aborts the start rather
    /// than silently hiding a version: serving a store that is quietly missing
    /// entries is worse than not serving at all.
    ///
    /// Only the path decides what is a manifest. Every other object is skipped
    /// without being fetched: a file of a bundle may have any name and content,
    /// so it must never be read as a manifest. A `manifest.json` outside a
    /// bundle whose path has an invalid ID or version is skipped with a warning,
    /// because nothing can be published there.
    ///
    /// # Errors
    ///
    /// [`StorageError::Unreadable`] for a manifest that cannot be fetched,
    /// [`StorageError::Corrupt`] for a manifest that will not parse,
    /// [`StorageError::Misplaced`] for a manifest whose kind, ID or version
    /// differs from its path,
    /// [`StorageError::Backend`] if listing fails.
    pub async fn load(&self) -> Result<usize, StorageError> {
        let templates = self.objects.list(Some(&ObjectPath::from("templates")));
        let brands = self.objects.list(Some(&ObjectPath::from("brands")));
        let mut listing = templates.chain(brands);
        let mut index = BTreeMap::new();

        while let Some(object) = listing.next().await {
            let object = object?;

            let Some((id, version)) = published_at(&object.location) else {
                if object.location.filename() == Some("manifest.json")
                    && !is_bundle_file(&object.location)
                {
                    tracing::warn!(
                        path = %object.location,
                        "manifest skipped: its path has no valid ID and version"
                    );
                }

                continue;
            };

            // A timeout of the backend does not name the object, so the path is
            // added here, for the request and for the body.
            let bytes = async { self.objects.get(&object.location).await?.bytes().await }
                .await
                .map_err(|source| StorageError::Unreadable {
                    path: object.location.to_string(),
                    source,
                })?;

            let manifest: Manifest =
                serde_json::from_slice(&bytes).map_err(|source| StorageError::Corrupt {
                    path: object.location.to_string(),
                    source,
                })?;

            if manifest.id != id || manifest.version != version {
                return Err(StorageError::Misplaced {
                    path: object.location.to_string(),
                    id: manifest.id,
                    version: manifest.version,
                });
            }

            index.insert((id, version), manifest);
        }

        let count = index.len();

        // Added, not replaced: a publish that finished after the listing is
        // already in the index and would disappear from it.
        self.index
            .write()
            .expect("index lock poisoned")
            .extend(index);

        Ok(count)
    }

    /// Appends a new version and returns it. Never overwrites.
    ///
    /// Republishing byte-identical content returns the existing version rather
    /// than minting a new one, so idempotent retries do not inflate history.
    ///
    /// # Errors
    ///
    /// [`StorageError::Backend`] on write failure, [`StorageError::Contention`] if
    /// the version number could not be claimed.
    pub async fn publish(&self, id: &Id, files: &Files) -> Result<Version, StorageError> {
        let content_hash = files.hash().to_string();

        // Checked before writing: the other order would cost a bundle per retry.
        if let Some(version) = self.find_by_hash(id, &content_hash) {
            return Ok(version);
        }

        // Files first. Orphaned objects after an abort are harmless -- without a
        // manifest nobody sees them. A manifest without its files would not be,
        // which is why the order is never reversed.
        self.put_files(id, &content_hash, files).await?;

        for _ in 0..MAX_ATTEMPTS {
            let version = self.next_version(id);

            // Checked again, and after choosing the version: whoever stores the
            // same content from here on takes this number first.
            if let Some(existing) = self.find_by_hash(id, &content_hash) {
                return Ok(existing);
            }

            let manifest = Manifest::new(id, version, files);

            let body = serde_json::to_vec(&manifest).expect("Manifest serialization is infallible");

            let result = self
                .objects
                .put_opts(
                    &manifest_path(id, version),
                    PutPayload::from(body),
                    PutMode::Create.into(),
                )
                .await;

            match result {
                Ok(_) => {
                    self.index
                        .write()
                        .expect("index lock poisoned")
                        .insert((id.clone(), version), manifest);

                    return Ok(version);
                }
                // Someone else claimed it. Refresh and recompute.
                Err(object_store::Error::AlreadyExists { .. }) => {
                    self.load().await?;
                }
                Err(error) => return Err(error.into()),
            }
        }

        Err(StorageError::Contention(id.clone()))
    }

    /// Loads a published version, fetching its files on first use.
    ///
    /// # Errors
    ///
    /// [`StorageError::NotFound`] for an unknown ID or version,
    /// [`StorageError::Tampered`] if stored bytes no longer match the manifest.
    pub async fn get(
        &self,
        id: &Id,
        version: Version,
    ) -> Result<(Manifest, Arc<Files>), StorageError> {
        let manifest = self.manifest(id, version)?;

        // Scoped so no lock is held across an await: the guards are std, not
        // tokio, and holding one over a network call would block the runtime.
        let cached = {
            self.cache
                .lock()
                .expect("cache lock poisoned")
                .get(&manifest.content_hash)
                .map(Arc::clone)
        };

        if let Some(files) = cached {
            return Ok((manifest, files));
        }

        let files = Arc::new(self.fetch_files(&manifest).await?);

        self.cache
            .lock()
            .expect("cache lock poisoned")
            .put(manifest.content_hash.clone(), Arc::clone(&files));

        Ok((manifest, files))
    }

    /// Stores a rendered document and returns its address.
    ///
    /// Content-addressed: an identical retry overwrites identical bytes, so a
    /// repeated request cannot produce a second stored document. The address is
    /// what a receipt would later point at.
    ///
    /// # Errors
    ///
    /// [`StorageError::Backend`] if the write fails.
    pub async fn put_artifact(
        &self,
        template_id: &str,
        version: Version,
        pdf: &[u8],
    ) -> Result<String, StorageError> {
        let hash = blake3::hash(pdf).to_hex().to_string();
        let location = ObjectPath::from(format!("artifacts/{template_id}/{version}/{hash}.pdf"));

        self.objects
            .put(&location, PutPayload::from(pdf.to_vec()))
            .await?;

        Ok(hash)
    }

    // -- reads served from the index, without touching the object store -------

    /// Every template and brand with its published versions, ascending.
    ///
    /// Listing is a browsing operation and should not cost a round trip per
    /// caller.
    #[must_use]
    pub fn list(&self) -> BTreeMap<Id, Vec<VersionSummary>> {
        let mut published: BTreeMap<Id, Vec<VersionSummary>> = BTreeMap::new();

        for manifest in self.index.read().expect("index lock poisoned").values() {
            published
                .entry(manifest.id.clone())
                .or_default()
                .push(VersionSummary {
                    version: manifest.version,
                    content_hash: manifest.content_hash.clone(),
                    created_at: manifest.created_at.clone(),
                });
        }

        published
    }

    /// The manifest for one version, without fetching its files.
    ///
    /// Separate from [`Storage::get`] on purpose: answering "what is in this
    /// version" should not pull the bundle into the cache.
    ///
    /// # Errors
    ///
    /// [`StorageError::NotFound`] for an unknown ID or version.
    pub fn manifest(&self, id: &Id, version: Version) -> Result<Manifest, StorageError> {
        self.index
            .read()
            .expect("index lock poisoned")
            .get(&(id.clone(), version))
            .cloned()
            .ok_or_else(|| StorageError::NotFound(id.clone(), version))
    }

    #[must_use]
    pub fn latest(&self, id: &Id) -> Option<Version> {
        self.index
            .read()
            .expect("index lock poisoned")
            .keys()
            .filter(|(published, _)| published == id)
            .map(|(_, version)| *version)
            .max()
    }

    // -- internals ------------------------------------------------------------
    async fn put_files(
        &self,
        id: &Id,
        content_hash: &str,
        files: &Files,
    ) -> Result<(), StorageError> {
        for (path, bytes) in &files.content {
            let location = file_path(id, content_hash, path);

            self.objects
                .put(&location, PutPayload::from(bytes.clone()))
                .await?;
        }

        Ok(())
    }

    /// Verifies every file against the manifest: a mismatch means the bytes
    /// changed underneath us, which breaks the one promise this module makes.
    async fn fetch_files(&self, manifest: &Manifest) -> Result<Files, StorageError> {
        let mut content = BTreeMap::new();

        for (path, expected) in &manifest.files {
            let location = file_path(&manifest.id, &manifest.content_hash, path);

            let bytes = self.objects.get(&location).await?.bytes().await?;
            let actual = blake3::hash(&bytes).to_hex().to_string();

            if &actual != expected {
                return Err(StorageError::Tampered {
                    path: location.to_string(),
                });
            }

            content.insert(path.clone(), bytes.to_vec());
        }

        Ok(Files {
            entrypoint: manifest.entrypoint.clone(),
            content,
        })
    }

    fn find_by_hash(&self, id: &Id, content_hash: &str) -> Option<Version> {
        self.index
            .read()
            .expect("index lock poisoned")
            .values()
            .find(|manifest| manifest.id == *id && manifest.content_hash == content_hash)
            .map(|manifest| manifest.version)
    }

    fn next_version(&self, id: &Id) -> Version {
        self.latest(id).map_or(1, |version| version + 1)
    }
}

fn manifest_path(id: &Id, version: Version) -> ObjectPath {
    ObjectPath::from(format!("{}/{version}/manifest.json", id.directory()))
}

/// The ID and version whose manifest lies at `location`, the inverse of
/// [`manifest_path`]. `None` for every other object.
fn published_at(location: &ObjectPath) -> Option<(Id, Version)> {
    let segments: Vec<&str> = location.as_ref().split('/').collect();

    let [kind, id, version, _] = segments[..] else {
        return None;
    };

    let id = parse_id(id).ok()?;
    let id = match kind {
        "templates" => Id::Template(id),
        "brands" => Id::Brand(id),
        _ => return None,
    };
    let version = version.parse().ok()?;

    // Comparing the whole path also refuses a second spelling such as `01`.
    (version > 0 && manifest_path(&id, version) == *location).then_some((id, version))
}

/// Whether `location` lies below `files/{content_hash}/`, under any ID.
fn is_bundle_file(location: &ObjectPath) -> bool {
    let segments: Vec<&str> = location.as_ref().split('/').collect();

    segments
        .windows(2)
        .any(|pair| pair[0] == "files" && blake3::Hash::from_hex(pair[1]).is_ok())
}

fn file_path(id: &Id, content_hash: &str, path: &str) -> ObjectPath {
    ObjectPath::from(format!("{}/files/{content_hash}/{path}", id.directory()))
}

fn create_local_directory(root: &Path) -> Result<(), StorageError> {
    std::fs::create_dir_all(root).map_err(|source| StorageError::LocalDirectory {
        path: root.to_owned(),
        source,
    })
}

fn open_local_storage(root: &Path) -> Result<Storage, StorageError> {
    let objects =
        object_store::local::LocalFileSystem::new_with_prefix(root).map_err(|source| {
            StorageError::LocalBackend {
                path: root.to_owned(),
                source,
            }
        })?;

    Ok(Storage::new(Arc::new(objects)))
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("{0} version {1} not found")]
    NotFound(Id, Version),

    #[error("stored file `{path}` does not match its manifest hash")]
    Tampered { path: String },

    #[error("could not claim a version for {0} after {MAX_ATTEMPTS} attempts")]
    Contention(Id),

    #[error("manifest `{path}` could not be fetched: {source}")]
    Unreadable {
        path: String,
        #[source]
        source: object_store::Error,
    },

    #[error("manifest `{path}` is not readable")]
    Corrupt {
        path: String,
        #[source]
        source: serde_json::Error,
    },

    #[error("manifest `{path}` belongs to {id} version {version}")]
    Misplaced {
        path: String,
        id: Id,
        version: Version,
    },

    #[error("could not create local storage directory `{path}`")]
    LocalDirectory {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("could not open local storage directory `{path}`")]
    LocalBackend {
        path: PathBuf,
        #[source]
        source: object_store::Error,
    },

    #[error(transparent)]
    S3(#[from] s3::Error),

    #[error(transparent)]
    Backend(#[from] object_store::Error),
}

#[cfg(test)]
mod tests;
