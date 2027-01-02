//! The path a user actually walks: start the service, publish a template,
//! render against it.
//!
//! Covered here rather than in a unit test because the interesting failures
//! live between the parts -- a route that does not match the handler, a job
//! that never reaches a worker, a PDF that comes back as an error body.

use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{self, Child, Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use tempfile::TempDir;

const EXE: &str = env!("CARGO_BIN_EXE_document");

/// A port that stays free until the service binds it.
///
/// Not chosen by the operating system: it takes ports from the range it also
/// uses for outgoing connections, so a parallel test could occupy the port
/// before the service does. These ports lie below that range, and each is
/// handed out once, so a service can also stop and start again on its port. The
/// process id keeps concurrent test runs apart.
///
/// Checked by connecting, not by binding: a child process that a parallel test
/// spawns inherits every open descriptor until it executes its program. It
/// would keep a listener from this check open after it is closed here, and the
/// service would find its port in use.
fn free_port() -> u16 {
    const FIRST: u32 = 10_000;
    const COUNT: u32 = 20_000;
    static NEXT: AtomicU32 = AtomicU32::new(0);

    let start = process::id() % 200 * 100;

    (0..COUNT)
        .map(|_| FIRST + (start + NEXT.fetch_add(1, Ordering::Relaxed)) % COUNT)
        .filter_map(|port| u16::try_from(port).ok())
        .find(|port| TcpStream::connect(("127.0.0.1", *port)).is_err())
        .expect("no free port")
}

fn server_command_from(executable: &Path, port: u16) -> Command {
    let mut command = Command::new(executable);

    command
        .args(["serve", "--listen", &format!("127.0.0.1:{port}")])
        .env_remove("DOCUMENT_WORKERS")
        .env_remove("DOCUMENT_TOKEN")
        .env_remove("DOCUMENT_DATA_DIR")
        .env_remove("DOCUMENT_S3_BUCKET")
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    command
}

fn server_command(port: u16) -> Command {
    server_command_from(Path::new(EXE), port)
}

/// A private path to the document executable that a test may unlink and replace.
///
/// Hard-linked rather than copied: a copy is open for writing while it is
/// created, and a test that forks concurrently keeps that descriptor alive in
/// its child, so executing the copy fails with ETXTBSY. A hard link never opens
/// the file for writing. `CARGO_TARGET_TMPDIR` shares a filesystem with EXE.
fn private_executable() -> (TempDir, PathBuf) {
    let directory =
        tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("temporary executable directory");
    let executable = directory.path().join("document");

    fs::hard_link(EXE, &executable).expect("link document executable");

    (directory, executable)
}

fn wait_for_service(child: &mut Child, port: u16) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let health = format!("http://127.0.0.1:{port}/health");

    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("failed to inspect service process") {
            panic!("the service exited before becoming ready: {status}");
        }

        if reqwest::blocking::get(&health).is_ok_and(|response| response.status().is_success()) {
            return;
        }

        thread::sleep(Duration::from_millis(100));
    }

    panic!("the service did not become ready");
}

const RUSTFS_ACCESS_KEY: &str = "document-test";
const RUSTFS_SECRET_KEY: &str = "document-test-secret";
const RUSTFS_BUCKET: &str = "document-test";

struct RustFs {
    child: Child,
    endpoint: String,
    _data: TempDir,
}

impl RustFs {
    fn start() -> Option<Self> {
        if !command_available("rustfs") {
            eprintln!("skipping RustFS integration test: `rustfs` is not installed");
            return None;
        }

        assert!(
            command_available("curl"),
            "`curl` is required for the RustFS integration test"
        );

        let port = free_port();
        let data = tempfile::tempdir().expect("failed to create RustFS data directory");
        let endpoint = format!("http://127.0.0.1:{port}");

        let child = Command::new("rustfs")
            .arg(data.path())
            .env("RUSTFS_ADDRESS", format!("127.0.0.1:{port}"))
            .env("RUSTFS_ACCESS_KEY", RUSTFS_ACCESS_KEY)
            .env("RUSTFS_SECRET_KEY", RUSTFS_SECRET_KEY)
            .env("RUSTFS_CONSOLE_ENABLE", "false")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to start RustFS");

        let mut rustfs = Self {
            child,
            endpoint,
            _data: data,
        };

        rustfs.create_bucket(RUSTFS_BUCKET);

        Some(rustfs)
    }

    fn create_bucket(&mut self, bucket: &str) {
        let credentials = format!("{RUSTFS_ACCESS_KEY}:{RUSTFS_SECRET_KEY}");
        let url = format!("{}/{bucket}", self.endpoint);
        let deadline = Instant::now() + Duration::from_secs(30);

        while Instant::now() < deadline {
            if let Some(status) = self
                .child
                .try_wait()
                .expect("failed to inspect RustFS process")
            {
                panic!("RustFS exited before becoming ready: {status}");
            }

            let output = Command::new("curl")
                .arg("--silent")
                .arg("--show-error")
                .arg("--request")
                .arg("PUT")
                .arg("--aws-sigv4")
                .arg("aws:amz:us-east-1:s3")
                .arg("--user")
                .arg(&credentials)
                .arg("--header")
                .arg(
                    "X-Amz-Content-Sha256: \
                 e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                )
                .arg("--write-out")
                .arg("\n%{http_code}")
                .arg(&url)
                .output()
                .expect("failed to execute curl");

            // RustFS has not opened the listener yet.
            if !output.status.success() {
                thread::sleep(Duration::from_millis(100));
                continue;
            }

            let stdout = String::from_utf8_lossy(&output.stdout);
            let (body, status) = stdout
                .rsplit_once('\n')
                .expect("curl output did not contain HTTP status");

            match status {
                "200" => return,

                // Listener is up, but the storage layer is still initializing.
                "503" => {
                    thread::sleep(Duration::from_millis(100));
                }

                _ => {
                    panic!("failed to create RustFS test bucket: HTTP {status}\n{body}");
                }
            }
        }

        panic!("RustFS did not become ready within 30 seconds");
    }
}

impl Drop for RustFs {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn command_available(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

/// A running service, stopped when the test ends.
///
/// Every instance gets its own data directory. Server integration tests run in
/// parallel, and sharing the default store would make template versions depend
/// on test execution order.
///
/// Killed on drop rather than at the end of the test body, so a failing
/// assertion does not leave a process holding a port.
struct Service {
    child: Child,
    port: u16,
    data: TempDir,
}

impl Service {
    fn start() -> Self {
        Self::with_env(&[])
    }

    fn with_env(env: &[(&str, &str)]) -> Self {
        let port = free_port();
        let data = tempfile::tempdir().expect("failed to create server data directory");

        let mut command = server_command(port);

        command.env("DOCUMENT_DATA_DIR", data.path());

        for (key, value) in env {
            command.env(key, value);
        }

        let child = command.spawn().expect("failed to start the service");

        let mut service = Self { child, port, data };

        service.wait_until_ready();
        service
    }

    fn wait_until_ready(&mut self) {
        wait_for_service(&mut self.child, self.port);
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn stop(&mut self) {
        #[cfg(unix)]
        {
            use nix::{
                sys::signal::{Signal, kill},
                unistd::Pid,
            };

            let _ = kill(
                Pid::from_raw(self.child.id().cast_signed()),
                Signal::SIGTERM,
            );
        }

        #[cfg(not(unix))]
        {
            let _ = self.child.kill();
        }

        let _ = self.child.wait();
    }

    /// Starts again on the same port and data directory, without extra
    /// environment variables.
    fn restart(&mut self) {
        self.stop();

        self.child = server_command(self.port)
            .env("DOCUMENT_DATA_DIR", self.data.path())
            .spawn()
            .expect("failed to restart the service");

        self.wait_until_ready();
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(command: &mut Command) -> Output {
    command.output().expect("failed to run document")
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "command failed\n\nstdout:\n{}\n\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn initialized_template(name: &str) -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("failed to create template directory");
    let directory = temp.path().join(name);

    let output = run(Command::new(EXE)
        .env_remove("DOCUMENT_TOKEN")
        .args(["template", "init"])
        .arg(&directory));

    assert_success(&output);

    (temp, directory)
}

/// Publish through the CLI rather than assembling multipart here.
///
/// That is how a user performs the operation, so an E2E test puts both sides of
/// the contract on trial at once: CLI multipart generation and server parsing.
fn publish(service: &Service, template_id: &str, directory: &Path, token: Option<&str>) -> Output {
    let mut command = Command::new(EXE);

    command
        .env_remove("DOCUMENT_TOKEN")
        .args(["template", "publish", template_id])
        .arg(directory)
        .args(["--server", &service.base()]);

    if let Some(token) = token {
        command.env("DOCUMENT_TOKEN", token);
    }

    run(&mut command)
}

fn publish_example(service: &Service, template_id: &str) -> (TempDir, PathBuf) {
    let (temp, directory) = initialized_template(template_id);

    let output = publish(service, template_id, &directory, None);
    assert_success(&output);

    (temp, directory)
}

/// The invoice template straight from the repository.
///
/// No temporary copy: publishing only reads, and the point is that the template
/// shipped in the repository is the one that gets exercised.
fn invoice_directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/templates/invoice")
}

/// Runs `document template publish` with additional arguments.
fn publish_with(service: &Service, template_id: &str, directory: &Path, args: &[&str]) -> Output {
    run(Command::new(EXE)
        .env_remove("DOCUMENT_TOKEN")
        .args(["template", "publish", template_id])
        .arg(directory)
        .args(["--server", &service.base()])
        .args(args))
}

/// Publishes a template straight to the server, validated with `request`. The
/// CLI checks the same rules before it sends.
fn publish_files(
    service: &Service,
    template_id: &str,
    entrypoint: &str,
    request: &serde_json::Value,
    files: &[(&str, &str)],
) -> reqwest::blocking::Response {
    let mut data = request.clone();
    let brand = data
        .as_object_mut()
        .expect("the request is not an object")
        .remove("brand");

    let mut form = reqwest::blocking::multipart::Form::new()
        .text("entrypoint", entrypoint.to_owned())
        .text("data", data.to_string());

    if let Some(brand) = brand {
        form = form.text("brand", brand.to_string());
    }

    for (name, content) in files {
        form = form.part("file", file_part(name, content));
    }

    post_multipart(service, &format!("/templates/{template_id}"), form)
}

/// Publishes the sample brand as `acme` and the invoice template validated with
/// it.
fn publish_invoice(service: &Service, template_id: &str) -> TempDir {
    let brand = publish_sample_brand(service, "acme");

    assert_success(&publish_with(
        service,
        template_id,
        &invoice_directory(),
        &["--brand", "acme@1"],
    ));

    brand
}

/// The data the invoice template ships for local work: whatever renders in an
/// editor has to render on the server too.
fn invoice_request() -> serde_json::Value {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/templates/invoice/example/data.json"
    )))
    .expect("the example data must be json")
}

fn branded_invoice_request(brand_id: &str, version: u32) -> serde_json::Value {
    let mut request = invoice_request();
    request["brand"] = serde_json::json!({ "id": brand_id, "version": version });
    request
}

/// Renders version 1 of a template.
fn render(
    service: &Service,
    template_id: &str,
    request: &serde_json::Value,
) -> reqwest::blocking::Response {
    reqwest::blocking::Client::new()
        .post(format!(
            "{}/templates/{template_id}/1/render",
            service.base()
        ))
        .json(request)
        .send()
        .expect("the render request failed")
}

/// The text of the first page and the attached XML.
///
/// A reader finds the XML only under its exact name and by its relationship, so
/// the properties of the attachment are checked too.
fn page_and_xml(response: reqwest::blocking::Response) -> (String, String) {
    assert_eq!(response.status(), 200);

    let pdf = lopdf::Document::load_mem(&response.bytes().expect("no body"))
        .expect("the response is not a pdf");
    let page = pdf.extract_text(&[1]).expect("failed to extract text");

    let specifications: Vec<_> = pdf
        .objects
        .values()
        .filter_map(|object| object.as_dict().ok())
        .filter(|dictionary| dictionary.has_type(b"Filespec"))
        .collect();

    let [specification] = specifications[..] else {
        panic!("expected one attachment, found {}", specifications.len());
    };

    for (key, expected) in [
        (&b"F"[..], &b"factur-x.xml"[..]),
        (b"Desc", b"Factur-X invoice data"),
    ] {
        let value = specification.get(key).and_then(lopdf::Object::as_str);
        assert_eq!(value.expect("a property is missing"), expected);
    }

    assert_eq!(
        specification
            .get(b"AFRelationship")
            .and_then(lopdf::Object::as_name)
            .expect("the attachment has no relationship"),
        b"Alternative"
    );

    let stream = pdf
        .objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .find(|stream| stream.dict.has_type(b"EmbeddedFile"))
        .expect("the pdf has no attachment");

    assert_eq!(
        stream
            .dict
            .get(b"Subtype")
            .and_then(lopdf::Object::as_name)
            .expect("the attachment has no mime type"),
        b"text/xml"
    );

    let attachment = stream
        .decompressed_content()
        .expect("failed to decompress the attachment");

    (
        page,
        String::from_utf8(attachment).expect("the xml is not utf-8"),
    )
}

/// Publishes `source` as an invoice template of the user's own, validated with a
/// complete invoice.
fn publish_own_invoice(service: &Service, source: &str) -> reqwest::blocking::Response {
    let _brand = publish_sample_brand(service, "acme");

    publish_files(
        service,
        "own",
        "src/main.typ",
        &branded_invoice_request("acme", 1),
        &[
            ("src/main.typ", source),
            (
                "src/template.json",
                r#"{"brand":"../../brand","profile":"basic","type":"invoice"}"#,
            ),
        ],
    )
}

/// Runs a `document brand` command against the service.
fn brand(service: &Service, args: &[&str]) -> Output {
    run(Command::new(EXE)
        .env_remove("DOCUMENT_TOKEN")
        .arg("brand")
        .args(args)
        .args(["--server", &service.base()]))
}

/// Publishes the sample brand through the CLI and returns its directory.
fn publish_sample_brand(service: &Service, brand_id: &str) -> TempDir {
    let directory = tempfile::tempdir().expect("failed to create brand directory");

    assert_success(&run(Command::new(EXE)
        .args(["brand", "init"])
        .arg(directory.path())));
    assert_success(&brand(
        service,
        &["publish", brand_id, path_str(directory.path())],
    ));

    directory
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("temporary path is not valid utf-8")
}

fn get_json(service: &Service, path: &str) -> serde_json::Value {
    reqwest::blocking::get(format!("{}{path}", service.base()))
        .expect("the request failed")
        .json()
        .expect("the response is not JSON")
}

/// Multipart straight to the server, bypassing the CLI.
///
/// The CLI validates locally before it sends, so the server's own rejection
/// paths are only reachable from here.
fn post_multipart(
    service: &Service,
    path: &str,
    form: reqwest::blocking::multipart::Form,
) -> reqwest::blocking::Response {
    reqwest::blocking::Client::new()
        .post(format!("{}{path}", service.base()))
        .multipart(form)
        .send()
        .expect("the request failed")
}

fn file_part(name: &str, content: &str) -> reqwest::blocking::multipart::Part {
    reqwest::blocking::multipart::Part::text(content.to_owned()).file_name(name.to_owned())
}

fn binary_file_part(name: &str, content: Vec<u8>) -> reqwest::blocking::multipart::Part {
    reqwest::blocking::multipart::Part::bytes(content).file_name(name.to_owned())
}

const TRIVIAL: &str = "= Fine";

/// What `document brand init` writes as `identity.json`.
const SAMPLE_IDENTITY: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/brand/identity.json"
));

