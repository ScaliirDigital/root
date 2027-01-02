use std::{
    collections::BTreeMap,
    fmt, fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use async_trait::async_trait;
use futures_util::{StreamExt, stream::BoxStream};
use object_store::{
    CopyOptions, GetOptions, GetResult, GetResultPayload, ListResult, MultipartUpload, ObjectMeta,
    ObjectStore, ObjectStoreExt, PutMode, PutMultipartOptions, PutOptions, PutPayload, PutResult,
    memory::InMemory, path::Path as ObjectPath,
};

use super::*;

// -----------------------------------------------------------------------------
// Fixtures
// -----------------------------------------------------------------------------

fn files(body: &[u8]) -> Files {
    Files {
        entrypoint: "main.typ".to_owned(),
        content: BTreeMap::from([("main.typ".to_owned(), body.to_vec())]),
    }
}

fn template(id: &str) -> Id {
    Id::Template(id.to_owned())
}

fn multi_files() -> Files {
    Files {
        entrypoint: "main.typ".to_owned(),
        content: BTreeMap::from([
            ("main.typ".to_owned(), b"#include \"part.typ\"".to_vec()),
            ("part.typ".to_owned(), b"Hello".to_vec()),
        ]),
    }
}

static TEMP_ID: AtomicUsize = AtomicUsize::new(0);

fn temp_path(name: &str) -> PathBuf {
    let id = TEMP_ID.fetch_add(1, Ordering::Relaxed);

    std::env::temp_dir().join(format!(
        "document-storage-{}-{}-{id}",
        std::process::id(),
        name
    ))
}

fn injected_error(operation: &'static str) -> object_store::Error {
    object_store::Error::Generic {
        store: "test",
        source: std::io::Error::other(format!("injected {operation} failure")).into(),
    }
}

fn already_exists(path: &ObjectPath) -> object_store::Error {
    object_store::Error::AlreadyExists {
        path: path.to_string(),
        source: std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "injected version collision",
        )
        .into(),
    }
}

// -----------------------------------------------------------------------------
// Fault-injecting object store
// -----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
enum Fault {
    #[default]
    None,

    /// Every conditional manifest write loses. Used to exhaust `MAX_ATTEMPTS`.
    ManifestAlreadyExistsAlways,

    /// Conditional manifest writes fail with a generic backend error.
    ManifestPut,

    /// Template file writes fail before the manifest is attempted.
    TemplateFilePut,

    /// Artifact writes fail.
    ArtifactPut,

    /// Listing fails.
    List,

    /// Reads fail.
    Get,

    /// The manifest write loses a race and the following index reload fails.
    CollisionThenList,

    /// `get()` succeeds, but consuming the returned body fails.
    Body,
}

#[derive(Debug)]
struct FaultStore {
    inner: InMemory,
    fault: Fault,
    manifest_attempts: AtomicUsize,
}

impl FaultStore {
    fn new(fault: Fault) -> Self {
        Self {
            inner: InMemory::new(),
            fault,
            manifest_attempts: AtomicUsize::new(0),
        }
    }

    fn is_manifest(location: &ObjectPath) -> bool {
        location.filename() == Some("manifest.json")
    }

    fn is_template_file(location: &ObjectPath) -> bool {
        let path = location.to_string();

        path.starts_with("templates/") && path.contains("/files/")
    }

    fn is_artifact(location: &ObjectPath) -> bool {
        location.to_string().starts_with("artifacts/")
    }
}

impl fmt::Display for FaultStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("fault-injecting object store")
    }
}

#[async_trait]
impl ObjectStore for FaultStore {
    async fn put_opts(
        &self,
        location: &ObjectPath,
        payload: PutPayload,
        opts: PutOptions,
    ) -> object_store::Result<PutResult> {
        if Self::is_manifest(location) && opts.mode == PutMode::Create {
            match self.fault {
                Fault::ManifestAlreadyExistsAlways => {
                    self.manifest_attempts.fetch_add(1, Ordering::SeqCst);

                    return Err(already_exists(location));
                }

                Fault::ManifestPut => {
                    return Err(injected_error("manifest put"));
                }

                Fault::CollisionThenList => {
                    return Err(already_exists(location));
                }

                Fault::None
                | Fault::TemplateFilePut
                | Fault::ArtifactPut
                | Fault::List
                | Fault::Get
                | Fault::Body => {}
            }
        }

        if matches!(self.fault, Fault::TemplateFilePut) && Self::is_template_file(location) {
            return Err(injected_error("template file put"));
        }

        if matches!(self.fault, Fault::ArtifactPut) && Self::is_artifact(location) {
            return Err(injected_error("artifact put"));
        }

        self.inner.put_opts(location, payload, opts).await
    }