// -----------------------------------------------------------------------------
// Lifecycle and probes
// -----------------------------------------------------------------------------

#[test]
fn starts_and_becomes_healthy() {
    let service = Service::start();

    let response = reqwest::blocking::get(format!("{}/health", service.base()))
        .expect("health request failed");

    assert!(response.status().is_success());
}

#[test]
fn health_is_available_without_authentication() {
    let service = Service::with_env(&[("DOCUMENT_TOKEN", "secret")]);

    let response = reqwest::blocking::get(format!("{}/health", service.base()))
        .expect("health request failed");

    assert!(
        response.status().is_success(),
        "health probes must remain public"
    );
}

// -----------------------------------------------------------------------------
// Authentication
// -----------------------------------------------------------------------------

/// With a token set, an unauthenticated call has to be turned away -- and the
/// probes have to stay open, or an orchestrator cannot tell a live process from
/// a dead one.
#[test]
fn a_token_closes_the_api_but_not_the_probes() {
    let service = Service::with_env(&[("DOCUMENT_TOKEN", "secret")]);
    let client = reqwest::blocking::Client::new();

    let unauthorized = client
        .get(format!("{}/templates", service.base()))
        .send()
        .expect("the request failed");

    assert_eq!(unauthorized.status(), 401);

    let brands = client
        .get(format!("{}/brands", service.base()))
        .send()
        .expect("the request failed");

    assert_eq!(brands.status(), 401);

    let wrong = client
        .get(format!("{}/templates", service.base()))
        .bearer_auth("wrong")
        .send()
        .expect("the request failed");

    assert_eq!(wrong.status(), 401);

    let authorized = client
        .get(format!("{}/templates", service.base()))
        .bearer_auth("secret")
        .send()
        .expect("the request failed");

    assert!(authorized.status().is_success());

    let health = client
        .get(format!("{}/health", service.base()))
        .send()
        .expect("the request failed");

    assert!(health.status().is_success(), "probes must stay open");
}

#[test]
fn cli_can_publish_to_an_authenticated_server() {
    let service = Service::with_env(&[("DOCUMENT_TOKEN", "secret")]);
    let (_temp, directory) = initialized_template("authenticated");

    let unauthorized = publish(&service, "authenticated", &directory, None);

    assert!(
        !unauthorized.status.success(),
        "publishing without the configured token must fail"
    );

    let authorized = publish(&service, "authenticated", &directory, Some("secret"));

    assert_success(&authorized);
}

// -----------------------------------------------------------------------------
// Publishing
// -----------------------------------------------------------------------------

#[test]
fn publishes_a_template() {
    let service = Service::start();
    let (_temp, directory) = initialized_template("example");

    let output = publish(&service, "example", &directory, None);

    assert_success(&output);

    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(stdout.contains("PUBLISHED"));
    assert!(stdout.contains("example v1"));
}

#[test]
fn invalid_template_is_rejected_at_publish() {
    let service = Service::start();
    let (_temp, directory) = initialized_template("broken");

    fs::remove_file(directory.join("main.typ")).expect("failed to remove entrypoint");

    let output = publish(&service, "broken", &directory, None);

    assert!(
        !output.status.success(),
        "a template without its entrypoint must not publish"
    );
}

#[test]
fn malformed_example_data_is_rejected_at_publish() {
    let service = Service::start();
    let (_temp, directory) = initialized_template("broken-json");

    fs::write(
        directory.join("example/data.json"),
        b"{ definitely not json",
    )
    .expect("failed to corrupt example data");

    let output = publish(&service, "broken-json", &directory, None);

    assert!(
        !output.status.success(),
        "malformed example data must not publish"
    );
}

// -----------------------------------------------------------------------------
// Brands
// -----------------------------------------------------------------------------