    async fn put_multipart_opts(
        &self,
        location: &ObjectPath,
        opts: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        self.inner.put_multipart_opts(location, opts).await
    }

    async fn get_opts(
        &self,
        location: &ObjectPath,
        options: GetOptions,
    ) -> object_store::Result<GetResult> {
        if matches!(self.fault, Fault::Get) {
            return Err(injected_error("get"));
        }

        let result = self.inner.get_opts(location, options).await?;

        if matches!(self.fault, Fault::Body) {
            return Ok(GetResult {
                payload: GetResultPayload::Stream(
                    futures_util::stream::once(async { Err(injected_error("body")) }).boxed(),
                ),
                meta: result.meta,
                range: result.range,
                attributes: result.attributes,
                extensions: result.extensions,
            });
        }

        Ok(result)
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, object_store::Result<ObjectPath>>,
    ) -> BoxStream<'static, object_store::Result<ObjectPath>> {
        self.inner.delete_stream(locations)
    }

    fn list(
        &self,
        prefix: Option<&ObjectPath>,
    ) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        if matches!(self.fault, Fault::List | Fault::CollisionThenList) {
            return futures_util::stream::once(async { Err(injected_error("list")) }).boxed();
        }

        self.inner.list(prefix)
    }

    async fn list_with_delimiter(
        &self,
        prefix: Option<&ObjectPath>,
    ) -> object_store::Result<ListResult> {
        self.inner.list_with_delimiter(prefix).await
    }

    async fn copy_opts(
        &self,
        from: &ObjectPath,
        to: &ObjectPath,
        options: CopyOptions,
    ) -> object_store::Result<()> {
        self.inner.copy_opts(from, to, options).await
    }
}

// -----------------------------------------------------------------------------
// Construction
// -----------------------------------------------------------------------------

#[test]
fn memory_starts_empty() {
    let storage = Storage::memory();

    assert!(storage.list().is_empty());
    assert_eq!(storage.latest(&template("invoice")), None);
}

#[test]
fn create_local_directory_creates_directory() {
    let root = temp_path("create-directory");

    create_local_directory(&root).expect("create local directory");

    assert!(root.is_dir());

    fs::remove_dir_all(root).expect("remove test directory");
}

#[test]
fn create_local_directory_rejects_invalid_parent() {
    let parent = temp_path("invalid-parent");

    fs::write(&parent, b"not a directory").expect("create parent file");

    let root = parent.join("storage");
    let result = create_local_directory(&root);

    assert!(matches!(
        result,
        Err(StorageError::LocalDirectory { ref path, .. }) if path == &root
    ));

    fs::remove_file(parent).expect("remove parent file");
}

#[test]
fn open_local_storage_opens_existing_directory() {
    let root = temp_path("open-store");
    fs::create_dir_all(&root).expect("create directory");

    let result = open_local_storage(&root);

    assert!(result.is_ok());

    fs::remove_dir_all(root).expect("remove test directory");
}

#[test]
fn open_local_storage_rejects_missing_directory() {
    let root = temp_path("missing-store");

    let result = open_local_storage(&root);

    assert!(matches!(
        result,
        Err(StorageError::LocalBackend { ref path, .. }) if path == &root
    ));
}

#[tokio::test]
async fn local_creates_and_opens_directory() {
    let root = temp_path("local");

    let storage = Storage::local(&root).expect("open local storage");

    assert_eq!(storage.load().await.expect("load"), 0);
    assert!(root.is_dir());

    fs::remove_dir_all(root).expect("remove local storage directory");
}

#[test]
fn local_rejects_file_as_directory() {
    let root = temp_path("file");

    fs::write(&root, b"not a directory").expect("create test file");

    let result = Storage::local(&root);

    assert!(matches!(
        result,
        Err(StorageError::LocalDirectory { ref path, .. }) if path == &root
    ));

    fs::remove_file(root).expect("remove test file");
}