#[test]
fn brands_are_listed_with_the_hash_the_cli_prints() {
    let service = Service::start();
    let directory = publish_sample_brand(&service, "acme");
    let _other = publish_sample_brand(&service, "other");

    let hash = run(Command::new(EXE)
        .args(["brand", "hash"])
        .arg(directory.path()));
    assert_success(&hash);
    let hash = String::from_utf8_lossy(&hash.stdout);

    let output = brand(&service, &["list"]);
    assert_success(&output);
    let listed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("brand list is not valid JSON");

    assert_eq!(listed.as_array().map(Vec::len), Some(2));

    for (index, id) in ["acme", "other"].into_iter().enumerate() {
        assert_eq!(listed[index]["brand_id"], id);
        assert_eq!(listed[index]["versions"][0]["version"], 1);
        assert_eq!(listed[index]["versions"][0]["content_hash"], hash.trim());
    }

    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

#[test]
fn a_brand_survives_a_restart() {
    let mut service = Service::start();
    let _directory = publish_sample_brand(&service, "acme");

    service.restart();

    let output = brand(&service, &["get", "acme", "1"]);
    assert_success(&output);
    let manifest: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("brand manifest is not valid JSON");

    assert_eq!(manifest["brand_id"], "acme");
    assert_eq!(manifest["version"], 1);
    assert!(manifest.get("entrypoint").is_none());
}

#[test]
fn an_unknown_brand_version_is_not_found() {
    let service = Service::start();

    let response = reqwest::blocking::get(format!("{}/brands/acme/1", service.base()))
        .expect("the request failed");

    assert_eq!(response.status(), 404);
    assert!(
        response
            .text()
            .expect("no body")
            .contains("brand `acme` version 1 not found")
    );
}

#[test]
fn an_invalid_brand_is_rejected() {
    let service = Service::start();

    for (parts, problem) in [
        (
            vec![("identity.json", SAMPLE_IDENTITY)],
            "`logo.svg`: file is missing",
        ),
        (
            vec![("identity.json", "{}"), ("logo.svg", "<svg/>")],
            "`identity.json`: ",
        ),
        (
            vec![
                ("identity.json", r#"{"seller":{}}"#),
                ("logo.svg", "<svg/>"),
            ],
            "`identity.json`: unknown field `seller`",
        ),
        (
            vec![("issuer.json", SAMPLE_IDENTITY), ("logo.svg", "<svg/>")],
            "`identity.json`: file is missing",
        ),
        (
            vec![
                ("identity.json", SAMPLE_IDENTITY),
                ("logo.svg", "<svg/>"),
                ("font.ttf", ""),
            ],
            "`font.ttf`: a brand contains only the files",
        ),
    ] {
        let mut form = reqwest::blocking::multipart::Form::new();

        for (name, content) in parts {
            form = form.part("file", file_part(name, content));
        }

        let response = post_multipart(&service, "/brands/acme", form);
        assert_eq!(response.status(), 422);

        let body: serde_json::Value = response.json().expect("the response is not JSON");
        assert_eq!(body["accepted"], false);

        let error = body["errors"][0].as_str().expect("no error message");
        assert!(error.contains(problem), "unexpected error: {error}");
    }

    assert_eq!(get_json(&service, "/brands"), serde_json::json!([]));
}

/// Decoding an uploaded image is work a caller could make expensive, so only
/// the CLI does it.
#[test]
fn a_logo_is_stored_without_decoding_it() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .part("file", file_part("identity.json", SAMPLE_IDENTITY))
        .part("file", file_part("logo.svg", "not an image"));

    assert_eq!(post_multipart(&service, "/brands/acme", form).status(), 201);
}

// -----------------------------------------------------------------------------
// Rendering with a brand
// -----------------------------------------------------------------------------

#[test]
fn one_invoice_template_renders_with_two_brands() {
    const FIRST: &str = "Example Company Ltd";
    const SECOND: &str = "Another Company Ltd";
    const NUMBER: &str = "2026-0815";

    let service = Service::start();
    let directory = publish_invoice(&service, "invoice");

    fs::write(
        directory.path().join("identity.json"),
        SAMPLE_IDENTITY.replace(FIRST, SECOND),
    )
    .expect("failed to write identity");
    assert_success(&brand(
        &service,
        &["publish", "other", path_str(directory.path())],
    ));

    for (brand_id, selected, not_selected) in [("acme", FIRST, SECOND), ("other", SECOND, FIRST)] {
        // Not the number of the example, which must not show in a render.
        let mut request = branded_invoice_request(brand_id, 1);
        request["number"] = NUMBER.into();
        let (page, xml) = page_and_xml(render(&service, "invoice", &request));

        for content in [page, xml] {
            assert!(content.contains(NUMBER), "no `{NUMBER}` in:\n{content}");
            assert!(content.contains(selected), "no `{selected}` in:\n{content}");
            assert!(
                !content.contains(not_selected),
                "`{not_selected}` in:\n{content}"
            );
        }
    }
}

/// Both templates name the brand on disk by another path, and both take the
/// published version.
#[test]
fn templates_at_two_depths_share_one_published_brand() {
    let service = Service::start();
    let documents = tempfile::tempdir().expect("failed to create documents directory");
    let local = documents.path().join("documents/brand");

    assert_success(&run(Command::new(EXE).args(["brand", "init"]).arg(&local)));
    assert_success(&brand(&service, &["publish", "acme", path_str(&local)]));

    let [near, far] = [
        ("near", "documents/invoice"),
        ("far", "documents/sales/invoice"),
    ]
    .map(|(id, path)| {
        let directory = documents.path().join(path);

        assert_success(&run(Command::new(EXE)
            .args(["template", "init", "--template", "invoice"])
            .arg(&directory)
            .arg("--brand")
            .arg(&local)));
        assert_success(&publish_with(
            &service,
            id,
            &directory,
            &["--brand", "acme@1"],
        ));

        let manifest = get_json(&service, &format!("/templates/{id}/1"));
        let files = manifest["files"].as_object().expect("no files");

        assert_eq!(manifest["entrypoint"], "main.typ");
        assert_eq!(
            files.keys().collect::<Vec<_>>(),
            [
                "format.typ",
                "lang/de.json",
                "lang/en.json",
                "layout.typ",
                "main.typ",
                "template.json"
            ]
        );

        page_and_xml(render(&service, id, &branded_invoice_request("acme", 1)))
    });

    assert_eq!(near, far);
}

/// The brand is not tied to invoices. The template prints the source of the
/// logo, because the drawn image carries no text to look for.
#[test]
fn a_letter_shows_the_selected_identity_and_logo() {
    const NAME: &str = "Another Company Ltd";
    const LOGO: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" id="SelectedLogo" width="9" height="9"><rect width="9" height="9"/></svg>"#;

    let service = Service::start();
    let directory = publish_sample_brand(&service, "acme");

    fs::write(
        directory.path().join("identity.json"),
        SAMPLE_IDENTITY.replace("Example Company Ltd", NAME),
    )
    .expect("failed to write identity");
    fs::write(directory.path().join("logo.svg"), LOGO).expect("failed to write logo");
    assert_success(&brand(
        &service,
        &["publish", "other", path_str(directory.path())],
    ));

    let response = publish_files(
        &service,
        "letter",
        "main.typ",
        &serde_json::json!({ "brand": { "id": "acme", "version": 1 } }),
        &[
            (
                "main.typ",
                r#"#json("../../brand/identity.json").business.name

#image("../../brand/logo.svg")

#read("../../brand/logo.svg")"#,
            ),
            ("template.json", r#"{"brand":"../../brand"}"#),
        ],
    );
    assert_eq!(response.status(), 201);

    for (brand_id, is_other) in [("acme", false), ("other", true)] {
        let request = serde_json::json!({
            "brand": { "id": brand_id, "version": 1 },
        });
        let response = render(&service, "letter", &request);
        assert_eq!(response.status(), 200);

        let page = lopdf::Document::load_mem(&response.bytes().expect("no body"))
            .expect("the response is not a pdf")
            .extract_text(&[1])
            .expect("failed to extract text");

        for selected in [NAME, "SelectedLogo"] {
            assert_eq!(page.contains(selected), is_other, "{selected} in:\n{page}");
        }
    }
}

#[test]
fn a_template_with_a_brand_needs_one_in_the_request() {
    let service = Service::start();
    let _brand = publish_invoice(&service, "invoice");

    let response = render(&service, "invoice", &invoice_request());

    assert_eq!(response.status(), 422);
    assert!(
        response
            .text()
            .expect("no body")
            .contains("the template needs a brand: select one with `brand` in the request")
    );
}

#[test]
fn a_template_without_a_brand_ignores_the_one_in_the_request() {
    let service = Service::start();
    let (_temp, _directory) = publish_example(&service, "example");

    let response = render(
        &service,
        "example",
        &serde_json::json!({
            "title": "Hello",
            "message": "No brand.",
            "brand": { "id": "nobody", "version": 1 },
        }),
    );

    assert_eq!(response.status(), 200);
}

#[test]
fn invalid_settings_are_refused_at_publish() {
    const LANGUAGES: &str = "`languages` must list one or more distinct languages";
    const MISPLACED: &str = "`brand` in `template.json` must lead";

    let service = Service::start();
    let _brand = publish_sample_brand(&service, "acme");

    for (settings, additional, problem) in [
        (r#"{"brand":"/brand"}"#, "a.typ", MISPLACED),
        (r#"{"brand":"brand"}"#, "a.typ", MISPLACED),
        (
            r#"{"brands":"../../brand"}"#,
            "a.typ",
            "unknown field `brands`",
        ),
        (
            r#"{"brand":"../../brand","profile":"basic","type":"letter"}"#,
            "a.typ",
            "unknown variant `letter`, expected `invoice`",
        ),
        (
            r#"{"brand":"../../brand","profile":"extended","type":"invoice"}"#,
            "a.typ",
            "unknown variant `extended`, expected one of `minimum`, `basic`, `en16931`",
        ),
        (
            r#"{"brand":"../../brand","type":"invoice"}"#,
            "a.typ",
            "`type` needs `profile`",
        ),
        (
            r#"{"profile":"basic","type":"invoice"}"#,
            "a.typ",
            "`type` needs `brand`",
        ),
        (
            r#"{"brand":"../../brand","profile":"basic"}"#,
            "a.typ",
            "`profile` needs `type`",
        ),
        (
            r#"{"languages":"de"}"#,
            "a.typ",
            "invalid type: string \"de\", expected a sequence",
        ),
        (r#"{"languages":[]}"#, "a.typ", LANGUAGES),
        (r#"{"languages":["de","de"]}"#, "a.typ", LANGUAGES),
        (r#"{"languages":["DE"]}"#, "a.typ", LANGUAGES),
        (r#"{"languages":["deu"]}"#, "a.typ", LANGUAGES),
        (
            r#"{"brand":"../../brand"}"#,
            "src/__data/request.json",
            "which is reserved for `document`",
        ),
    ] {
        let response = publish_files(
            &service,
            "invalid",
            "main.typ",
            &serde_json::json!({ "brand": { "id": "acme", "version": 1 } }),
            &[
                ("main.typ", TRIVIAL),
                ("template.json", settings),
                (additional, ""),
            ],
        );

        assert_eq!(response.status(), 422, "{settings}");

        let body: serde_json::Value = response.json().expect("the response is not JSON");
        let error = body["errors"][0].as_str().expect("no error message");

        assert_eq!(body["accepted"], false);
        assert!(error.contains(problem), "unexpected error: {error}");
    }

    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

#[test]
fn an_unknown_brand_is_rejected_by_name() {
    let service = Service::start();
    let _brand = publish_invoice(&service, "invoice");

    for (brand_id, version) in [("nobody", 1), ("acme", 2)] {
        let request = branded_invoice_request(brand_id, version);
        let response = render(&service, "invoice", &request);

        assert_eq!(response.status(), 422);
        assert!(
            response
                .text()
                .expect("no body")
                .contains(&format!("brand `{brand_id}` version {version} not found"))
        );
    }
}

#[test]
fn a_brand_that_cannot_be_read_is_an_internal_error() {
    let mut service = Service::start();
    let _brand = publish_invoice(&service, "invoice");

    // The validation has cached the brand, and a restart clears the cache.
    fs::remove_dir_all(service.data.path().join("brands/acme/files"))
        .expect("failed to remove brand files");
    service.restart();

    let response = render(&service, "invoice", &branded_invoice_request("acme", 1));

    assert_eq!(response.status(), 500);
}

#[test]
fn a_failed_validation_stores_no_version() {
    let service = Service::start();
    let _brand = publish_sample_brand(&service, "acme");

    let temp = tempfile::tempdir().expect("failed to create data directory");
    let invalid = temp.path().join("invalid.json");
    let mut request = invoice_request();
    request["currency"] = "EURO".into();
    request["issued"] = "30.07.2026".into();
    fs::write(&invalid, request.to_string()).expect("failed to write data");

    for (args, reasons) in [
        (&[][..], &["the template needs a brand"][..]),
        (
            &["--brand", "acme@2"],
            &["brand `acme` version 2 not found"],
        ),
        (
            &["--brand", "acme@1", "--data", path_str(&invalid)],
            &["`currency` is not an ISO 4217 code", "`issued`"],
        ),
    ] {
        let output = publish_with(&service, "invoice", &invoice_directory(), args);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(!output.status.success());

        for reason in reasons {
            assert!(stderr.contains(reason), "no `{reason}` in:\n{stderr}");
        }
    }

    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

#[test]
fn a_successful_validation_stores_neither_pdf_nor_brand() {
    let service = Service::start();
    let _brand = publish_invoice(&service, "invoice");

    let hash = run(Command::new(EXE)
        .args(["template", "hash"])
        .arg(invoice_directory()));
    assert_success(&hash);

    let manifest = get_json(&service, "/templates/invoice/1");
    let files = manifest["files"].as_object().expect("no files");

    assert_eq!(
        manifest["content_hash"],
        String::from_utf8_lossy(&hash.stdout).trim()
    );
    assert!(files.keys().all(|path| !path.starts_with("brand/")));
    assert!(!manifest.to_string().contains("acme"));
    assert!(!service.data.path().join("artifacts").exists());
}

// -----------------------------------------------------------------------------
// Data
// -----------------------------------------------------------------------------

#[test]
fn a_malformed_field_is_rejected_at_publish() {
    let service = Service::start();

    for (field, value, problem) in [
        ("data", "{ nope", "key must be a string"),
        ("data", "[]", "invalid type: sequence"),
        ("data", r#"{"archival":true}"#, "`archival` is reserved"),
        ("data", r#"{"brand":{}}"#, "`brand` is reserved"),
        ("data", r#"{"lang":"de"}"#, "`lang` is reserved"),
        ("archival", r#""yes""#, "invalid type: string"),
        ("archival", "null", "invalid type: null"),
        ("brand", r#"{"id":"acme"}"#, "missing field `version`"),
        ("brand", "null", "invalid type: null"),
    ] {
        let form = reqwest::blocking::multipart::Form::new()
            .text(field, value)
            .part("file", file_part("main.typ", TRIVIAL));
        let response = post_multipart(&service, "/templates/example", form);

        assert_eq!(response.status(), 400, "{field}: {value}");

        let body: serde_json::Value = response.json().expect("the response is not JSON");
        let error = body["errors"][0].as_str().expect("no error message");

        assert!(
            error.starts_with(&format!("field `{field}`: {problem}")),
            "{field}: {value}: {error}"
        );
    }

    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

/// The data of the render would take its place, so it would have no effect.
#[test]
fn example_data_among_the_files_is_rejected() {
    let service = Service::start();

    for path in ["/render", "/templates/example"] {
        let form = reqwest::blocking::multipart::Form::new()
            .text("data", "{}")
            .text("entrypoint", "src/main.typ")
            .part("file", file_part("src/main.typ", TRIVIAL))
            .part("file", file_part("src/example/data.json", "{}"));
        let response = post_multipart(&service, path, form);

        assert_eq!(response.status(), 400, "{path}");
        assert_eq!(
            response
                .json::<serde_json::Value>()
                .expect("the response is not JSON"),
            serde_json::json!({
                "errors": ["`src/example/data.json` is not part of a template: \
                            send the data in the field `data`"]
            }),
            "{path}"
        );
    }

    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

#[test]
fn a_file_that_cannot_be_part_of_a_template_is_rejected() {
    let service = Service::start();

    for path in ["/render", "/templates/example"] {
        for file in ["archive.zip", "photo.PNG", "assets/main.TYP", "LICENSE"] {
            let form = reqwest::blocking::multipart::Form::new()
                .text("data", "{}")
                .part("file", file_part("main.typ", TRIVIAL))
                .part("file", file_part(file, ""));
            let response = post_multipart(&service, path, form);

            assert_eq!(response.status(), 400, "{path}: {file}");
            assert_eq!(
                response
                    .json::<serde_json::Value>()
                    .expect("the response is not JSON"),
                serde_json::json!({
                    "errors": [format!(
                        "`{file}` is not part of a template: \
                         a file name must end in `.gif`, `.jpeg`, `.jpg`, `.json`, \
                         `.png`, `.svg`, `.typ` or `.webp`"
                    )]
                }),
                "{path}: {file}"
            );
        }
    }

    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

/// Two IDs, because publishing identical content under one ID returns the
/// existing manifest instead of writing a new one.
#[test]
fn only_the_files_of_the_template_are_published() {
    let service = Service::start();
    let temp = tempfile::tempdir().expect("failed to create template directory");
    let directory = temp.path();

    fs::write(
        directory.join("main.typ"),
        r#"#image("seal.svg")
#context [#measure(image("seal.svg")).width]"#,
    )
    .expect("failed to write template");
    fs::write(
        directory.join("seal.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"><rect width="48" height="48"/></svg>"#,
    )
    .expect("failed to write image");
    assert_success(&publish(&service, "without", directory, None));

    for name in [
        "notes.txt",
        "archive.zip",
        "photo.PNG",
        "LICENSE",
        "main.pdf",
    ] {
        fs::write(directory.join(name), "no part of the template").expect("failed to write file");
    }

    assert_success(&run(Command::new(EXE)
        .args(["template", "check"])
        .arg(directory)));
    assert_success(&publish(&service, "with", directory, None));

    let [without, with] =
        ["without", "with"].map(|id| get_json(&service, &format!("/templates/{id}/1")));

    for manifest in [&without, &with] {
        let files = manifest["files"].as_object().expect("no files");
        assert_eq!(files.keys().collect::<Vec<_>>(), ["main.typ", "seal.svg"]);
    }

    assert!(with["content_hash"].is_string());
    assert_eq!(with["content_hash"], without["content_hash"]);

    let response = render(&service, "with", &serde_json::json!({}));
    assert_eq!(response.status(), 200);

    let page = lopdf::Document::load_mem(&response.bytes().expect("no body"))
        .expect("the response is not a pdf")
        .extract_text(&[1])
        .expect("failed to extract text");
    assert!(page.contains("36pt"), "unexpected page: {page}");
}

/// Each image has its own width, which identifies it in the PDF.
#[test]
fn raster_images_are_published_and_rendered() {
    let service = Service::start();
    let temp = tempfile::tempdir().expect("failed to create template directory");
    let directory = temp.path();

    fs::write(
        directory.join("main.typ"),
        r#"#for ending in ("gif", "jpeg", "jpg", "png", "webp") { image("photo." + ending) }"#,
    )
    .expect("failed to write template");

    for (name, image) in [
        // 1 pixel wide
        (
            "photo.gif",
            "R0lGODlhAQACAIAAAAAAAP///ywAAAAAAQACAAACAgRRADs=",
        ),
        // 2 pixels wide
        (
            "photo.jpeg",
            "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQH/wAALCAACAAIBAREA/8QAJgABAAAAAAAAAAAAAAAAAAAAABABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQAAPwA//9k=",
        ),
        // 3 pixels wide
        (
            "photo.jpg",
            "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQH/wAALCAACAAMBAREA/8QAJgABAAAAAAAAAAAAAAAAAAAAABABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQAAPwA//9k=",
        ),
        // 4 pixels wide
        (
            "photo.png",
            "iVBORw0KGgoAAAANSUhEUgAAAAQAAAACAQAAAABX00DOAAAADElEQVR42mNgYGAAAAAEAAHI6uv5AAAAAElFTkSuQmCC",
        ),
        // 5 pixels wide
        ("photo.webp", "UklGRhYAAABXRUJQVlA4TAkAAAAvBEAAAIiI/gcA"),
    ] {
        let image = BASE64_STANDARD.decode(image).expect("invalid base64");
        fs::write(directory.join(name), image).expect("failed to write image");
    }

    assert_success(&publish(&service, "example", directory, None));

    let manifest = get_json(&service, "/templates/example/1");
    let files = manifest["files"].as_object().expect("no files");
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        [
            "main.typ",
            "photo.gif",
            "photo.jpeg",
            "photo.jpg",
            "photo.png",
            "photo.webp",
        ]
    );

    let response = render(&service, "example", &serde_json::json!({}));
    assert_eq!(response.status(), 200);

    let pdf = lopdf::Document::load_mem(&response.bytes().expect("no body"))
        .expect("the response is not a pdf");
    let widths: BTreeSet<_> = pdf
        .objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .filter(|stream| {
            stream
                .dict
                .get(b"Subtype")
                .and_then(lopdf::Object::as_name)
                .is_ok_and(|subtype| subtype == b"Image")
        })
        .map(|stream| {
            stream
                .dict
                .get(b"Width")
                .and_then(lopdf::Object::as_i64)
                .expect("the image has no width")
        })
        .collect();

    assert_eq!(widths, BTreeSet::from([1, 2, 3, 4, 5]));
}

#[test]
fn a_left_out_file_is_reported_as_missing() {
    let service = Service::start();
    let temp = tempfile::tempdir().expect("failed to create template directory");

    fs::write(temp.path().join("main.typ"), r#"#read("notes.txt")"#)
        .expect("failed to write template");
    fs::write(temp.path().join("notes.txt"), "Notes").expect("failed to write notes");

    let check = run(Command::new(EXE)
        .args(["template", "check"])
        .arg(temp.path()));

    for output in [check, publish(&service, "example", temp.path(), None)] {
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(!output.status.success());
        assert!(
            stderr.contains("file not found (searched at notes.txt)"),
            "unexpected error: {stderr}"
        );
    }

    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

#[test]
fn built_in_templates_are_published_with_exactly_their_files() {
    let service = Service::start();
    let temp = tempfile::tempdir().expect("failed to create template directory");
    let brand_directory = temp.path().join("brand");

    assert_success(&run(Command::new(EXE)
        .args(["brand", "init"])
        .arg(&brand_directory)));
    assert_success(&brand(
        &service,
        &["publish", "acme", path_str(&brand_directory)],
    ));

    for (name, publish_args, expected) in [
        ("minimal", &[][..], &["main.typ"][..]),
        (
            "invoice",
            &["--brand", "acme@1"],
            &[
                "format.typ",
                "lang/de.json",
                "lang/en.json",
                "layout.typ",
                "main.typ",
                "template.json",
            ],
        ),
    ] {
        let directory = temp.path().join(name);
        let mut init = Command::new(EXE);
        init.args(["template", "init"])
            .arg(&directory)
            .args(["--template", name, "--compile"]);

        if name == "invoice" {
            init.arg("--brand").arg(&brand_directory);
        }

        assert_success(&run(&mut init));
        assert_success(&publish_with(&service, name, &directory, publish_args));

        let manifest = get_json(&service, &format!("/templates/{name}/1"));
        let files = manifest["files"].as_object().expect("no files");
        assert_eq!(files.keys().collect::<Vec<_>>(), expected, "{name}");
    }
}

/// Two IDs, because publishing identical content under one ID returns the
/// existing manifest instead of writing a new one.
#[test]
fn example_data_is_no_part_of_the_published_template() {
    let service = Service::start();
    let temp = tempfile::tempdir().expect("failed to create template directory");
    let example = temp.path().join("example");

    fs::write(temp.path().join("main.typ"), TRIVIAL).expect("failed to write template");
    fs::create_dir(&example).expect("failed to create example directory");
    fs::write(example.join("data.json"), r#"{"title":"Example"}"#)
        .expect("failed to write example data");
    assert_success(&publish(&service, "with", temp.path(), None));

    fs::remove_dir_all(&example).expect("failed to remove example directory");
    assert_success(&publish(&service, "without", temp.path(), None));

    let [with, without] =
        ["with", "without"].map(|id| get_json(&service, &format!("/templates/{id}/1")));

    for manifest in [&with, &without] {
        let files = manifest["files"].as_object().expect("no files");
        assert_eq!(files.keys().collect::<Vec<_>>(), ["main.typ"]);
    }

    assert!(with["content_hash"].is_string());
    assert_eq!(with["content_hash"], without["content_hash"]);

    let response = render(&service, "without", &serde_json::json!({}));
    assert_eq!(response.status(), 200);
}

#[test]
fn missing_data_is_validated_as_an_empty_object() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new().part(
        "file",
        file_part("main.typ", r#"#assert.eq(json("example/data.json"), (:))"#),
    );

    assert_eq!(
        post_multipart(&service, "/templates/example", form).status(),
        201
    );
}

#[test]
fn an_invoice_template_without_data_is_rejected() {
    let service = Service::start();
    let _brand = publish_sample_brand(&service, "acme");

    let form = reqwest::blocking::multipart::Form::new()
        .text("brand", r#"{"id":"acme","version":1}"#)
        .part("file", file_part("main.typ", TRIVIAL))
        .part(
            "file",
            file_part(
                "template.json",
                r#"{"brand":"../../brand","profile":"basic","type":"invoice"}"#,
            ),
        );
    let response = post_multipart(&service, "/templates/invoice", form);

    assert_eq!(response.status(), 422);

    let body = response.text().expect("no body");
    assert!(body.contains("missing field"), "unexpected error: {body}");
    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

#[test]
fn reserved_names_do_not_reach_the_template() {
    let service = Service::start();
    let data = serde_json::json!({ "title": "Hello" });

    let response = publish_files(
        &service,
        "example",
        "main.typ",
        &data,
        &[(
            "main.typ",
            r#"#assert.eq(json("example/data.json"), (title: "Hello"))"#,
        )],
    );
    assert_eq!(response.status(), 201);

    let response = render(
        &service,
        "example",
        &serde_json::json!({
            "archival": true,
            "brand": { "id": "acme", "version": 1 },
            "lang": null,
            "title": "Hello",
        }),
    );
    assert_eq!(response.status(), 200);
}

// -----------------------------------------------------------------------------
// Language
// -----------------------------------------------------------------------------

#[test]
fn the_invoice_renders_in_the_language_of_the_request() {
    let service = Service::start();
    let _brand = publish_invoice(&service, "invoice");

    let [default, german, english] = [None, Some("de"), Some("en")].map(|lang| {
        let mut request = branded_invoice_request("acme", 1);

        if let Some(lang) = lang {
            request["lang"] = lang.into();
        }

        page_and_xml(render(&service, "invoice", &request))
    });

    for (page, _) in [&default, &german] {
        assert!(page.contains("Rechnung"), "page text:\n{page}");
        assert!(!page.contains("Invoice"), "page text:\n{page}");
    }

    assert!(english.0.contains("Invoice"), "page text:\n{}", english.0);
    assert!(!english.0.contains("Rechnung"), "page text:\n{}", english.0);

    assert_eq!(default.1, german.1);
    assert_eq!(default.1, english.1);
}

#[test]
fn a_language_the_template_does_not_offer_is_rejected() {
    let service = Service::start();
    let _brand = publish_invoice(&service, "invoice");
    let (_temp, _directory) = publish_example(&service, "minimal");

    let mut invoice = branded_invoice_request("acme", 1);
    invoice["lang"] = "fr".into();
    // The language is checked before the brand is looked up.
    let mut stale_brand = invoice.clone();
    stale_brand["brand"]["version"] = 99.into();
    let minimal = serde_json::json!({ "title": "Hello", "message": "Hello", "lang": "de" });

    for (template_id, request, problem) in [
        (
            "invoice",
            invoice,
            "the template does not offer `fr`, only `de`, `en`",
        ),
        (
            "invoice",
            stale_brand,
            "the template does not offer `fr`, only `de`, `en`",
        ),
        (
            "minimal",
            minimal,
            "the template does not offer `de`: it states no `languages` in `template.json`",
        ),
    ] {
        let response = render(&service, template_id, &request);
        assert_eq!(response.status(), 422, "{template_id}");

        let body: serde_json::Value = response.json().expect("the response is not JSON");
        assert_eq!(body, serde_json::json!({ "errors": [problem] }));
    }
}

#[test]
fn a_template_that_fails_in_one_language_is_not_stored() {
    let service = Service::start();

    for languages in [r#"["en","de"]"#, r#"["de","en"]"#] {
        let response = publish_files(
            &service,
            "letter",
            "main.typ",
            &serde_json::json!({}),
            &[
                (
                    "main.typ",
                    r#"#assert(sys.inputs.lang != "en", message: "no English")"#,
                ),
                ("template.json", &format!(r#"{{"languages":{languages}}}"#)),
            ],
        );
        assert_eq!(response.status(), 422, "{languages}");

        let body: serde_json::Value = response.json().expect("the response is not JSON");
        let error = body["errors"][0].as_str().expect("no error message");

        assert!(
            error.starts_with("`en`: ") && error.contains("no English"),
            "{languages}: {error}"
        );
    }

    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

// -----------------------------------------------------------------------------
// Invalid IDs
// -----------------------------------------------------------------------------

#[test]
fn publishing_under_an_invalid_id_stores_nothing() {
    let service = Service::start();
    let too_long = "a".repeat(65);

    let assert_refused = |response: reqwest::blocking::Response| {
        let url = response.url().to_string();
        assert_eq!(response.status(), 400, "{url}");
        assert_eq!(
            response
                .json::<serde_json::Value>()
                .expect("the response is not JSON"),
            serde_json::json!({
                "errors": ["an ID consists of 1 to 64 ASCII letters, digits, `-` and `_`"]
            }),
            "{url}"
        );
    };

    for id in ["a%2Fb", "a%2F", "a.b", "a%20b", &too_long] {
        // The ID is checked first, so a template that does not compile gets the
        // same answer.
        for source in [TRIVIAL, "#definitely-does-not-exist()"] {
            assert_refused(publish_files(
                &service,
                id,
                "main.typ",
                &serde_json::json!({}),
                &[("main.typ", source)],
            ));
        }

        let form = reqwest::blocking::multipart::Form::new()
            .part("file", file_part("identity.json", SAMPLE_IDENTITY))
            .part("file", file_part("logo.svg", "<svg/>"));
        assert_refused(post_multipart(&service, &format!("/brands/{id}"), form));
    }

    let stored = fs::read_dir(service.data.path())
        .expect("failed to read server data directory")
        .count();
    assert_eq!(stored, 0);
}

#[test]
fn an_invalid_id_answers_like_an_unknown_one() {
    let service = Service::start();

    let _brand = publish_invoice(&service, "invoice");
    let request = serde_json::json!({});

    for (encoded, id) in [("unknown", "unknown"), ("a.b", "a.b"), ("a%2Fb", "a/b")] {
        let rendered = render(&service, encoded, &request);
        let manifest = reqwest::blocking::get(format!("{}/templates/{encoded}/1", service.base()))
            .expect("the request failed");
        let brand_manifest =
            reqwest::blocking::get(format!("{}/brands/{encoded}/1", service.base()))
                .expect("the request failed");
        let selected = render(&service, "invoice", &branded_invoice_request(id, 1));

        for (response, status, kind) in [
            (rendered, 404, "template"),
            (manifest, 404, "template"),
            (brand_manifest, 404, "brand"),
            (selected, 422, "brand"),
        ] {
            assert_eq!(response.status(), status, "{kind} {id}");
            assert_eq!(
                response
                    .json::<serde_json::Value>()
                    .expect("the response is not JSON"),
                serde_json::json!({ "errors": [format!("{kind} `{id}` version 1 not found")] })
            );
        }
    }
}

// -----------------------------------------------------------------------------
// Listing and manifests
// -----------------------------------------------------------------------------

#[test]
fn published_templates_can_be_listed() {
    let service = Service::start();
    let (_temp, _directory) = publish_example(&service, "example");

    let response = reqwest::blocking::get(format!("{}/templates", service.base()))
        .expect("list request failed");

    assert!(response.status().is_success());

    let body = response.text().expect("list response has no body");

    serde_json::from_str::<serde_json::Value>(&body).expect("template list is not valid JSON");

    assert!(
        body.contains("example"),
        "published template is absent from the list: {body}"
    );
}

#[test]
fn a_published_version_can_be_read_back() {
    let service = Service::start();
    let (_temp, _directory) = publish_example(&service, "example");

    let response = reqwest::blocking::get(format!("{}/templates/example/1", service.base()))
        .expect("manifest request failed");

    assert!(response.status().is_success());

    let body = response.text().expect("manifest has no body");

    let manifest =
        serde_json::from_str::<serde_json::Value>(&body).expect("manifest is not valid JSON");

    assert_eq!(manifest["template_id"], "example");
    assert!(manifest.get("data").is_none());
}

#[test]
fn unknown_template_manifest_is_not_found() {
    let service = Service::start();

    let response = reqwest::blocking::get(format!("{}/templates/nothing/1", service.base()))
        .expect("manifest request failed");

    assert_eq!(response.status(), 404);
}

// -----------------------------------------------------------------------------
// Versioning
// -----------------------------------------------------------------------------

/// Published versions are immutable.
///
/// Publishing a changed bundle creates a new version. Reading version 1 after
/// version 2 exists must return exactly the same manifest it returned before.
#[test]
fn publishing_again_creates_an_immutable_new_version() {
    let service = Service::start();
    let (_temp, directory) = initialized_template("versioned");

    let first_publish = publish(&service, "versioned", &directory, None);
    assert_success(&first_publish);

    let version_one_before =
        reqwest::blocking::get(format!("{}/templates/versioned/1", service.base()))
            .expect("failed to read version 1")
            .text()
            .expect("version 1 has no body");

    // Change the bundle without making the Typst program invalid. The content
    // address must change, while version 1 remains untouched.
    let entrypoint = directory.join("main.typ");
    let mut source = fs::read_to_string(&entrypoint).expect("failed to read starter template");

    source.push_str("\n// second immutable version\n");

    fs::write(&entrypoint, source).expect("failed to update starter template");

    let second_publish = publish(&service, "versioned", &directory, None);
    assert_success(&second_publish);

    let stdout = String::from_utf8_lossy(&second_publish.stdout);
    assert!(
        stdout.contains("versioned v2"),
        "second publish should create version 2: {stdout}"
    );

    let version_one_after =
        reqwest::blocking::get(format!("{}/templates/versioned/1", service.base()))
            .expect("failed to reread version 1")
            .text()
            .expect("version 1 has no body");

    let version_two = reqwest::blocking::get(format!("{}/templates/versioned/2", service.base()))
        .expect("failed to read version 2")
        .text()
        .expect("version 2 has no body");

    assert_eq!(
        version_one_before, version_one_after,
        "publishing version 2 changed version 1"
    );

    assert_ne!(
        version_one_after, version_two,
        "changed bundles should not produce identical manifests"
    );
}

// -----------------------------------------------------------------------------
// Rendering
// -----------------------------------------------------------------------------

#[test]
fn publishes_and_renders() {
    let service = Service::start();
    let (_temp, _directory) = publish_example(&service, "example");

    let response = reqwest::blocking::Client::new()
        .post(format!("{}/templates/example/1/render", service.base()))
        .json(&serde_json::json!({
            "title": "Hello",
            "message": "An example message.",
            "archival": false,
        }))
        .send()
        .expect("the render request failed");

    assert!(
        response.status().is_success(),
        "render answered {}",
        response.status()
    );

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();

    let pdf = response.bytes().expect("no body");

    assert!(pdf.starts_with(b"%PDF"), "the response is not a pdf");

    if !content_type.is_empty() {
        assert!(
            content_type.contains("application/pdf"),
            "unexpected content type: {content_type}"
        );
    }
}

#[test]
fn renders_with_default_options() {
    let service = Service::start();
    let (_temp, _directory) = publish_example(&service, "defaults");

    let response = reqwest::blocking::Client::new()
        .post(format!("{}/templates/defaults/1/render", service.base()))
        .json(&serde_json::json!({
            "title": "Hello",
            "message": "Defaults."
        }))
        .send()
        .expect("the render request failed");

    assert!(
        response.status().is_success(),
        "render answered {}",
        response.status()
    );

    let pdf = response.bytes().expect("no body");
    assert!(pdf.starts_with(b"%PDF"));
}

#[test]
fn an_archival_render_without_xml_is_a_pdf() {
    let service = Service::start();
    let (_temp, _directory) = publish_example(&service, "archival");

    let response = reqwest::blocking::Client::new()
        .post(format!("{}/templates/archival/1/render", service.base()))
        .json(&serde_json::json!({
            "title": "Archive",
            "message": "PDF/A",
            "archival": true,
        }))
        .send()
        .expect("the render request failed");

    assert!(
        response.status().is_success(),
        "render answered {}",
        response.status()
    );

    let pdf = response.bytes().expect("no body");
    assert!(pdf.starts_with(b"%PDF"));
}

/// An unknown version is a 404, not a 500 and not an empty PDF.
#[test]
fn unknown_version_is_not_found() {
    let service = Service::start();

    let response = reqwest::blocking::Client::new()
        .post(format!("{}/templates/nothing/1/render", service.base()))
        .json(&serde_json::json!({}))
        .send()
        .expect("the request failed");

    assert_eq!(response.status(), 404);
}

#[test]
fn malformed_render_json_is_rejected() {
    let service = Service::start();
    let (_temp, _directory) = publish_example(&service, "malformed");

    let response = reqwest::blocking::Client::new()
        .post(format!("{}/templates/malformed/1/render", service.base()))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body("{ definitely not json")
        .send()
        .expect("the request failed");

    assert!(
        response.status().is_client_error(),
        "malformed JSON should be rejected, got {}",
        response.status()
    );
}

// -----------------------------------------------------------------------------
// Ad hoc render
// -----------------------------------------------------------------------------

#[test]
fn renders_ad_hoc_source() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .text("data", r#"{"title":"Ad hoc"}"#)
        .part(
            "file",
            file_part("main.typ", "#json(\"example/data.json\")\n= Ad hoc"),
        );

    let response = post_multipart(&service, "/render", form);

    assert!(
        response.status().is_success(),
        "render answered {}",
        response.status()
    );
    assert!(response.bytes().expect("no body").starts_with(b"%PDF"));
}

#[test]
fn ad_hoc_render_rejects_an_illegal_path() {
    let service = Service::start();

    for path in ["../escape.typ", "./brand/logo.svg", "a/__data/request.json"] {
        let form = reqwest::blocking::multipart::Form::new()
            .text("data", "{}")
            .part("file", file_part("main.typ", TRIVIAL))
            .part("file", file_part(path, TRIVIAL));

        assert_eq!(
            post_multipart(&service, "/render", form).status(),
            400,
            "{path}"
        );
    }
}

#[test]
fn ad_hoc_render_refuses_invalid_settings() {
    let service = Service::start();

    for settings in [r#"{"languages":[]}"#, r#"{"brands":"../brand"}"#] {
        let form = reqwest::blocking::multipart::Form::new()
            .text("data", "{}")
            .part("file", file_part("main.typ", TRIVIAL))
            .part("file", file_part("template.json", settings));
        let response = post_multipart(&service, "/render", form);

        assert_eq!(response.status(), 400, "{settings}");

        let body = response.text().expect("no body");
        assert!(body.contains("`template.json`: "), "{body}");
    }
}

/// Here the brand is part of the upload, next to the settings that name it.
#[test]
fn ad_hoc_render_reads_an_uploaded_brand_and_the_data() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .text("data", r#"{"title":"Nested"}"#)
        .text("entrypoint", "documents/sales/invoice/main.typ")
        .part(
            "file",
            file_part("documents/brand/identity.json", SAMPLE_IDENTITY),
        )
        .part(
            "file",
            file_part(
                "documents/sales/invoice/template.json",
                r#"{"brand":"../../brand"}"#,
            ),
        )
        .part(
            "file",
            file_part(
                "documents/sales/invoice/main.typ",
                r#"#json("example/data.json").title

#json("../../brand/identity.json").business.name"#,
            ),
        );

    let response = post_multipart(&service, "/render", form);
    assert_eq!(response.status(), 200);

    let page = lopdf::Document::load_mem(&response.bytes().expect("no body"))
        .expect("the response is not a pdf")
        .extract_text(&[1])
        .expect("failed to extract text");

    assert!(page.contains("Nested"), "page text:\n{page}");
    assert!(page.contains("Example Company Ltd"), "page text:\n{page}");
}

// -----------------------------------------------------------------------------
// Archival / ZUGFeRD
// -----------------------------------------------------------------------------

/// The reason this project exists. Not a full validation -- that needs Mustang
/// -- but it catches the failures that actually happened: the attachment
/// missing, the XMP block not being written, and the extension schema landing
/// in a second bag, which makes XMP reject the entire packet.
#[test]
fn an_archival_render_carries_zugferd_metadata() {
    let service = Service::start();
    let _brand = publish_invoice(&service, "zugferd");

    let response = render(&service, "zugferd", &branded_invoice_request("acme", 1));

    assert!(
        response.status().is_success(),
        "render answered {}",
        response.status()
    );

    let pdf = response.bytes().expect("no body");
    let text = String::from_utf8_lossy(&pdf);

    assert!(text.contains("factur-x.xml"), "the xml was not attached");

    // The last packet is the one the incremental update appended, and the only
    // one a reader resolves -- the original stays in the file untouched, which
    // is the whole point of an incremental update.
    let packet = text
        .rfind("<?xpacket begin")
        .map(|start| &text[start..])
        .expect("the patched pdf carries no xmp packet");

    assert!(
        packet.contains("EN 16931"),
        "the xmp must state the profile the xml actually claims"
    );

    assert_eq!(
        packet.matches("<pdfaExtension:schemas>").count(),
        1,
        "a second extension bag invalidates the whole packet"
    );
}

#[test]
fn a_template_without_code_for_the_xml_carries_it() {
    let service = Service::start();

    assert_eq!(publish_own_invoice(&service, "Own template").status(), 201);

    let request = branded_invoice_request("acme", 1);
    let (page, xml) = page_and_xml(render(&service, "own", &request));

    assert!(page.contains("Own template"), "page text:\n{page}");
    assert!(xml.contains("2026-0042"), "no invoice number in:\n{xml}");
    assert!(
        xml.contains("urn:factur-x.eu:1p0:basic"),
        "not the profile of the template in:\n{xml}"
    );
}

/// A `document` block in the request is ordinary data.
#[test]
fn a_template_without_a_type_ignores_the_document_block() {
    let service = Service::start();
    let _brand = publish_sample_brand(&service, "acme");

    for (template_id, document) in [
        (
            "valid",
            serde_json::json!({ "type": "invoice", "profile": "en16931" }),
        ),
        ("malformed", serde_json::json!("nonsense")),
    ] {
        let request = serde_json::json!({
            "brand": { "id": "acme", "version": 1 },
            "document": document,
        });

        let published = publish_files(
            &service,
            template_id,
            "main.typ",
            &request,
            &[
                ("main.typ", TRIVIAL),
                ("template.json", r#"{"brand":"../../brand"}"#),
            ],
        );
        assert_eq!(published.status(), 201, "{template_id}");

        let response = render(&service, template_id, &request);
        assert_eq!(response.status(), 200, "{template_id}");

        let pdf = response.bytes().expect("no body");
        assert!(pdf.starts_with(b"%PDF"));
        assert!(!String::from_utf8_lossy(&pdf).contains("factur-x.xml"));
    }

    assert!(!service.data.path().join("artifacts").exists());
}

#[test]
fn a_template_that_attaches_the_xml_is_rejected_as_an_invoice() {
    let service = Service::start();

    let response = publish_own_invoice(&service, r#"#pdf.attach("factur-x.xml", bytes("<own/>"))"#);

    assert_eq!(response.status(), 422);

    let body = response.text().expect("no body");
    assert!(
        body.contains(
            "the template attaches `factur-x.xml` itself: remove it, because `document` \
             attaches the XML of an invoice"
        ),
        "unexpected error: {body}"
    );
    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

/// Creates a brand and an invoice template that names it, and publishes the
/// brand as `acme`.
fn local_invoice(service: &Service) -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("failed to create template directory");
    let directory = temp.path().join("documents/brand");
    let template = temp.path().join("documents/sales/invoice");

    assert_success(&run(Command::new(EXE)
        .args(["brand", "init"])
        .arg(&directory)));
    assert_success(&run(Command::new(EXE)
        .args(["template", "init"])
        .arg(&template)
        .args(["--template", "invoice", "--brand"])
        .arg(&directory)));
    assert_success(&brand(service, &["publish", "acme", path_str(&directory)]));

    (temp, template)
}

/// Runs `document compile`, which writes its PDFs to `current_dir`.
fn compile(template: &Path, current_dir: &Path) -> Output {
    run(Command::new(EXE)
        .current_dir(current_dir)
        .arg("compile")
        .arg(template.join("main.typ")))
}

#[test]
fn compile_writes_the_invoice_the_server_renders() {
    let service = Service::start();
    let (temp, template) = local_invoice(&service);

    assert_success(&publish_with(
        &service,
        "invoice",
        &template,
        &["--brand", "acme@1"],
    ));
    assert_success(&compile(&template, temp.path()));

    for lang in ["de", "en"] {
        let mut request = branded_invoice_request("acme", 1);
        request["lang"] = lang.into();

        let response = render(&service, "invoice", &request);
        assert_eq!(response.status(), 200, "{lang}");

        let rendered = response.bytes().expect("no body");
        let compiled =
            fs::read(temp.path().join(format!("main.{lang}.pdf"))).expect("failed to read pdf");

        // Not `assert_eq`, which would print both files.
        assert!(rendered == compiled, "{lang}: the files differ");
        assert!(String::from_utf8_lossy(&compiled).contains("factur-x.xml"));
    }
}

#[test]
fn check_and_compile_report_the_problems_of_an_invoice_like_publish() {
    let service = Service::start();
    let mut currency = invoice_request();
    currency["currency"] = "EURO".into();

    let (temp, template) = local_invoice(&service);
    let source = fs::read_to_string(template.join("main.typ")).expect("failed to read template");
    let attaching = format!("{source}\n#pdf.attach(\"factur-x.xml\", bytes(\"<own/>\"))\n");

    for (data, source, expected) in [
        (currency, &source, "`currency` is not an ISO 4217 code"),
        (serde_json::json!({}), &source, "missing field `number`"),
        (
            invoice_request(),
            &attaching,
            "the template attaches `factur-x.xml` itself: remove it, because `document` \
             attaches the XML of an invoice",
        ),
    ] {
        fs::write(template.join("example/data.json"), data.to_string())
            .expect("failed to write data");
        fs::write(template.join("main.typ"), source).expect("failed to write template");

        let published = publish_with(&service, "invoice", &template, &["--brand", "acme@1"]);
        let published_stderr = String::from_utf8_lossy(&published.stderr);

        assert!(!published.status.success(), "publish: {expected}");
        assert!(
            published_stderr.contains(expected),
            "no `{expected}` in:\n{published_stderr}"
        );

        let check = run(Command::new(EXE).args(["template", "check"]).arg(&template));

        for output in [check, compile(&template, temp.path())] {
            assert!(!output.status.success(), "{expected}");
            assert_eq!(String::from_utf8_lossy(&output.stderr), published_stderr);
        }
    }

    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));
}

#[test]
fn a_file_part_without_a_filename_is_rejected() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", reqwest::blocking::multipart::Part::text(TRIVIAL));

    assert_eq!(post_multipart(&service, "/render", form).status(), 400);
}

#[test]
fn too_many_files_are_rejected() {
    let service = Service::start();

    let mut form = reqwest::blocking::multipart::Form::new().text("data", "{}");

    for index in 0..65 {
        form = form.part("file", file_part(&format!("f{index}.typ"), TRIVIAL));
    }

    assert_eq!(post_multipart(&service, "/render", form).status(), 400);
}

#[test]
fn an_oversized_file_is_rejected() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", file_part("main.typ", &"x".repeat(9 * 1024 * 1024)));

    assert_eq!(post_multipart(&service, "/render", form).status(), 400);
}

#[test]
fn a_named_entrypoint_must_be_among_the_files() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .text("entrypoint", "nowhere.typ")
        .part("file", file_part("main.typ", TRIVIAL));

    assert_eq!(post_multipart(&service, "/render", form).status(), 400);
}

#[test]
fn a_bundle_without_main_typ_is_rejected() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", file_part("other.typ", TRIVIAL));

    assert_eq!(post_multipart(&service, "/render", form).status(), 400);
}

#[test]
fn a_missing_data_field_is_rejected() {
    let service = Service::start();

    let form =
        reqwest::blocking::multipart::Form::new().part("file", file_part("main.typ", TRIVIAL));

    assert_eq!(post_multipart(&service, "/render", form).status(), 400);
}

#[test]
fn the_server_rejects_a_template_that_does_not_compile() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part(
            "file",
            file_part("main.typ", "#definitely-does-not-exist()"),
        );

    let response = post_multipart(&service, "/templates/broken", form);

    assert_eq!(response.status(), 422);
    assert!(
        response
            .text()
            .expect("no body")
            .contains("\"accepted\":false")
    );
}

#[test]
fn the_server_rejects_an_illegal_path_at_publish() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", file_part("main.typ", TRIVIAL))
        .part("file", file_part("../escape.typ", TRIVIAL));

    assert_eq!(
        post_multipart(&service, "/templates/escape", form).status(),
        422
    );
}

#[test]
fn invoice_data_that_is_not_an_invoice_is_rejected() {
    let service = Service::start();
    let _brand = publish_invoice(&service, "shape");

    for (data, problem) in [
        (serde_json::json!({}), "missing field"),
        (serde_json::json!({ "buyer": {} }), "unknown field `buyer`"),
        (
            serde_json::json!({ "data": invoice_request() }),
            "unknown field `data`",
        ),
    ] {
        let mut request = data;
        request["brand"] = serde_json::json!({ "id": "acme", "version": 1 });

        let response = render(&service, "shape", &request);

        assert_eq!(response.status(), 422);

        let body = response.text().expect("no body");
        assert!(body.contains(problem), "unexpected error: {body}");
    }
}

/// Parses as an invoice but does not hold up as one: every problem comes back
/// at once, so an integration is fixed in one pass rather than field by field.
#[test]
fn an_invalid_invoice_reports_every_problem() {
    let service = Service::start();
    let _brand = publish_invoice(&service, "invalid");

    let mut request = branded_invoice_request("acme", 1);
    request["currency"] = "EURO".into();
    request["issued"] = "30.07.2026".into();

    let response = render(&service, "invalid", &request);

    assert_eq!(response.status(), 422);

    let body = response.text().expect("no body");
    assert!(body.contains("currency"));
    assert!(body.contains("issued"));
}

#[test]
fn a_render_that_cannot_compile_is_a_client_error() {
    let service = Service::start();
    let (_temp, _directory) = publish_example(&service, "needs-data");

    let response = reqwest::blocking::Client::new()
        .post(format!("{}/templates/needs-data/1/render", service.base()))
        .json(&serde_json::json!({ "nothing": "useful" }))
        .send()
        .expect("the request failed");

    assert_eq!(response.status(), 422);
}

#[test]
fn a_publish_with_an_unreadable_source_is_rejected() {
    let service = Service::start();

    // Structurally valid bundle, but `main.typ` is not UTF-8. This gets past
    // Files::validate() and fails while the engine prepares the Typst source,
    // so the validation fails with an internal error.
    let form = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", binary_file_part("main.typ", vec![0xff, 0xfe, 0xfd]));

    let response = post_multipart(&service, "/templates/non-utf8", form);

    assert_eq!(response.status(), 422);

    let body = response.text().expect("no body");
    assert!(
        body.contains("\"accepted\":false"),
        "a failed validation should reject the publish: {body}"
    );
}

/// The caller cannot fix a file inside a published brand, so this is not a
/// client error.
#[test]
fn a_corrupt_or_missing_identity_in_a_stored_brand_is_an_internal_error() {
    const CORRUPT: &str = "{ definitely not json";

    let mut service = Service::start();
    let _brand = publish_invoice(&service, "invoice");

    // Publishing refuses such a brand, so the stored one is changed, together
    // with its manifest.
    let root = service.data.path().join("brands/acme");
    let manifest_path = root.join("1/manifest.json");
    let mut corrupt = get_json(&service, "/brands/acme/1");
    let files = root
        .join("files")
        .join(corrupt["content_hash"].as_str().expect("no content hash"));

    fs::write(files.join("identity.json"), CORRUPT).expect("failed to corrupt identity");
    corrupt["files"]["identity.json"] = blake3::hash(CORRUPT.as_bytes()).to_string().into();

    let mut missing = corrupt.clone();
    missing["files"]
        .as_object_mut()
        .expect("no files")
        .remove("identity.json");

    for (manifest, problem) in [
        (corrupt, "key must be a string"),
        (missing, "file is missing"),
    ] {
        fs::write(&manifest_path, manifest.to_string()).expect("failed to write manifest");
        service.restart();

        let response = render(&service, "invoice", &branded_invoice_request("acme", 1));

        assert_eq!(response.status(), 500);

        let body = response.text().expect("no body");
        assert!(
            body.contains(&format!("`../../brand/identity.json`: {problem}")),
            "unexpected error: {body}"
        );
    }
}

#[test]
fn a_storage_failure_after_validation_is_a_server_error() {
    let service = Service::start();
    let (_temp, directory) = initialized_template("storage-failure");

    // Startup and index loading have already succeeded. Turn the storage root
    // into a regular file so validation can still succeed but persistence
    // cannot create the published template below it.
    fs::remove_dir_all(service.data.path()).expect("failed to remove server data directory");

    fs::write(service.data.path(), b"not a directory").expect("failed to poison server data path");

    let output = publish(&service, "storage-failure", &directory, None);

    assert!(
        !output.status.success(),
        "publishing must fail when persistence becomes unavailable"
    );
}

#[test]
fn an_ad_hoc_source_that_the_engine_cannot_prepare_is_an_internal_error() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", binary_file_part("main.typ", vec![0xff, 0xfe, 0xfd]));

    let response = post_multipart(&service, "/render", form);

    assert_eq!(response.status(), 500);
}

#[test]
fn malformed_ad_hoc_data_json_is_rejected() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .text("data", "{ definitely not json")
        .part("file", file_part("main.typ", TRIVIAL));

    assert_eq!(post_multipart(&service, "/render", form).status(), 400);
}

#[test]
fn a_non_utf8_entrypoint_is_rejected() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .part(
            "entrypoint",
            reqwest::blocking::multipart::Part::bytes(vec![0xff, 0xfe]),
        )
        .text("data", "{}")
        .part("file", file_part("main.typ", TRIVIAL));

    assert_eq!(post_multipart(&service, "/render", form).status(), 400);
}

#[test]
fn a_non_utf8_publish_entrypoint_is_rejected() {
    let service = Service::start();

    let form = reqwest::blocking::multipart::Form::new()
        .part(
            "entrypoint",
            reqwest::blocking::multipart::Part::bytes(vec![0xff, 0xfe]),
        )
        .text("data", "{}")
        .part("file", file_part("main.typ", TRIVIAL));

    assert_eq!(
        post_multipart(&service, "/templates/non-utf8-entrypoint", form).status(),
        400
    );
}

#[test]
fn a_request_without_a_valid_multipart_boundary_is_rejected() {
    let service = Service::start();

    let response = reqwest::blocking::Client::new()
        .post(format!("{}/render", service.base()))
        .header(reqwest::header::CONTENT_TYPE, "multipart/form-data")
        .body("not multipart")
        .send()
        .expect("the request failed");

    assert_eq!(response.status(), 400);
}

#[test]
fn malformed_multipart_is_rejected_at_publish() {
    let service = Service::start();

    for path in ["/templates/broken-multipart", "/brands/broken-multipart"] {
        let response = reqwest::blocking::Client::new()
            .post(format!("{}{path}", service.base()))
            .header(reqwest::header::CONTENT_TYPE, "multipart/form-data")
            .body("not multipart")
            .send()
            .expect("the request failed");

        assert_eq!(response.status(), 400);
    }
}

#[test]
fn truncated_multipart_body_is_rejected() {
    let service = Service::start();

    let boundary = "document-test-boundary";

    let body = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"data\"\r\n\
         \r\n\
         {{}}\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"file\"; filename=\"main.typ\"\r\n\
         Content-Type: text/plain\r\n\
         \r\n\
         {TRIVIAL}" // deliberately no closing boundary
    );

    let response = reqwest::blocking::Client::new()
        .post(format!("{}/render", service.base()))
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .expect("the request failed");

    assert_eq!(response.status(), 400);
}

#[test]
fn archival_render_returns_500_when_artifact_storage_fails() {
    let service = Service::start();
    let (_temp, _directory) = publish_example(&service, "artifact-failure");

    // Keep the published template readable, but make the artifact namespace
    // unwritable: put_artifact() needs `artifacts/...` to be a directory.
    let artifacts = service.data.path().join("artifacts");

    if artifacts.exists() {
        fs::remove_dir_all(&artifacts).expect("failed to remove artifact directory");
    }

    fs::write(&artifacts, b"not a directory").expect("failed to poison artifact path");

    let response = reqwest::blocking::Client::new()
        .post(format!(
            "{}/templates/artifact-failure/1/render",
            service.base()
        ))
        .json(&serde_json::json!({
            "title": "Archive",
            "message": "Persistence must fail",
            "archival": true
        }))
        .send()
        .expect("the request failed");

    assert_eq!(response.status(), 500);
}

#[test]
fn malformed_multipart_field_is_rejected() {
    let service = Service::start();
    let boundary = "document-test-boundary";

    let body = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"data\"\r\n\
         \r\n\
         {{}}\r\n\
         --{boundary}\r\n\
         this is not a valid multipart header\r\n\
         \r\n\
         broken\r\n\
         --{boundary}--\r\n"
    );

    let response = reqwest::blocking::Client::new()
        .post(format!("{}/render", service.base()))
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .expect("the request failed");

    assert_eq!(response.status(), 400);
}

#[test]
fn server_fails_when_listen_address_is_in_use() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("failed to reserve listen address");

    let port = listener
        .local_addr()
        .expect("reserved listener has no address")
        .port();

    let data = tempfile::tempdir().expect("failed to create server data directory");

    let output = server_command(port)
        .env("DOCUMENT_DATA_DIR", data.path())
        .output()
        .expect("failed to run document server");

    assert!(
        !output.status.success(),
        "server unexpectedly started on an occupied port"
    );
}

#[cfg(unix)]
#[test]
fn server_without_storage_uses_memory_and_handles_sigint() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };

    let port = free_port();

    // server_command() removes both DOCUMENT_DATA_DIR and DOCUMENT_S3_BUCKET,
    // therefore open_storage() must take the in-memory fallback.
    let mut child = server_command(port)
        .spawn()
        .expect("failed to start memory-backed server");

    wait_for_service(&mut child, port);

    kill(Pid::from_raw(child.id().cast_signed()), Signal::SIGINT).expect("failed to send SIGINT");

    let status = child.wait().expect("failed to wait for server");

    assert!(
        status.success(),
        "server did not shut down cleanly after SIGINT: {status}"
    );
}

#[test]
fn server_starts_with_local_rustfs() {
    let Some(rustfs) = RustFs::start() else {
        return;
    };

    let port = free_port();

    let mut child = server_command(port)
        .env("DOCUMENT_S3_BUCKET", RUSTFS_BUCKET)
        .env("DOCUMENT_S3_ENDPOINT", &rustfs.endpoint)
        .env("DOCUMENT_S3_ACCESS_KEY_ID", RUSTFS_ACCESS_KEY)
        .env("DOCUMENT_S3_SECRET_ACCESS_KEY", RUSTFS_SECRET_KEY)
        .env("DOCUMENT_S3_ALLOW_HTTP", "1")
        .spawn()
        .expect("failed to start S3-backed document server");

    wait_for_service(&mut child, port);

    #[cfg(unix)]
    {
        use nix::{
            sys::signal::{Signal, kill},
            unistd::Pid,
        };

        kill(Pid::from_raw(child.id().cast_signed()), Signal::SIGTERM)
            .expect("failed to stop document server");
    }

    #[cfg(not(unix))]
    child.kill().expect("failed to stop document server");

    let status = child.wait().expect("failed to wait for document server");

    assert!(
        status.success(),
        "S3-backed document server did not shut down cleanly: {status}"
    );
}

#[test]
fn server_fails_with_incomplete_rustfs_credentials() {
    let Some(rustfs) = RustFs::start() else {
        return;
    };

    let port = free_port();

    let mut child = server_command(port)
        .env("DOCUMENT_S3_BUCKET", RUSTFS_BUCKET)
        .env("DOCUMENT_S3_ENDPOINT", &rustfs.endpoint)
        .env("DOCUMENT_S3_ACCESS_KEY_ID", RUSTFS_ACCESS_KEY)
        .env_remove("DOCUMENT_S3_SECRET_ACCESS_KEY")
        .env("DOCUMENT_S3_ALLOW_HTTP", "1")
        .spawn()
        .expect("failed to start document server");

    let status = child.wait().expect("failed to wait for document server");

    assert!(
        !status.success(),
        "document server unexpectedly started with incomplete S3 credentials"
    );
}

#[tokio::test]
async fn rustfs_supports_conditional_put() {
    use object_store::{
        ObjectStore, ObjectStoreExt, aws::AmazonS3Builder, path::Path as ObjectPath,
    };

    let Some(rustfs) = RustFs::start() else {
        return;
    };

    let store = AmazonS3Builder::new()
        .with_bucket_name(RUSTFS_BUCKET)
        .with_region("us-east-1")
        .with_endpoint(&rustfs.endpoint)
        .with_access_key_id(RUSTFS_ACCESS_KEY)
        .with_secret_access_key(RUSTFS_SECRET_KEY)
        .with_allow_http(true)
        .build()
        .expect("build RustFS client");

    let path = ObjectPath::from(format!(
        "probe/conditional-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));

    let first = store
        .put_opts(
            &path,
            object_store::PutPayload::from_static(b"x"),
            object_store::PutMode::Create.into(),
        )
        .await;

    let second = store
        .put_opts(
            &path,
            object_store::PutPayload::from_static(b"y"),
            object_store::PutMode::Create.into(),
        )
        .await;

    // Clean up before asserting, so a failing assertion leaves nothing behind.
    let _ = store.delete(&path).await;

    first.expect("first conditional write should succeed");

    match second {
        Err(object_store::Error::AlreadyExists { .. }) => {}
        Err(error) => panic!("conditional put not supported: {error}"),
        // The dangerous case: silently overwritten, so `n+1` versioning would
        // not be safe against concurrent publishes.
        Ok(_) => panic!("conditional put silently overwrote"),
    }
}

#[test]
fn server_fails_when_data_directory_is_not_a_directory() {
    let root = tempfile::tempdir().expect("failed to create temporary directory");
    let data = root.path().join("data");

    fs::write(&data, b"not a directory").expect("failed to create file in place of data directory");

    let output = server_command(free_port())
        .env("DOCUMENT_DATA_DIR", &data)
        .output()
        .expect("failed to run document server");

    assert!(
        !output.status.success(),
        "server unexpectedly started with an unusable data directory"
    );
}

#[test]
fn server_fails_when_template_index_is_corrupt() {
    let data = tempfile::tempdir().expect("failed to create server data directory");

    let manifest = data.path().join("templates/example/1/manifest.json");

    fs::create_dir_all(manifest.parent().expect("manifest has no parent directory"))
        .expect("failed to create template directory");

    fs::write(&manifest, b"{not json").expect("failed to write corrupt manifest");

    let output = server_command(free_port())
        .env("DOCUMENT_DATA_DIR", data.path())
        .output()
        .expect("failed to run document server");

    assert!(
        !output.status.success(),
        "server unexpectedly started with a corrupt template index"
    );
}

/// A template may contain any file. One that looks like a manifest must neither
/// stop the start nor add a template or a brand.
#[test]
fn a_manifest_inside_a_template_changes_nothing_after_a_restart() {
    let mut service = Service::start();

    let foreign = |kind: &str| {
        serde_json::json!({
            kind: "foreign",
            "version": 1,
            "content_hash": "",
            "files": {},
            "renderer": "",
            "created_at": "",
        })
        .to_string()
    };

    for (id, manifest) in [
        ("invalid", "{not json".to_owned()),
        ("template", foreign("template_id")),
        ("brand", foreign("brand_id")),
    ] {
        let response = publish_files(
            &service,
            id,
            "main.typ",
            &serde_json::json!({}),
            &[("main.typ", TRIVIAL), ("1/manifest.json", &manifest)],
        );
        assert_eq!(response.status(), 201, "{id}");
    }

    let templates = get_json(&service, "/templates");
    assert_eq!(templates.as_array().map(Vec::len), Some(3));

    service.restart();

    assert_eq!(get_json(&service, "/templates"), templates);
    assert_eq!(get_json(&service, "/brands"), serde_json::json!([]));
}

#[test]
fn a_template_reads_its_own_manifest_after_a_restart() {
    let mut service = Service::start();

    let response = publish_files(
        &service,
        "own",
        "main.typ",
        &serde_json::json!({}),
        &[
            ("main.typ", r#"#json("manifest.json").title"#),
            ("manifest.json", r#"{"title":"Packing list"}"#),
        ],
    );
    assert_eq!(response.status(), 201);

    service.restart();

    let response = render(&service, "own", &serde_json::json!({}));
    assert_eq!(response.status(), 200);

    let page = lopdf::Document::load_mem(&response.bytes().expect("no body"))
        .expect("the response is not a pdf")
        .extract_text(&[1])
        .expect("failed to extract text");
    assert!(page.contains("Packing list"), "unexpected page: {page}");
}

/// Publishes a template as `invoice`, stops the service and renames the stored
/// directory.
fn rename_stored_template(name: &str) -> Service {
    let mut service = Service::start();
    let (_temp, _directory) = publish_example(&service, "invoice");

    service.stop();

    let templates = service.data.path().join("templates");
    fs::rename(templates.join("invoice"), templates.join(name))
        .expect("failed to rename the stored template");

    service
}

#[test]
fn server_fails_when_a_manifest_differs_from_its_path() {
    let service = rename_stored_template("letter");

    let output = server_command(service.port)
        .env("DOCUMENT_DATA_DIR", service.data.path())
        .stdout(Stdio::piped())
        .output()
        .expect("failed to run document server");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(!output.status.success());
    assert!(
        stdout.contains(
            "manifest `templates/letter/1/manifest.json` belongs to template `invoice` version 1"
        ),
        "unexpected log: {stdout}"
    );
}

#[test]
fn server_skips_a_template_under_an_invalid_id_with_a_warning() {
    let mut service = rename_stored_template("invoice.v2");

    service.child = server_command(service.port)
        .env("DOCUMENT_DATA_DIR", service.data.path())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to restart the service");
    service.wait_until_ready();

    assert_eq!(get_json(&service, "/templates"), serde_json::json!([]));

    let mut log = service.child.stdout.take().expect("stdout is not piped");
    service.stop();

    let mut stdout = String::new();
    log.read_to_string(&mut stdout)
        .expect("failed to read the log");

    assert!(
        stdout
            .lines()
            .any(|line| line.contains("WARN")
                && line.contains("templates/invoice.v2/1/manifest.json")),
        "no warning in: {stdout}"
    );
}

#[test]
fn server_fails_when_s3_is_unreachable() {
    let port = free_port();

    let output = server_command(port)
        .env("DOCUMENT_S3_BUCKET", "document-test")
        .env("DOCUMENT_S3_REGION", "us-east-1")
        .env("DOCUMENT_S3_ENDPOINT", "http://127.0.0.1:1")
        .env("DOCUMENT_S3_ACCESS_KEY_ID", "document-test")
        .env("DOCUMENT_S3_SECRET_ACCESS_KEY", "document-test-secret")
        .env("DOCUMENT_S3_ALLOW_HTTP", "1")
        .output()
        .expect("failed to run document server");

    assert!(
        !output.status.success(),
        "server unexpectedly started with unreachable S3 storage"
    );
}

#[test]
fn server_rejects_zero_workers() {
    let output = server_command(free_port())
        .env("DOCUMENT_WORKERS", "0")
        .output()
        .expect("failed to run document server");

    assert!(
        !output.status.success(),
        "server unexpectedly started with zero workers"
    );
}

#[cfg(unix)]
#[test]
fn worker_spawn_failure_is_reported_after_discard() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };

    let (_executable_dir, executable) = private_executable();

    let data = tempfile::tempdir().expect("server data directory");
    let port = free_port();

    let mut child = server_command_from(&executable, port)
        .env("DOCUMENT_DATA_DIR", data.path())
        .env("DOCUMENT_WORKERS", "1")
        .spawn()
        .expect("start document server");

    wait_for_service(&mut child, port);

    // The server and its single warmed worker are already running.
    // Unix allows unlinking a running executable.
    fs::remove_file(&executable).expect("remove worker executable");

    let client = reqwest::blocking::Client::new();
    let base = format!("http://127.0.0.1:{port}");

    // This reaches Engine::render(), produces a non-template CompileError,
    // execute_job() returns Err, and the worker process exits.
    let broken = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", binary_file_part("main.typ", vec![0xff, 0xfe, 0xfd]));

    let response = client
        .post(format!("{base}/render"))
        .multipart(broken)
        .send()
        .expect("broken render request");

    assert_eq!(response.status(), 500);

    // The previous worker was discarded. The pool is now empty.
    // This request forces Pool::take() -> Worker::spawn(), but the executable
    // path was removed above, so spawn must fail.
    let valid = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", file_part("main.typ", "= Fine"));

    let response = client
        .post(format!("{base}/render"))
        .multipart(valid)
        .send()
        .expect("respawn request");

    assert_eq!(response.status(), 500);

    kill(Pid::from_raw(child.id().cast_signed()), Signal::SIGTERM).expect("stop document server");

    let status = child.wait().expect("wait for document server");
    assert!(status.success());
}

#[test]
fn exhausted_worker_is_recycled() {
    let service = Service::with_env(&[("DOCUMENT_WORKERS", "1")]);
    let (_temp, _directory) = publish_example(&service, "recycle");

    let client = reqwest::blocking::Client::new();
    let url = format!("{}/templates/recycle/1/render", service.base());

    for job in 0..500 {
        let response = client
            .post(&url)
            .json(&serde_json::json!({
                "title": "Recycle",
                "message": format!("Job {job}")
            }))
            .send()
            .expect("render request failed");

        assert!(
            response.status().is_success(),
            "render {job} failed with {}",
            response.status()
        );
    }

    // The 500th job exhausts the only worker. Pool::give_back() must discard it.
    // The next request therefore has to spawn a replacement worker.
    let response = client
        .post(&url)
        .json(&serde_json::json!({
            "title": "Recycle",
            "message": "Replacement worker"
        }))
        .send()
        .expect("replacement render request failed");

    assert!(
        response.status().is_success(),
        "replacement worker failed with {}",
        response.status()
    );
}

#[cfg(unix)]
#[test]
fn malformed_worker_response_is_an_internal_error() {
    use std::os::unix::fs::PermissionsExt;

    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };

    let (_executable_dir, executable) = private_executable();

    let data = tempfile::tempdir().expect("server data directory");
    let port = free_port();

    let mut child = server_command_from(&executable, port)
        .env("DOCUMENT_DATA_DIR", data.path())
        .env("DOCUMENT_WORKERS", "1")
        .spawn()
        .expect("start document server");

    wait_for_service(&mut child, port);

    let client = reqwest::blocking::Client::new();
    let base = format!("http://127.0.0.1:{port}");

    // The server and its single worker are already running from the linked
    // executable. Unlinking it does not affect either running process.
    fs::remove_file(&executable).expect("remove document executable");

    // Any worker spawned from now on writes two syntactically valid protocol
    // frames:
    //
    //   outcome: b"not json"
    //   pdf:     b""
    //
    // The framing is valid; only the JobResult payload is corrupt. That forces
    // the real parent process through decode_outcome()'s JSON error path.
    fs::write(
        &executable,
        b"#!/bin/sh\n\
          printf '\\010\\000\\000\\000not json\\000\\000\\000\\000'\n",
    )
    .expect("write fake worker");

    let mut permissions = fs::metadata(&executable)
        .expect("fake worker metadata")
        .permissions();

    permissions.set_mode(0o755);

    fs::set_permissions(&executable, permissions).expect("make fake worker executable");

    // First kill/discard the worker that was warmed when the real server
    // executable still existed.
    //
    // The non-UTF-8 Typst source gets through framing but makes execute_job()
    // return Err, so the worker exits and compile_isolated_on() discards it.
    let broken = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", binary_file_part("main.typ", vec![0xff, 0xfe, 0xfd]));

    let response = client
        .post(format!("{base}/render"))
        .multipart(broken)
        .send()
        .expect("broken render request");

    assert_eq!(response.status(), 500);

    // The pool is empty now. This request causes:
    //
    // Pool::take()
    //   -> Worker::spawn(fake executable)
    //   -> Worker::run()
    //   -> run_io()
    //   -> correctly framed "not json"
    //   -> decode_outcome()
    //   -> serde_json::from_slice::<JobResult>() fails
    //
    // The HTTP layer must surface that as an internal error.
    let valid = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", file_part("main.typ", "= Fine"));

    let response = client
        .post(format!("{base}/render"))
        .multipart(valid)
        .send()
        .expect("malformed worker response request");

    assert_eq!(response.status(), 500);

    kill(Pid::from_raw(child.id().cast_signed()), Signal::SIGTERM).expect("stop document server");

    let status = child.wait().expect("wait for document server");

    assert!(status.success());
}

#[cfg(unix)]
#[test]
fn worker_that_omits_pdf_frame_is_discarded() {
    use std::os::unix::fs::PermissionsExt;

    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };

    let (_executable_dir, executable) = private_executable();

    let data = tempfile::tempdir().expect("server data directory");
    let port = free_port();

    let mut child = server_command_from(&executable, port)
        .env("DOCUMENT_DATA_DIR", data.path())
        .env("DOCUMENT_WORKERS", "1")
        .spawn()
        .expect("start document server");

    wait_for_service(&mut child, port);

    let client = reqwest::blocking::Client::new();
    let base = format!("http://127.0.0.1:{port}");

    // The server and its initially warmed worker keep running after the
    // executable is unlinked.
    fs::remove_file(&executable).expect("remove document executable");

    // Replacement worker:
    //
    // - keep consuming stdin so the parent's write_frame() succeeds;
    // - write one correctly framed outcome;
    // - exit without writing the required PDF frame.
    //
    // The outcome bytes themselves do not need to be valid JobResult JSON,
    // because run_io() must read both frames before decode_outcome() runs.
    fs::write(
        &executable,
        b"#!/bin/sh\n\
          (cat >/dev/null) &\n\
          printf '\\010\\000\\000\\000not json'\n\
          exit 0\n",
    )
    .expect("write fake worker");

    let mut permissions = fs::metadata(&executable)
        .expect("fake worker metadata")
        .permissions();

    permissions.set_mode(0o755);

    fs::set_permissions(&executable, permissions).expect("make fake worker executable");

    // Discard the worker that was warmed from the real executable.
    let broken = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", binary_file_part("main.typ", vec![0xff, 0xfe, 0xfd]));

    let response = client
        .post(format!("{base}/render"))
        .multipart(broken)
        .send()
        .expect("broken render request");

    assert_eq!(response.status(), 500);

    // Pool is empty now, so this request spawns our replacement.
    //
    // run_io():
    //   write_frame()       -> succeeds
    //   read outcome frame  -> succeeds ("not json")
    //   read PDF frame      -> EOF/error
    //
    // compile_isolated_on() therefore treats the worker as failed/discarded.
    let valid = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", file_part("main.typ", "= Fine"));

    let response = client
        .post(format!("{base}/render"))
        .multipart(valid)
        .send()
        .expect("truncated worker response request");

    assert_eq!(response.status(), 500);

    kill(Pid::from_raw(child.id().cast_signed()), Signal::SIGTERM).expect("stop document server");

    let status = child.wait().expect("wait for document server");

    assert!(status.success());
}

#[cfg(unix)]
#[test]
fn worker_that_exits_without_a_response_is_discarded() {
    use std::os::unix::fs::PermissionsExt;

    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };

    let (_executable_dir, executable) = private_executable();

    let data = tempfile::tempdir().expect("server data directory");
    let port = free_port();

    let mut child = server_command_from(&executable, port)
        .env("DOCUMENT_DATA_DIR", data.path())
        .env("DOCUMENT_WORKERS", "1")
        .spawn()
        .expect("start document server");

    wait_for_service(&mut child, port);

    let client = reqwest::blocking::Client::new();
    let base = format!("http://127.0.0.1:{port}");

    // The already-running server and warmed worker survive the unlink.
    fs::remove_file(&executable).expect("remove document executable");

    // Replacement worker:
    //
    // Read stdin until EOF so the parent's write_frame() can complete, then
    // exit without writing even the first response frame.
    fs::write(
        &executable,
        b"#!/bin/sh\n\
          cat >/dev/null\n\
          exit 0\n",
    )
    .expect("write fake worker");

    let mut permissions = fs::metadata(&executable)
        .expect("fake worker metadata")
        .permissions();

    permissions.set_mode(0o755);

    fs::set_permissions(&executable, permissions).expect("make fake worker executable");

    // Discard the worker that was warmed from the real executable.
    let broken = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", binary_file_part("main.typ", vec![0xff, 0xfe, 0xfd]));

    let response = client
        .post(format!("{base}/render"))
        .multipart(broken)
        .send()
        .expect("broken render request");

    assert_eq!(response.status(), 500);

    // Pool::take() now spawns our fake worker.
    //
    // run_io():
    //
    // write_frame(stdin, payload) -> succeeds
    // read_frame(stdout)          -> EOF/error
    //
    // The second read is never reached.
    let valid = reqwest::blocking::multipart::Form::new()
        .text("data", "{}")
        .part("file", file_part("main.typ", "= Fine"));

    let response = client
        .post(format!("{base}/render"))
        .multipart(valid)
        .send()
        .expect("missing worker response request");

    assert_eq!(response.status(), 500);

    kill(Pid::from_raw(child.id().cast_signed()), Signal::SIGTERM).expect("stop document server");

    let status = child.wait().expect("wait for document server");

    assert!(status.success());
}