#[test]
fn s3_config_debug_redacts_credentials() {
    let config = s3::Config {
        bucket: "document-test".to_owned(),
        region: "eu-central-1".to_owned(),
        endpoint: Some("https://s3.example.com".to_owned()),
        access_key_id: Some("visible-access-key-must-not-leak".to_owned()),
        secret_access_key: Some("visible-secret-must-not-leak".to_owned()),
        session_token: Some("visible-token-must-not-leak".to_owned()),
        virtual_hosted_style: true,
        allow_http: false,
    };

    let debug = format!("{config:?}");

    assert!(debug.contains("Config"));
    assert!(debug.contains("document-test"));
    assert!(debug.contains("eu-central-1"));
    assert!(debug.contains("https://s3.example.com"));
    assert!(debug.contains("access_key_id"));
    assert!(debug.contains("secret_access_key"));
    assert!(debug.contains("session_token"));
    assert!(debug.contains("virtual_hosted_style"));
    assert!(debug.contains("allow_http"));

    assert!(!debug.contains("visible-access-key-must-not-leak"));
    assert!(!debug.contains("visible-secret-must-not-leak"));
    assert!(!debug.contains("visible-token-must-not-leak"));
}

#[test]
fn s3_build_accepts_session_token() {
    let config = s3::Config {
        bucket: "document-test".to_owned(),
        region: "us-east-1".to_owned(),
        endpoint: Some("http://127.0.0.1:9000".to_owned()),
        access_key_id: Some("access".to_owned()),
        secret_access_key: Some("secret".to_owned()),
        session_token: Some("session".to_owned()),
        virtual_hosted_style: false,
        allow_http: true,
    };
    s3::build(config)
        .unwrap_or_else(|error| panic!("failed to build S3 client with session token: {error:#?}"));
}

#[test]
fn s3_build_accepts_minimal_config() {
    let config = s3::Config {
        bucket: "document-test".to_owned(),
        region: "us-east-1".to_owned(),
        endpoint: None,
        access_key_id: None,
        secret_access_key: None,
        session_token: None,
        virtual_hosted_style: false,
        allow_http: false,
    };

    let result = s3::build(config);

    assert!(result.is_ok());
}

#[test]
fn s3_build_rejects_incomplete_credentials() {
    let config = s3::Config {
        bucket: "document-test".to_owned(),
        region: "us-east-1".to_owned(),
        endpoint: None,
        access_key_id: Some("access".to_owned()),
        secret_access_key: None,
        session_token: None,
        virtual_hosted_style: false,
        allow_http: false,
    };

    match s3::build(config) {
        Err(s3::Error::IncompleteCredentials) => {}
        Err(error) => panic!("expected IncompleteCredentials, got: {error:#?}"),
        Ok(_) => panic!("expected IncompleteCredentials, but S3 client was built"),
    }
}

#[tokio::test]
async fn s3_connect_reports_unreachable_store() {
    let config = s3::Config {
        bucket: "document-test".to_owned(),
        region: "us-east-1".to_owned(),
        endpoint: Some("http://127.0.0.1:1".to_owned()),
        access_key_id: Some("access".to_owned()),
        secret_access_key: Some("secret".to_owned()),
        session_token: None,
        virtual_hosted_style: false,
        allow_http: true,
    };

    match s3::connect(config).await {
        Err(s3::Error::Unreachable { .. }) => {}
        Err(error) => panic!("expected Unreachable, got: {error:#?}"),
        Ok(_) => panic!("expected Unreachable, but connection succeeded"),
    }
}

// -----------------------------------------------------------------------------
// ID
// -----------------------------------------------------------------------------

#[test]
fn parse_id_accepts_letters_digits_hyphen_and_underscore() {
    for id in ["a", "7", "-", "_", "Invoice-2_b", &"a".repeat(64)] {
        assert_eq!(parse_id(id), Ok(id.to_owned()));
    }
}

#[test]
fn parse_id_rejects_everything_else_with_the_rule() {
    for id in [
        "",
        &"a".repeat(65),
        "a/b",
        "a/",
        "/a",
        "a.b",
        "..",
        "a b",
        "a?b",
        "a%2Fb",
        "a@b",
        "é",
        "a\0b",
    ] {
        assert_eq!(
            parse_id(id),
            Err("an ID consists of 1 to 64 ASCII letters, digits, `-` and `_`".to_owned()),
            "{id:?}"
        );
    }
}

// -----------------------------------------------------------------------------
// Manifest
// -----------------------------------------------------------------------------

#[test]
fn manifest_contains_complete_metadata() {
    let files = multi_files();

    let manifest = Manifest::new(&template("invoice"), 7, &files);

    assert_eq!(manifest.id, template("invoice"));
    assert_eq!(manifest.version, 7);
    assert_eq!(manifest.entrypoint, "main.typ");
    assert_eq!(manifest.content_hash, files.hash().to_string());
    assert_eq!(manifest.renderer, RENDERER);
    assert_eq!(manifest.files.len(), 2);
    assert_ne!(manifest.created_at, "");

    for (path, bytes) in &files.content {
        assert_eq!(
            manifest.files.get(path),
            Some(&blake3::hash(bytes).to_hex().to_string())
        );
    }
}

// -----------------------------------------------------------------------------
// Publishing
// -----------------------------------------------------------------------------

#[tokio::test]
async fn publish_starts_at_one_and_increments() {
    let storage = Storage::memory();

    let first = storage
        .publish(&template("invoice"), &files(b"one"))
        .await
        .expect("publish v1");

    let second = storage
        .publish(&template("invoice"), &files(b"two"))
        .await
        .expect("publish v2");

    assert_eq!(first, 1);
    assert_eq!(second, 2);
    assert_eq!(storage.latest(&template("invoice")), Some(2));
    assert_eq!(storage.latest(&template("unknown")), None);
}

#[tokio::test]
async fn publishing_known_content_returns_its_version() {
    let storage = Storage::memory();
    let acme = Id::Brand("acme".to_owned());

    for (body, expected) in [(b"a", 1), (b"b", 2), (b"a", 1)] {
        assert_eq!(
            storage.publish(&acme, &files(body)).await.expect("publish"),
            expected
        );
    }

    assert_eq!(storage.latest(&acme), Some(2));
}

#[tokio::test]
async fn a_brand_and_a_template_with_one_id_are_separate() {
    let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let writer = Storage::s3(Arc::clone(&objects));

    let invoice = template("acme");
    let brand = Id::Brand("acme".to_owned());

    writer
        .publish(&invoice, &files(b"template"))
        .await
        .expect("publish template");
    writer
        .publish(&brand, &files(b"brand"))
        .await
        .expect("publish brand");

    let reader = Storage::s3(objects);
    assert_eq!(reader.load().await.expect("load"), 2);

    for (id, body) in [(invoice, b"template".as_slice()), (brand, b"brand")] {
        assert_eq!(reader.latest(&id), Some(1));

        let (manifest, stored) = reader.get(&id, 1).await.expect("get");
        assert_eq!(manifest.id, id);
        assert_eq!(stored.content, files(body).content);
    }
}

#[tokio::test]
async fn templates_are_versioned_independently() {
    let storage = Storage::memory();

    assert_eq!(
        storage
            .publish(&template("invoice"), &files(b"a"))
            .await
            .expect("invoice v1"),
        1
    );

    assert_eq!(
        storage
            .publish(&template("letter"), &files(b"b"))
            .await
            .expect("letter v1"),
        1
    );

    assert_eq!(
        storage
            .publish(&template("invoice"), &files(b"c"))
            .await
            .expect("invoice v2"),
        2
    );
}

/// Two servers on one bucket: neither index knows what the other published.
#[tokio::test]
async fn a_version_collision_never_overwrites_or_duplicates() {
    let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let invoice = template("invoice");

    let winner = Storage::s3(Arc::clone(&objects));
    winner
        .publish(&invoice, &files(b"a"))
        .await
        .expect("publish");

    let same = Storage::s3(Arc::clone(&objects));
    let other = Storage::s3(objects);

    assert_eq!(same.publish(&invoice, &files(b"a")).await.expect("same"), 1);
    assert_eq!(
        other.publish(&invoice, &files(b"b")).await.expect("other"),
        2
    );

    let (_, first) = other.get(&invoice, 1).await.expect("get");
    assert_eq!(first.content, files(b"a").content);
}

#[tokio::test]
async fn publish_propagates_reload_error_after_collision() {
    let objects: Arc<dyn ObjectStore> = Arc::new(FaultStore::new(Fault::CollisionThenList));

    let storage = Storage::s3(objects);

    let result = storage.publish(&template("invoice"), &files(b"x")).await;

    assert!(matches!(result, Err(StorageError::Backend(_))));
}

#[tokio::test]
async fn publish_propagates_manifest_backend_error() {
    let objects: Arc<dyn ObjectStore> = Arc::new(FaultStore::new(Fault::ManifestPut));
    let storage = Storage::s3(objects);

    let result = storage.publish(&template("invoice"), &files(b"x")).await;

    assert!(matches!(result, Err(StorageError::Backend(_))));
}

#[tokio::test]
async fn publish_propagates_template_file_backend_error() {
    let objects: Arc<dyn ObjectStore> = Arc::new(FaultStore::new(Fault::TemplateFilePut));

    let storage = Storage::s3(objects);

    let result = storage.publish(&template("invoice"), &files(b"x")).await;

    assert!(matches!(result, Err(StorageError::Backend(_))));
}

#[tokio::test]
async fn publish_reports_contention_after_max_attempts() {
    let objects = Arc::new(FaultStore::new(Fault::ManifestAlreadyExistsAlways));
    let storage = Storage::s3(objects.clone());

    let result = storage.publish(&template("invoice"), &files(b"x")).await;

    assert!(matches!(
        result,
        Err(StorageError::Contention(ref id)) if *id == template("invoice")
    ));

    assert_eq!(
        objects.manifest_attempts.load(Ordering::SeqCst),
        MAX_ATTEMPTS as usize
    );
}

// -----------------------------------------------------------------------------
// Loading index
// -----------------------------------------------------------------------------

#[tokio::test]
async fn load_skips_non_manifest_objects() {
    let storage = Storage::memory();

    storage
        .objects
        .put(
            &ObjectPath::from("templates/invoice/files/hash/main.typ"),
            PutPayload::from_static(b"hello"),
        )
        .await
        .expect("put ordinary template file");

    assert_eq!(storage.load().await.expect("load"), 0);
    assert!(storage.list().is_empty());
}

#[tokio::test]
async fn load_rejects_corrupt_manifest() {
    let storage = Storage::memory();
    let location = manifest_path(&template("invoice"), 1);

    storage
        .objects
        .put(&location, PutPayload::from_static(b"not json"))
        .await
        .expect("put corrupt manifest");

    let result = storage.load().await;

    assert!(matches!(
        result,
        Err(StorageError::Corrupt { ref path, .. }) if path == &location.to_string()
    ));
}

/// A bundle may contain any file, also one that looks like a manifest. Under the
/// ID `files`, the path of a bundle file resembles a manifest path the most.
#[tokio::test]
async fn load_never_reads_a_bundle_file_as_a_manifest() {
    let foreign = Manifest::new(&template("foreign"), 1, &files(b"foreign"));
    let mut bundle = files(b"own");
    bundle
        .content
        .insert("manifest.json".to_owned(), b"not json".to_vec());
    bundle.content.insert(
        "1/manifest.json".to_owned(),
        serde_json::to_vec(&foreign).expect("encode manifest"),
    );

    let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let writer = Storage::s3(Arc::clone(&objects));

    for id in ["invoice", "files"] {
        writer
            .publish(&template(id), &bundle)
            .await
            .expect("publish");
    }

    let reader = Storage::s3(objects);

    assert_eq!(reader.load().await.expect("load"), 2);
    assert_eq!(
        reader.list().into_keys().collect::<Vec<_>>(),
        [template("files"), template("invoice")]
    );

    let (_, stored) = reader.get(&template("files"), 1).await.expect("get");
    assert_eq!(stored.content, bundle.content);
}

#[tokio::test]
async fn load_skips_manifests_under_an_invalid_id() {
    let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let writer = Storage::s3(Arc::clone(&objects));

    for id in ["a.b", "a/b", "a/files", "valid"] {
        writer
            .publish(&template(id), &files(b"x"))
            .await
            .expect("publish");
    }

    let reader = Storage::s3(objects);

    assert_eq!(reader.load().await.expect("load"), 1);
    assert_eq!(reader.latest(&template("valid")), Some(1));
}

#[tokio::test]
async fn load_rejects_a_manifest_that_differs_from_its_path() {
    let location = manifest_path(&template("invoice"), 1);

    for (id, version) in [
        (template("letter"), 1),
        (Id::Brand("invoice".to_owned()), 1),
        (template("invoice"), 2),
    ] {
        let storage = Storage::memory();
        let manifest = Manifest::new(&id, version, &files(b"x"));

        storage
            .objects
            .put(
                &location,
                PutPayload::from(serde_json::to_vec(&manifest).expect("encode manifest")),
            )
            .await
            .expect("seed manifest");

        let error = storage.load().await.expect_err("load must fail");

        assert_eq!(
            error.to_string(),
            format!(
                "manifest `templates/invoice/1/manifest.json` belongs to {id} version {version}"
            )
        );
        assert!(storage.list().is_empty());
    }
}

#[tokio::test]
async fn load_rebuilds_index() {
    let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());

    let writer = Storage::s3(Arc::clone(&objects));

    writer
        .publish(&template("invoice"), &files(b"one"))
        .await
        .expect("publish v1");

    writer
        .publish(&template("invoice"), &files(b"two"))
        .await
        .expect("publish v2");

    writer
        .publish(&template("letter"), &files(b"three"))
        .await
        .expect("publish letter");

    let reader = Storage::s3(objects);

    assert!(reader.list().is_empty());

    assert_eq!(reader.load().await.expect("load"), 3);
    assert_eq!(reader.latest(&template("invoice")), Some(2));
    assert_eq!(reader.latest(&template("letter")), Some(1));
}

#[tokio::test]
async fn load_keeps_a_version_published_after_the_listing() {
    let storage = Storage::memory();
    let invoice = template("invoice");

    // In the index but not in the store, like a version whose manifest landed
    // just after the listing.
    storage.index.write().expect("index lock").insert(
        (invoice.clone(), 1),
        Manifest::new(&invoice, 1, &files(b"a")),
    );

    storage.load().await.expect("load");

    assert_eq!(storage.latest(&invoice), Some(1));
}

#[tokio::test]
async fn load_propagates_listing_error() {
    let objects: Arc<dyn ObjectStore> = Arc::new(FaultStore::new(Fault::List));
    let storage = Storage::s3(objects);

    let result = storage.load().await;

    assert!(matches!(result, Err(StorageError::Backend(_))));
}

#[tokio::test]
async fn load_propagates_manifest_read_error() {
    let fault = FaultStore::new(Fault::Get);

    let files = files(b"x");
    let manifest = Manifest::new(&template("invoice"), 1, &files);

    fault
        .inner
        .put(
            &manifest_path(&template("invoice"), 1),
            PutPayload::from(serde_json::to_vec(&manifest).expect("encode manifest")),
        )
        .await
        .expect("seed manifest");

    let storage = Storage::s3(Arc::new(fault));

    let error = storage
        .load()
        .await
        .expect_err("load must fail")
        .to_string();

    assert!(
        error.contains("`templates/invoice/1/manifest.json`"),
        "{error}"
    );
    assert!(error.contains("injected get failure"), "{error}");
}

#[tokio::test]
async fn load_propagates_manifest_body_error() {
    let fault = FaultStore::new(Fault::Body);

    let files = files(b"x");
    let manifest = Manifest::new(&template("invoice"), 1, &files);

    fault
        .inner
        .put(
            &manifest_path(&template("invoice"), 1),
            PutPayload::from(serde_json::to_vec(&manifest).expect("encode manifest")),
        )
        .await
        .expect("seed manifest");

    let storage = Storage::s3(Arc::new(fault));

    let error = storage
        .load()
        .await
        .expect_err("load must fail")
        .to_string();

    assert!(
        error.contains("`templates/invoice/1/manifest.json`"),
        "{error}"
    );
    assert!(error.contains("injected body failure"), "{error}");
}

// -----------------------------------------------------------------------------
// Get / cache / integrity
// -----------------------------------------------------------------------------

#[test]
fn manifest_rejects_unknown_version() {
    let storage = Storage::memory();

    let result = storage.manifest(&template("invoice"), 42);

    assert!(matches!(
        result,
        Err(StorageError::NotFound(ref id, 42)) if *id == template("invoice")
    ));
}

#[tokio::test]
async fn get_rejects_unknown_version() {
    let storage = Storage::memory();

    let result = storage.get(&template("invoice"), 42).await;

    assert!(matches!(
        result,
        Err(StorageError::NotFound(ref id, 42)) if *id == template("invoice")
    ));
}

#[tokio::test]
async fn get_fetches_published_files() {
    let storage = Storage::memory();
    let expected = multi_files();

    storage
        .publish(&template("invoice"), &expected)
        .await
        .expect("publish");

    let (manifest, actual) = storage.get(&template("invoice"), 1).await.expect("get");

    assert_eq!(manifest.id, template("invoice"));
    assert_eq!(manifest.version, 1);
    assert_eq!(actual.entrypoint, expected.entrypoint);
    assert_eq!(actual.content, expected.content);
}

#[tokio::test]
async fn get_uses_cache_after_first_fetch() {
    let storage = Storage::memory();
    let expected = multi_files();

    storage
        .publish(&template("invoice"), &expected)
        .await
        .expect("publish");

    let (_, first) = storage
        .get(&template("invoice"), 1)
        .await
        .expect("first get");

    let manifest = storage.manifest(&template("invoice"), 1).expect("manifest");

    for path in manifest.files.keys() {
        let location = file_path(&manifest.id, &manifest.content_hash, path);

        storage
            .objects
            .delete(&location)
            .await
            .expect("delete stored file");
    }

    // The backing objects are gone. Success therefore proves this came from
    // the LRU cache rather than fetch_files().
    let (_, second) = storage
        .get(&template("invoice"), 1)
        .await
        .expect("cached get");

    assert_eq!(first.content, second.content);
    assert!(Arc::ptr_eq(&first, &second));
}

#[tokio::test]
async fn get_detects_tampered_file() {
    let storage = Storage::memory();
    let files = files(b"original");

    storage
        .publish(&template("invoice"), &files)
        .await
        .expect("publish");

    let manifest = storage.manifest(&template("invoice"), 1).expect("manifest");

    let location = file_path(&manifest.id, &manifest.content_hash, "main.typ");

    storage
        .objects
        .put(&location, PutPayload::from_static(b"tampered"))
        .await
        .expect("tamper stored file");

    let result = storage.get(&template("invoice"), 1).await;

    assert!(matches!(
        result,
        Err(StorageError::Tampered { ref path }) if path == &location.to_string()
    ));
}

#[tokio::test]
async fn get_propagates_backend_read_error() {
    let fault = FaultStore::new(Fault::Get);
    let expected = multi_files();

    // Seed objects and manifest directly through the inner store because all
    // reads from the wrapper are intentionally broken.
    let content_hash = expected.hash().to_string();

    for (path, bytes) in &expected.content {
        let location = ObjectPath::from(format!("templates/invoice/files/{content_hash}/{path}"));

        fault
            .inner
            .put(&location, PutPayload::from(bytes.clone()))
            .await
            .expect("seed template file");
    }

    let manifest = Manifest::new(&template("invoice"), 1, &expected);

    fault
        .inner
        .put(
            &manifest_path(&template("invoice"), 1),
            PutPayload::from(serde_json::to_vec(&manifest).expect("encode manifest")),
        )
        .await
        .expect("seed manifest");

    let storage = Storage::s3(Arc::new(fault));

    // load() would use the deliberately failing get(), so seed the in-memory
    // index exactly as a successful startup load would have done.
    storage
        .index
        .write()
        .expect("index lock")
        .insert((template("invoice"), 1), manifest);

    let result = storage.get(&template("invoice"), 1).await;

    assert!(matches!(result, Err(StorageError::Backend(_))));
}

#[tokio::test]
async fn get_propagates_template_body_error() {
    let fault = FaultStore::new(Fault::Body);
    let expected = files(b"hello");
    let content_hash = expected.hash().to_string();

    for (path, bytes) in &expected.content {
        let location = ObjectPath::from(format!("templates/invoice/files/{content_hash}/{path}"));

        fault
            .inner
            .put(&location, PutPayload::from(bytes.clone()))
            .await
            .expect("seed template file");
    }

    let manifest = Manifest::new(&template("invoice"), 1, &expected);

    let storage = Storage::s3(Arc::new(fault));

    storage
        .index
        .write()
        .expect("index lock")
        .insert((template("invoice"), 1), manifest);

    let result = storage.get(&template("invoice"), 1).await;

    assert!(matches!(result, Err(StorageError::Backend(_))));
}

// -----------------------------------------------------------------------------
// Listing / version lookup
// -----------------------------------------------------------------------------

#[tokio::test]
async fn list_groups_versions_by_template() {
    let storage = Storage::memory();

    storage
        .publish(&template("invoice"), &files(b"a"))
        .await
        .expect("invoice v1");

    storage
        .publish(&template("invoice"), &files(b"b"))
        .await
        .expect("invoice v2");

    storage
        .publish(&template("letter"), &files(b"c"))
        .await
        .expect("letter v1");

    let listed = storage.list();

    assert_eq!(listed.len(), 2);

    assert_eq!(
        listed[&template("invoice")]
            .iter()
            .map(|version| version.version)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );

    assert_eq!(
        listed[&template("letter")]
            .iter()
            .map(|version| version.version)
            .collect::<Vec<_>>(),
        vec![1]
    );

    assert_eq!(
        listed[&template("invoice")][0].content_hash,
        files(b"a").hash().to_string()
    );

    assert_ne!(listed[&template("invoice")][0].created_at, "");
}

// -----------------------------------------------------------------------------
// Artifacts
// -----------------------------------------------------------------------------

#[tokio::test]
async fn artifact_is_content_addressed_and_stored() {
    let storage = Storage::memory();
    let pdf = b"%PDF-test";

    let hash = storage
        .put_artifact("invoice", 3, pdf)
        .await
        .expect("put artifact");

    assert_eq!(hash, blake3::hash(pdf).to_hex().to_string());

    let location = ObjectPath::from(format!("artifacts/invoice/3/{hash}.pdf"));

    let stored = storage
        .objects
        .get(&location)
        .await
        .expect("artifact")
        .bytes()
        .await
        .expect("artifact bytes");

    assert_eq!(stored.as_ref(), pdf);
}

#[tokio::test]
async fn artifact_propagates_backend_error() {
    let objects: Arc<dyn ObjectStore> = Arc::new(FaultStore::new(Fault::ArtifactPut));

    let storage = Storage::s3(objects);

    let result = storage.put_artifact("invoice", 1, b"%PDF-test").await;

    assert!(matches!(result, Err(StorageError::Backend(_))));
}

// -----------------------------------------------------------------------------
// Paths
// -----------------------------------------------------------------------------

#[test]
fn manifest_path_has_expected_layout() {
    assert_eq!(
        manifest_path(&template("invoice"), 42).to_string(),
        "templates/invoice/42/manifest.json"
    );
}

#[test]
fn published_at_is_the_inverse_of_manifest_path() {
    for id in [
        template("invoice"),
        Id::Brand("acme".to_owned()),
        template("files"),
    ] {
        for version in [1, 42, Version::MAX] {
            assert_eq!(
                published_at(&manifest_path(&id, version)),
                Some((id.clone(), version))
            );
        }
    }
}

#[test]
fn published_at_rejects_every_other_path() {
    for path in [
        "artifacts/a/1/manifest.json",
        "templates/a/0/manifest.json",
        "templates/a/01/manifest.json",
        "templates/a/+1/manifest.json",
        "templates/a/4294967296/manifest.json",
        "templates/a/draft/manifest.json",
        "templates/a/1/main.typ",
        "templates/a.b/1/manifest.json",
        "templates/a/manifest.json",
        "templates/a/b/1/manifest.json",
    ] {
        assert_eq!(published_at(&ObjectPath::from(path)), None, "{path}");
    }
}

#[test]
fn is_bundle_file_recognizes_files_below_a_content_hash() {
    let content_hash = files(b"x").hash().to_string();

    for id in ["a", "files", "a.b", "a/b"] {
        let location = file_path(&template(id), &content_hash, "1/manifest.json");

        assert!(is_bundle_file(&location), "{location}");
    }

    for id in ["a", "files", "a/files"] {
        let location = manifest_path(&template(id), 1);

        assert!(!is_bundle_file(&location), "{location}");
    }
}
