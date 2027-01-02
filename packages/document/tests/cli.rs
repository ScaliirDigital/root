//! What a user actually types.
//!
//! `document` is a binary crate, so these cannot reach inside it -- they run
//! the built executable the way anyone else would. That is the point: unit
//! tests cover the pieces, this covers the promises.

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
};

const EXE: &str = env!("CARGO_BIN_EXE_document");

fn document() -> Command {
    Command::new(EXE)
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

fn assert_failure(output: &Output) {
    assert!(
        !output.status.success(),
        "command unexpectedly succeeded\n\nstdout:\n{}\n\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn temp() -> tempfile::TempDir {
    tempfile::tempdir().expect("failed to create temporary directory")
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("temporary path is not valid utf-8")
}

fn init_template(parent: &Path, name: &str) -> PathBuf {
    let directory = parent.join(name);

    let output = run(document().args(["template", "init"]).arg(&directory));

    assert_success(&output);

    directory
}

/// Reads one HTTP request to its end, including the body.
fn read_request(stream: impl Read) {
    let mut reader = BufReader::new(stream);
    let mut length = 0;

    loop {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .expect("failed to read request header");

        let line = line.trim_end();

        if line.is_empty() {
            break;
        }

        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().expect("invalid content length");
        }
    }

    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .expect("failed to read request body");
}

/// Starts one deliberately tiny HTTP server.
///
/// It accepts exactly one request and responds with the supplied status/body.
/// That is enough to exercise the CLI's HTTP contract without starting the
/// document server itself -- server behaviour has its own integration tests.
fn server(status: &str, body: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("failed to bind test server");

    let address = listener
        .local_addr()
        .expect("failed to read test server address");

    let status = status.to_owned();
    let body = body.to_owned();

    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("failed to accept request");

        // Closing a connection with unread data resets it, and the client may
        // then report the reset instead of the response.
        read_request(&stream);

        let response = format!(
            "HTTP/1.1 {status}\r\n\
             Content-Type: application/json\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\
             \r\n\
             {body}",
            body.len(),
        );

        stream
            .write_all(response.as_bytes())
            .expect("failed to write test response");
    });

    format!("http://{address}")
}

// -----------------------------------------------------------------------------
// Root CLI
// -----------------------------------------------------------------------------

#[test]
fn help_succeeds() {
    let output = run(document().arg("--help"));

    assert_success(&output);
    assert!(stdout(&output).contains("Deterministic PDFs from Typst templates"));
}

#[test]
fn version_succeeds() {
    let output = run(document().arg("--version"));

    assert_success(&output);
    assert!(stdout(&output).contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn an_unknown_command_fails() {
    let output = run(document().arg("definitely-not-a-command"));

    assert_failure(&output);
}

#[test]
fn compile_help_succeeds() {
    assert_success(&run(document().args(["compile", "--help"])));
}

#[test]
fn template_help_succeeds() {
    assert_success(&run(document().args(["template", "--help"])));
}

#[test]
fn serve_help_succeeds() {
    assert_success(&run(document().args(["serve", "--help"])));
}

// -----------------------------------------------------------------------------
// template init
// -----------------------------------------------------------------------------

/// The starter template has to render. It is what `init` writes, what the
/// container serves, and the first thing a new user sees.
#[test]
fn the_starter_template_passes() {
    let temp = temp();
    let directory = init_template(temp.path(), "minimal");

    assert!(directory.join("main.typ").is_file());
    assert!(directory.join("example/data.json").is_file());

    let check = run(document().args(["template", "check"]).arg(&directory));

    assert_success(&check);
    assert!(stdout(&check).contains("PASSED"));
}

#[test]
fn init_can_compile_the_starter_template() {
    let temp = temp();
    let directory = temp.path().join("invoice");

    let output = run(document()
        .args(["template", "init"])
        .arg(&directory)
        .arg("--compile"));

    assert_success(&output);
    assert!(directory.join("invoice.pdf").is_file());

    let stdout = stdout(&output);
    assert!(stdout.contains("CREATED"));
    assert!(stdout.contains("COMPILED"));
}

#[test]
fn init_refuses_an_existing_template() {
    let temp = temp();
    let directory = temp.path().join("existing");

    fs::create_dir(&directory).expect("failed to create existing directory");
    fs::write(directory.join("main.typ"), b"= mine").expect("failed to write template");

    let output = run(document().args(["template", "init"]).arg(&directory));

    assert_failure(&output);
    assert!(stderr(&output).contains("already holds a template"));
}

/// A prepared but empty directory is the common case for `init .`.
#[test]
fn init_accepts_an_existing_empty_directory() {
    let temp = temp();
    let directory = temp.path().join("prepared");

    fs::create_dir(&directory).expect("failed to create existing directory");

    let output = run(document().args(["template", "init"]).arg(&directory));

    assert_success(&output);
    assert!(directory.join("main.typ").is_file());
}

#[test]
fn init_fails_when_parent_is_a_file() {
    let temp = temp();
    let parent = temp.path().join("file");

    fs::write(&parent, b"not a directory").expect("failed to create file");

    let output = run(document()
        .args(["template", "init"])
        .arg(parent.join("template")));

    assert_failure(&output);
}

/// `example/` cannot be created when a file already sits at that name.
#[test]
fn init_fails_when_the_example_directory_is_blocked() {
    let temp = temp();
    let directory = temp.path().join("blocked-example");

    fs::create_dir(&directory).expect("failed to create directory");
    fs::write(directory.join("example"), b"not a directory").expect("failed to block example");

    let output = run(document().args(["template", "init"]).arg(&directory));

    assert_failure(&output);
}

/// A target file cannot be written over a directory of the same name.
#[test]
fn init_fails_when_a_target_file_is_a_directory() {
    let temp = temp();
    let directory = temp.path().join("blocked-file");

    fs::create_dir_all(directory.join("example/data.json")).expect("failed to block the target");

    let output = run(document().args(["template", "init"]).arg(&directory));

    assert_failure(&output);
}

/// `--compile` reports a failing render rather than claiming success.
#[test]
fn init_reports_a_failing_render() {
    let temp = temp();
    let directory = temp.path().join("no-pdf");

    // The render writes `<name>.pdf`; a directory there makes it fail.
    fs::create_dir_all(directory.join("no-pdf.pdf")).expect("failed to block the output");

    let output = run(document()
        .args(["template", "init"])
        .arg(&directory)
        .arg("--compile"));

    assert_failure(&output);
}

/// The server refuses an invalid ID, so the hint never names one.
#[test]
fn init_suggests_a_valid_id() {
    for (name, id) in [("letter", "letter"), ("invoice.v2", "template")] {
        for brand in [false, true] {
            let temp = temp();
            let directory = temp.path().join(name);
            let mut init = document();
            init.args(["template", "init"]).arg(&directory);

            let mut hint = format!("  document template publish {id} {}", directory.display());

            if brand {
                init.arg("--brand").arg(temp.path().join("brand"));
                hint.push_str(" --brand acme@1");
            }

            let output = run(&mut init);

            assert_success(&output);

            let printed = stdout(&output);
            assert!(
                printed.lines().any(|line| line == hint),
                "no `{hint}` in:\n{printed}"
            );
        }
    }
}

// -----------------------------------------------------------------------------
// template check
// -----------------------------------------------------------------------------

/// The gate has to fail when it should. A check that only ever succeeds is not
/// a gate.
#[test]
fn a_missing_entrypoint_fails() {
    let temp = temp();
    let directory = init_template(temp.path(), "broken");

    fs::remove_file(directory.join("main.typ")).expect("failed to remove the entrypoint");

    let output = run(document().args(["template", "check"]).arg(&directory));

    assert_failure(&output);
    assert!(stdout(&output).contains("FAILED"));
}

#[test]
fn malformed_example_data_fails() {
    let temp = temp();
    let directory = init_template(temp.path(), "invalid-json");

    fs::write(
        directory.join("example/data.json"),
        b"{ definitely not json",
    )
    .expect("failed to corrupt example data");

    let output = run(document().args(["template", "check"]).arg(&directory));

    assert_failure(&output);
}

/// A template that reads no data needs no example, and one that does still finds
/// the file.
#[test]
fn check_treats_missing_example_data_as_an_empty_object() {
    let temp = temp();
    let directory = init_template(temp.path(), "no-example");

    fs::remove_dir_all(directory.join("example")).expect("failed to remove example data");
    fs::write(
        directory.join("main.typ"),
        r#"#assert.eq(json("example/data.json"), (:))"#,
    )
    .expect("failed to write template");

    assert_success(&run(document().args(["template", "check"]).arg(&directory)));
}

#[test]
fn check_refuses_an_invalid_or_missing_data_file() {
    let temp = temp();
    let directory = init_template(temp.path(), "data-file");
    let data = temp.path().join("custom.json");

    for (content, problem) in [
        (None, "custom.json`: "),
        (
            Some(r#"{"lang":"de"}"#),
            "custom.json`: `lang` is reserved at the top level",
        ),
        (Some("[]"), "custom.json`: invalid type: sequence"),
    ] {
        if let Some(content) = content {
            fs::write(&data, content).expect("failed to write data");
        }

        let output = run(document()
            .args(["template", "check"])
            .arg(&directory)
            .arg("--data")
            .arg(&data));

        assert_failure(&output);
        assert!(stderr(&output).contains(problem), "{}", stderr(&output));
    }
}

#[test]
fn a_reserved_name_in_the_example_is_refused_by_every_command() {
    let temp = temp();
    let template = init_template(temp.path(), "reserved-name");
    let valid = temp.path().join("valid.json");

    fs::copy(template.join("example/data.json"), &valid).expect("failed to copy example data");

    for name in ["archival", "brand", "lang"] {
        fs::write(
            template.join("example/data.json"),
            serde_json::json!({ name: "text" }).to_string(),
        )
        .expect("failed to write example data");

        let mut commands = template_commands(&template);

        // Other data does not hide the invalid example.
        let mut check = document();
        check
            .args(["template", "check"])
            .arg(&template)
            .arg("--data")
            .arg(&valid);
        commands.push(check);

        for command in &mut commands {
            let output = run(command);

            assert_failure(&output);
            assert!(
                stderr(&output).contains(&format!(
                    "`example/data.json`: `{name}` is reserved at the top level"
                )),
                "{command:?}: {}",
                stderr(&output)
            );
        }
    }
}

#[test]
fn a_file_in_the_reserved_directory_is_refused_by_every_command() {
    for path in ["__data/request.json", "components/__data/request.json"] {
        let temp = temp();
        let template = init_template(temp.path(), "reserved-directory");
        let file = template.join(path);

        fs::create_dir_all(file.parent().expect("no parent directory"))
            .expect("failed to create reserved directory");
        fs::write(&file, b"{}").expect("failed to write reserved file");

        for command in &mut template_commands(&template) {
            let output = run(command);

            assert_failure(&output);
            assert!(
                stderr(&output).contains(&format!(
                    "`{path}` lies in `__data`, which is reserved for `document`"
                )),
                "{command:?}: {}",
                stderr(&output)
            );
        }
    }
}

#[test]
fn broken_typst_fails() {
    let temp = temp();
    let directory = init_template(temp.path(), "invalid-typst");

    fs::write(
        directory.join("main.typ"),
        "#this-function-does-not-exist()",
    )
    .expect("failed to corrupt template");

    let output = run(document().args(["template", "check"]).arg(&directory));

    assert_failure(&output);
    assert!(stdout(&output).contains("FAILED"));
}

#[test]
fn check_accepts_explicit_data() {
    let temp = temp();
    let directory = init_template(temp.path(), "explicit-data");
    let data = temp.path().join("custom.json");

    fs::copy(directory.join("example/data.json"), &data).expect("failed to copy example data");

    let output = run(document()
        .args(["template", "check"])
        .arg(&directory)
        .arg("--data")
        .arg(&data));

    assert_success(&output);
}

#[test]
fn check_accepts_an_explicit_entrypoint() {
    let temp = temp();
    let directory = init_template(temp.path(), "entrypoint");

    fs::rename(directory.join("main.typ"), directory.join("document.typ"))
        .expect("failed to rename entrypoint");

    let output = run(document()
        .args(["template", "check"])
        .arg(&directory)
        .arg("--entrypoint")
        .arg("document.typ"));

    assert_success(&output);
}

// -----------------------------------------------------------------------------
// template hash
// -----------------------------------------------------------------------------

#[test]
fn hash_prints_a_content_hash() {
    let temp = temp();
    let directory = init_template(temp.path(), "hash");

    let output = run(document().args(["template", "hash"]).arg(&directory));

    assert_success(&output);

    let hash = stdout(&output);
    let hash = hash.trim();

    assert_ne!(hash, "");
    assert!(!hash.contains(char::is_whitespace));
}

#[test]
fn hash_ignores_the_example_data() {
    let temp = temp();
    let directory = init_template(temp.path(), "hash");
    let hash = || {
        let output = run(document().args(["template", "hash"]).arg(&directory));

        assert_success(&output);
        stdout(&output)
    };

    let with_example = hash();
    fs::remove_dir_all(directory.join("example")).expect("failed to remove example data");

    assert_eq!(hash(), with_example);
}

#[test]
fn hash_is_the_same_with_and_without_compile() {
    let temp = temp();
    let brand = init_brand(temp.path(), "brand");

    let [plain, compiled] = [("plain", false), ("compiled", true)].map(|(name, compile)| {
        let directory = temp.path().join(name);
        let mut init = init_invoice(&directory, &brand);

        if compile {
            init.arg("--compile");
        }

        assert_success(&run(&mut init));
        assert_eq!(has_pdf(&directory), compile);

        let output = run(document().args(["template", "hash"]).arg(&directory));

        assert_success(&output);
        stdout(&output)
    });

    assert_eq!(plain, compiled);
}

#[test]
fn hash_fails_for_a_missing_bundle() {
    let temp = temp();

    let output = run(document()
        .args(["template", "hash"])
        .arg(temp.path().join("missing")));

    assert_failure(&output);
}

#[test]
fn hash_refuses_a_missing_entrypoint() {
    let temp = temp();
    let directory = init_template(temp.path(), "hash");

    fs::remove_file(directory.join("main.typ")).expect("failed to remove the entrypoint");

    let output = run(document().args(["template", "hash"]).arg(&directory));

    assert_failure(&output);
    assert!(stderr(&output).contains("entrypoint `main.typ` is not part of the file set"));
}

// -----------------------------------------------------------------------------
// template publish
// -----------------------------------------------------------------------------

#[test]
fn publish_succeeds() {
    let temp = temp();
    let directory = init_template(temp.path(), "publish");

    let server = server(
        "200 OK",
        r#"{"version":1,"content_hash":"0123456789abcdef0123456789abcdef"}"#,
    );

    let output = run(document()
        .env("DOCUMENT_TOKEN", "")
        .args(["template", "publish", "invoice"])
        .arg(&directory)
        .arg("--server")
        .arg(&server));

    assert_success(&output);
    assert!(stdout(&output).contains("PUBLISHED"));
    assert!(stdout(&output).contains("invoice v1"));
}

#[test]
fn publish_uses_a_configured_token() {
    let temp = temp();
    let directory = init_template(temp.path(), "publish-auth");

    let server = server(
        "200 OK",
        r#"{"version":2,"content_hash":"0123456789abcdef0123456789abcdef"}"#,
    );

    let output = run(document()
        .env("DOCUMENT_TOKEN", "test-token")
        .args(["template", "publish", "invoice"])
        .arg(&directory)
        .arg("--server")
        .arg(&server));

    assert_success(&output);
}

#[test]
fn publish_surfaces_server_validation_errors() {
    let temp = temp();
    let directory = init_template(temp.path(), "publish-rejected");

    let server = server(
        "422 Unprocessable Entity",
        r#"{"errors":["template is broken"]}"#,
    );

    let output = run(document()
        .args(["template", "publish", "invoice"])
        .arg(&directory)
        .arg("--server")
        .arg(&server));

    assert_failure(&output);
    assert!(stderr(&output).contains("template is broken"));
}

#[test]
fn publish_handles_an_unstructured_server_error() {
    let temp = temp();
    let directory = init_template(temp.path(), "publish-error");

    let server = server("500 Internal Server Error", r#"{"message":"nope"}"#);

    let output = run(document()
        .args(["template", "publish", "invoice"])
        .arg(&directory)
        .arg("--server")
        .arg(&server));

    assert_failure(&output);
    assert!(stderr(&output).contains("server answered 500"));
}

#[test]
fn publish_rejects_an_invalid_success_response() {
    let temp = temp();
    let directory = init_template(temp.path(), "publish-invalid-response");

    let server = server("200 OK", r#"{"not":"a published version"}"#);

    let output = run(document()
        .args(["template", "publish", "invoice"])
        .arg(&directory)
        .arg("--server")
        .arg(&server));

    assert_failure(&output);
}

#[test]
fn publish_fails_when_the_server_cannot_be_reached() {
    let temp = temp();
    let directory = init_template(temp.path(), "publish-offline");

    // Port zero cannot be used as an HTTP destination.
    let output = run(document()
        .args(["template", "publish", "invoice"])
        .arg(&directory)
        .arg("--server")
        .arg("http://127.0.0.1:0"));

    assert_failure(&output);
}

#[test]
fn publish_rejects_malformed_example_data() {
    let temp = temp();
    let directory = init_template(temp.path(), "publish-json");

    fs::write(directory.join("example/data.json"), b"{ nope")
        .expect("failed to corrupt example data");

    let output = run(document()
        .args(["template", "publish", "invoice"])
        .arg(&directory));

    assert_failure(&output);
}

#[test]
fn publish_rejects_a_malformed_brand() {
    for brand in ["acme", "acme@", "acme@latest", "@1"] {
        let output = run(document().args([
            "template",
            "publish",
            "invoice",
            "./invoice",
            "--brand",
            brand,
        ]));

        assert_failure(&output);
        assert!(stderr(&output).contains("expected `<id>@<version>`"));
    }
}

#[test]
fn publish_accepts_explicit_data() {
    let temp = temp();
    let directory = init_template(temp.path(), "publish-explicit-data");
    let data = temp.path().join("custom.json");

    fs::copy(directory.join("example/data.json"), &data).expect("failed to copy example data");

    let server = server(
        "200 OK",
        r#"{"version":1,"content_hash":"0123456789abcdef0123456789abcdef"}"#,
    );

    let output = run(document()
        .args(["template", "publish", "invoice"])
        .arg(&directory)
        .arg("--data")
        .arg(&data)
        .arg("--server")
        .arg(&server));

    assert_success(&output);
}

// -----------------------------------------------------------------------------
// IDs of templates and brands
// -----------------------------------------------------------------------------

/// An ID goes into the URL as it is, so `a?b` would name `a`.
#[test]
fn an_invalid_id_is_refused_before_anything_is_sent() {
    let temp = temp();
    let template = init_template(temp.path(), "template");
    let brand = init_brand(temp.path(), "brand");
    let (template, brand) = (path_str(&template), path_str(&brand));

    let listener = TcpListener::bind("127.0.0.1:0").expect("failed to bind test server");
    listener
        .set_nonblocking(true)
        .expect("failed to make the listener non-blocking");
    let server = format!(
        "http://{}",
        listener.local_addr().expect("listener has no address")
    );

    let refuse = |args: &[&str]| {
        let output = run(document().args(args).args(["--server", &server]));
        let stderr = stderr(&output);

        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(
            stderr.contains("an ID consists of 1 to 64 ASCII letters, digits, `-` and `_`"),
            "{args:?}: {stderr}"
        );
    };

    let too_long = "a".repeat(65);

    for id in ["a?b", "a/b", "a.b", "a b", "", &too_long] {
        refuse(&["template", "publish", id, template]);
        refuse(&["template", "get", id, "1"]);
        refuse(&["brand", "publish", id, brand]);
        refuse(&["brand", "get", id, "1"]);

        // Without an ID, the value is not `<id>@<version>` at all.
        if !id.is_empty() {
            let selected = format!("{id}@1");
            refuse(&[
                "template", "publish", "invoice", template, "--brand", &selected,
            ]);
        }
    }

    let error = listener.accept().expect_err("a request reached the server");
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
}

// -----------------------------------------------------------------------------
// template list
// -----------------------------------------------------------------------------

#[test]
fn list_prints_pretty_json() {
    let server = server("200 OK", r#"[{"id":"invoice","versions":[1,2]}]"#);

    let output = run(document()
        .env("DOCUMENT_TOKEN", "")
        .args(["template", "list", "--server"])
        .arg(&server));

    assert_success(&output);
    assert!(stdout(&output).contains("\"invoice\""));
}

#[test]
fn list_uses_a_configured_token() {
    let server = server("200 OK", "[]");

    let output = run(document()
        .env("DOCUMENT_TOKEN", "test-token")
        .args(["template", "list", "--server"])
        .arg(&server));

    assert_success(&output);
}

#[test]
fn list_rejects_invalid_json() {
    let server = server("200 OK", "not json");

    let output = run(document()
        .args(["template", "list", "--server"])
        .arg(&server));

    assert_failure(&output);
}

#[test]
fn list_fails_on_server_error() {
    let server = server("500 Internal Server Error", r#"{"error":"broken"}"#);

    let output = run(document()
        .args(["template", "list", "--server"])
        .arg(&server));

    assert_failure(&output);
    assert!(stderr(&output).contains("server answered 500"));
}

#[test]
fn list_fails_when_server_is_unreachable() {
    let output = run(document().args(["template", "list", "--server", "http://127.0.0.1:0"]));

    assert_failure(&output);
}

// -----------------------------------------------------------------------------
// template get
// -----------------------------------------------------------------------------

#[test]
fn get_prints_a_manifest() {
    let server = server(
        "200 OK",
        r#"{"template_id":"invoice","version":3,"files":[]}"#,
    );

    let output = run(document()
        .args(["template", "get", "invoice", "3", "--server"])
        .arg(&server));

    assert_success(&output);
    assert!(stdout(&output).contains("\"version\": 3"));
}

#[test]
fn get_rejects_invalid_json() {
    let server = server("200 OK", "not json");

    let output = run(document()
        .args(["template", "get", "invoice", "1", "--server"])
        .arg(&server));

    assert_failure(&output);
}

#[test]
fn get_fails_on_server_error() {
    let server = server("404 Not Found", r#"{"error":"missing"}"#);

    let output = run(document()
        .args(["template", "get", "invoice", "99", "--server"])
        .arg(&server));

    assert_failure(&output);
}

// -----------------------------------------------------------------------------
// compile
// -----------------------------------------------------------------------------

#[test]
fn compile_writes_an_explicit_output() {
    let temp = temp();
    let directory = init_template(temp.path(), "compile");
    let pdf = temp.path().join("result.pdf");

    let output = run(document()
        .arg("compile")
        .arg(directory.join("main.typ"))
        .arg("--output")
        .arg(&pdf));

    assert_success(&output);
    assert!(pdf.is_file());
    assert!(stdout(&output).contains("COMPILED"));
}

#[test]
fn compile_uses_the_default_output_name() {
    let temp = temp();
    let directory = init_template(temp.path(), "default-output");

    let output = run(document()
        .current_dir(temp.path())
        .arg("compile")
        .arg(directory.join("main.typ")));

    assert_success(&output);
    assert!(temp.path().join("main.pdf").is_file());
}

/// Inside the template directory, `main.typ` has no directory of its own.
#[test]
fn compile_works_inside_the_template_directory() {
    let temp = temp();
    let directory = init_template(temp.path(), "inside");

    let output = run(document()
        .current_dir(&directory)
        .args(["compile", "main.typ"]));

    assert_success(&output);
    assert!(directory.join("main.pdf").is_file());
}

#[test]
fn compile_fails_for_a_missing_input() {
    let temp = temp();

    let output = run(document()
        .arg("compile")
        .arg(temp.path().join("missing.typ")));

    assert_failure(&output);
}

#[test]
fn compile_rejects_malformed_example_data() {
    let temp = temp();
    let directory = init_template(temp.path(), "compile-json");

    fs::write(directory.join("example/data.json"), b"{ nope")
        .expect("failed to corrupt example data");

    let output = run(document().arg("compile").arg(directory.join("main.typ")));

    assert_failure(&output);
}

#[test]
fn compile_rejects_broken_typst() {
    let temp = temp();
    let directory = init_template(temp.path(), "compile-typst");

    fs::write(directory.join("main.typ"), "#definitely-does-not-exist()")
        .expect("failed to corrupt template");

    let output = run(document().arg("compile").arg(directory.join("main.typ")));

    assert_failure(&output);
}

#[test]
fn compile_fails_when_output_is_a_directory() {
    let temp = temp();
    let directory = init_template(temp.path(), "compile-output");
    let output_directory = temp.path().join("output");

    fs::create_dir(&output_directory).expect("failed to create output directory");

    let output = run(document()
        .arg("compile")
        .arg(directory.join("main.typ"))
        .arg("--output")
        .arg(&output_directory));

    assert_failure(&output);
}

#[test]
fn compile_fails_without_a_filename() {
    let output = run(document().arg("compile").arg(".."));

    assert_failure(&output);
}

#[test]
fn compile_fails_without_a_parent_directory() {
    let output = run(document().arg("compile").arg("/"));

    assert_failure(&output);
}

#[test]
fn compile_fails_for_a_missing_directory() {
    let temp = temp();

    let output = run(document()
        .arg("compile")
        .arg(temp.path().join("nope").join("main.typ")));

    assert_failure(&output);
}

#[cfg(unix)]
#[test]
fn compile_fails_when_the_example_data_is_unreadable() {
    use std::os::unix::fs::PermissionsExt;

    let temp = temp();
    let directory = init_template(temp.path(), "unreadable-example");
    let path = directory.join("example/data.json");

    fs::set_permissions(&path, fs::Permissions::from_mode(0o000))
        .expect("failed to drop permissions");

    let output = run(document().arg("compile").arg(directory.join("main.typ")));

    assert_failure(&output);
    assert!(stderr(&output).contains("data.json` could not be read"));
}

#[test]
fn compile_works_without_example_data() {
    let temp = temp();
    let directory = temp.path().join("no-data");

    fs::create_dir(&directory).expect("failed to create directory");
    fs::write(directory.join("main.typ"), "= Nothing to fill in")
        .expect("failed to write template");

    let output = run(document()
        .current_dir(&directory)
        .arg("compile")
        .arg(directory.join("main.typ")));

    assert_success(&output);
}

#[test]
fn compile_prints_warnings() {
    let temp = temp();
    let directory = temp.path().join("warns");

    fs::create_dir(&directory).expect("failed to create directory");
    fs::write(
        directory.join("main.typ"),
        "#set text(font: \"No Such Font\")\n= Heading",
    )
    .expect("failed to write template");

    let output = run(document()
        .current_dir(&directory)
        .arg("compile")
        .arg(directory.join("main.typ")));

    assert_success(&output);
    assert!(stderr(&output).contains("warning:"));
}

#[test]
fn compile_rejects_a_non_utf8_source_file() {
    let temp = temp();
    let directory = init_template(temp.path(), "not-utf8");

    fs::write(directory.join("broken.typ"), [0xff, 0xfe, 0xfd])
        .expect("failed to write invalid utf-8");

    let output = run(document().arg("compile").arg(directory.join("main.typ")));

    assert_failure(&output);
}

// -----------------------------------------------------------------------------
// Language
// -----------------------------------------------------------------------------

/// A template without data that states `languages`.
fn template_with_languages(parent: &Path, languages: &[&str], source: &str) -> PathBuf {
    let directory = parent.join("letter");

    fs::create_dir_all(&directory).expect("failed to create template");
    fs::write(directory.join("main.typ"), source).expect("failed to write template");
    fs::write(
        directory.join("template.json"),
        serde_json::json!({ "languages": languages }).to_string(),
    )
    .expect("failed to write template settings");

    directory
}

#[test]
fn compile_writes_every_language_or_the_given_one() {
    let temp = temp();
    let template = temp.path().join("documents/invoice");
    let brand = init_brand(temp.path(), "documents/brand");

    assert_success(&run(&mut init_invoice(&template, &brand)));

    for (args, expected) in [
        (&[][..], &["main.de.pdf", "main.en.pdf"][..]),
        (&["--lang", "en"], &["main.en.pdf"]),
        (&["--output", "x.pdf"], &["x.de.pdf", "x.en.pdf"]),
        (&["--output", "x.pdf", "--lang", "en"], &["x.en.pdf"]),
        (&["--output", "x.out", "--lang", "de"], &["x.de.pdf"]),
    ] {
        let directory = tempfile::tempdir().expect("failed to create output directory");

        let output = run(document()
            .current_dir(directory.path())
            .arg("compile")
            .arg(template.join("main.typ"))
            .args(args));

        assert_success(&output);

        let written = read_files(directory.path());
        assert_eq!(
            written
                .keys()
                .map(|path| path_str(path))
                .collect::<Vec<_>>(),
            expected,
            "{args:?}"
        );

        for name in expected {
            let title = if name.ends_with(".de.pdf") {
                "Rechnung"
            } else {
                "Invoice"
            };
            let text = pdf_text(&directory.path().join(name));

            assert!(text.contains(title), "{args:?}, {name}:\n{text}");
            assert!(stdout(&output).contains(&format!("COMPILED {name}")));
        }
    }
}

#[test]
fn compile_keeps_a_dotted_name_before_the_language() {
    let temp = temp();
    let template = template_with_languages(temp.path(), &["de", "en"], "Hello");
    let output_directory = temp.path().join("output");

    fs::rename(template.join("main.typ"), template.join("letter.v2.typ"))
        .expect("failed to rename the entrypoint");
    fs::create_dir(&output_directory).expect("failed to create output directory");

    for (args, expected) in [
        (&[][..], ["letter.v2.de.pdf", "letter.v2.en.pdf"]),
        (&["--output", "x.v2.pdf"], ["x.v2.de.pdf", "x.v2.en.pdf"]),
    ] {
        let output = run(document()
            .current_dir(&output_directory)
            .arg("compile")
            .arg(template.join("letter.v2.typ"))
            .args(args));

        assert_success(&output);

        for name in expected {
            assert!(output_directory.join(name).is_file(), "{args:?}: {name}");
        }
    }
}

#[test]
fn compile_refuses_a_language_the_template_does_not_offer() {
    let temp = temp();
    let invoice = temp.path().join("documents/invoice");
    let brand = init_brand(temp.path(), "documents/brand");
    let output_directory = temp.path().join("output");

    assert_success(&run(&mut init_invoice(&invoice, &brand)));
    fs::create_dir(&output_directory).expect("failed to create output directory");

    for (template, lang, problem) in [
        (
            invoice,
            "fr",
            "the template does not offer `fr`, only `de`, `en`",
        ),
        (
            init_template(temp.path(), "minimal"),
            "de",
            "the template does not offer `de`: it states no `languages` in `template.json`",
        ),
    ] {
        let output = run(document()
            .current_dir(&output_directory)
            .arg("compile")
            .arg(template.join("main.typ"))
            .args(["--lang", lang]));

        assert_failure(&output);
        assert!(stderr(&output).contains(problem), "{}", stderr(&output));
        assert_eq!(read_files(&output_directory), BTreeMap::new());
    }
}

#[test]
fn check_and_compile_fail_if_one_language_fails() {
    for languages in [["en", "de"], ["de", "en"]] {
        let temp = temp();
        let template = template_with_languages(
            temp.path(),
            &languages,
            r#"#assert(sys.inputs.lang != "en", message: "no English")"#,
        );
        let files = read_files(temp.path());

        let check = run(document().args(["template", "check"]).arg(&template));
        let compile = run(document()
            .current_dir(temp.path())
            .arg("compile")
            .arg(template.join("main.typ")));

        for output in [&check, &compile] {
            assert_failure(output);
            assert!(
                stderr(output)
                    .lines()
                    .any(|line| line.starts_with("error: `en`: ") && line.contains("no English")),
                "{languages:?}: {}",
                stderr(output)
            );
        }

        assert!(stdout(&check).contains("FAILED  letter (1 errors)"));
        assert_eq!(read_files(temp.path()), files);
    }
}

#[test]
fn check_counts_the_warnings_of_every_language() {
    let temp = temp();
    let template = template_with_languages(
        temp.path(),
        &["de", "en"],
        "#set text(font: \"No Such Font\")\n= Heading",
    );

    let output = run(document().args(["template", "check"]).arg(&template));

    assert_success(&output);
    assert!(stdout(&output).contains(" 2 warnings)"));

    for lang in ["de", "en"] {
        assert!(
            stderr(&output).contains(&format!("warning: `{lang}`: ")),
            "{}",
            stderr(&output)
        );
    }
}

// -----------------------------------------------------------------------------
// Styling
//
// stdout is a pipe under test, so the colour path is never taken by default --
// `CLICOLOR_FORCE` is what a CI with colour enabled sets, and it is the only
// way to see the styled branch from out here.
// -----------------------------------------------------------------------------

#[test]
fn a_verdict_is_coloured_when_forced() {
    let temp = temp();
    let directory = init_template(temp.path(), "coloured");

    let output = run(document()
        .env("CLICOLOR_FORCE", "1")
        .args(["template", "check"])
        .arg(&directory));

    assert_success(&output);
    assert!(
        stdout(&output).contains('\u{1b}'),
        "the label is not styled"
    );
}

#[test]
fn a_failed_verdict_is_coloured_when_forced() {
    let temp = temp();
    let directory = init_template(temp.path(), "coloured-failure");

    fs::remove_file(directory.join("main.typ")).expect("failed to remove the entrypoint");

    let output = run(document()
        .env("CLICOLOR_FORCE", "1")
        .args(["template", "check"])
        .arg(&directory));

    assert_failure(&output);
    assert!(
        stdout(&output).contains('\u{1b}'),
        "the label is not styled"
    );
}

#[cfg(unix)]
fn invalid_utf8_path() -> PathBuf {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    PathBuf::from(OsStr::from_bytes(&[0xff, 0xfe]))
}

#[cfg(unix)]
#[test]
fn check_rejects_a_non_utf8_entrypoint() {
    let temp = temp();
    let directory = init_template(temp.path(), "check-utf8");

    let output = run(document()
        .args(["template", "check"])
        .arg(&directory)
        .arg("--entrypoint")
        .arg(invalid_utf8_path()));

    assert_failure(&output);
}

#[cfg(unix)]
#[test]
fn hash_rejects_a_non_utf8_entrypoint() {
    let temp = temp();
    let directory = init_template(temp.path(), "hash-utf8");

    let output = run(document()
        .args(["template", "hash"])
        .arg(&directory)
        .arg("--entrypoint")
        .arg(invalid_utf8_path()));

    assert_failure(&output);
}

#[cfg(unix)]
#[test]
fn publish_rejects_a_non_utf8_entrypoint() {
    let temp = temp();
    let directory = init_template(temp.path(), "publish-utf8");

    let output = run(document()
        .args(["template", "publish", "invoice"])
        .arg(&directory)
        .arg("--entrypoint")
        .arg(invalid_utf8_path()));

    assert_failure(&output);
}

#[test]
fn check_fails_for_a_missing_directory() {
    let temp = temp();

    let output = run(document()
        .args(["template", "check"])
        .arg(temp.path().join("nope")));

    assert_failure(&output);
}

#[test]
fn publish_fails_for_a_missing_directory() {
    let temp = temp();

    let output = run(document()
        .args(["template", "publish", "invoice"])
        .arg(temp.path().join("nope")));

    assert_failure(&output);
}

#[test]
fn check_prints_warnings() {
    let temp = temp();
    let directory = init_template(temp.path(), "check-warns");

    fs::write(
        directory.join("main.typ"),
        "#set text(font: \"No Such Font\")\n= Heading",
    )
    .expect("failed to write template");

    let output = run(document().args(["template", "check"]).arg(&directory));

    assert_success(&output);
    assert!(stderr(&output).contains("warning:"));
}

/// A template can be both wrong and noisy, and the verdict has to carry both.
#[test]
fn a_broken_template_still_reports_its_warnings() {
    let temp = temp();
    let directory = init_template(temp.path(), "warns-and-fails");

    fs::write(
        directory.join("main.typ"),
        "#set text(font: \"No Such Font\")\n#definitely-does-not-exist()",
    )
    .expect("failed to write template");

    let output = run(document().args(["template", "check"]).arg(&directory));

    assert_failure(&output);
    assert!(stderr(&output).contains("warning:"));
    assert!(stderr(&output).contains("error:"));
}

#[test]
fn check_rejects_a_non_utf8_source_file() {
    let temp = temp();
    let directory = init_template(temp.path(), "check-not-utf8");

    fs::write(directory.join("broken.typ"), [0xff, 0xfe, 0xfd])
        .expect("failed to write invalid utf-8");

    let output = run(document().args(["template", "check"]).arg(&directory));

    assert_failure(&output);
}

#[cfg(unix)]
#[test]
fn publish_fails_when_the_example_data_is_unreadable() {
    use std::os::unix::fs::PermissionsExt;

    let temp = temp();
    let directory = init_template(temp.path(), "publish-unreadable");
    let path = directory.join("example/data.json");

    fs::set_permissions(&path, fs::Permissions::from_mode(0o000))
        .expect("failed to drop permissions");

    let output = run(document()
        .args(["template", "publish", "invoice"])
        .arg(&directory));

    assert_failure(&output);
    assert!(stderr(&output).contains("data.json` could not be read"));
}

#[test]
fn publish_handles_a_non_array_errors_field() {
    let temp = temp();
    let directory = init_template(temp.path(), "publish-odd-errors");

    let server = server("422 Unprocessable Entity", r#"{"errors":"just a string"}"#);

    let output = run(document()
        .args(["template", "publish", "invoice"])
        .arg(&directory)
        .arg("--server")
        .arg(&server));

    assert_failure(&output);
    assert!(stderr(&output).contains("server answered 422"));
}

#[test]
fn check_rejects_invalid_worker_configuration() {
    let temp = temp();
    let directory = init_template(temp.path(), "invalid-workers-check");

    let output = run(document()
        .env("DOCUMENT_WORKERS", "invalid")
        .args(["template", "check"])
        .arg(&directory));

    assert_failure(&output);
    assert!(stderr(&output).contains("invalid DOCUMENT_WORKERS"));
}

#[test]
fn init_compile_rejects_invalid_worker_configuration() {
    let temp = temp();
    let directory = temp.path().join("invalid-workers-init");

    let output = run(document()
        .env("DOCUMENT_WORKERS", "invalid")
        .args(["template", "init"])
        .arg(&directory)
        .arg("--compile"));

    assert_failure(&output);
    assert!(stderr(&output).contains("invalid DOCUMENT_WORKERS"));
}

#[test]
fn worker_rejects_an_invalid_frame() {
    let mut child = document()
        .arg("worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn worker");

    child
        .stdin
        .take()
        .expect("worker stdin")
        .write_all(&u32::MAX.to_le_bytes())
        .expect("write frame");

    let output = child.wait_with_output().expect("wait for worker");

    assert_failure(&output);
    assert!(stderr(&output).contains("framing error"));
}

#[test]
fn compile_times_out() {
    let temp = temp();
    let directory = temp.path().join("timeout");

    fs::create_dir_all(&directory).expect("create template directory");

    fs::write(
        directory.join("main.typ"),
        r"
#let sum = 0.0
#for x in range(1, 10000000) {
  for y in range(1, 10) {
    sum += calc.sqrt(x * y)
  }
}
#sum
",
    )
    .expect("write template");

    let output = run(document().arg("compile").arg(directory.join("main.typ")));

    assert_failure(&output);

    let err = stderr(&output);

    assert!(
        err.contains("compile exceeded its limits"),
        "expected compile limit failure, stderr:\n{err}"
    );
}

#[test]
fn worker_rejects_undecodable_job() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    const EXE: &str = env!("CARGO_BIN_EXE_document");

    let mut child = Command::new(EXE)
        .arg("worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("failed to start worker");

    let payload = b"not json";
    let length = u32::try_from(payload.len()).expect("payload fits in frame");

    let stdin = child.stdin.as_mut().expect("worker stdin is piped");
    stdin
        .write_all(&length.to_le_bytes())
        .expect("write frame length");
    stdin.write_all(payload).expect("write frame payload");

    drop(child.stdin.take());

    let status = child.wait().expect("wait for worker");

    assert!(!status.success());
}

#[test]
fn compile_reports_an_invalid_worker_count() {
    let temp = temp();
    let directory = init_template(temp.path(), "bad-workers");

    let output = run(document()
        .env("DOCUMENT_WORKERS", "nope")
        .arg("compile")
        .arg(directory.join("main.typ")));

    assert_failure(&output);
    assert!(stderr(&output).contains("invalid DOCUMENT_WORKERS"));
}

/// `template init` with the invoice template and a brand.
fn init_invoice(directory: &Path, brand: &Path) -> Command {
    let mut command = document();

    command
        .args(["template", "init"])
        .arg(directory)
        .args(["--template", "invoice", "--brand"])
        .arg(brand);

    command
}

/// Every file below `directory` by its relative path.
fn read_files(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut directories = vec![directory.to_owned()];

    while let Some(current) = directories.pop() {
        for entry in fs::read_dir(current).expect("failed to read directory") {
            let path = entry.expect("failed to read directory entry").path();

            if path.is_dir() {
                directories.push(path);
            } else {
                let name = path.strip_prefix(directory).expect("outside the directory");
                files.insert(
                    name.to_owned(),
                    fs::read(&path).expect("failed to read file"),
                );
            }
        }
    }

    files
}

fn repository_invoice() -> BTreeMap<PathBuf, Vec<u8>> {
    read_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/templates/invoice"))
}

/// The repository has its brand two levels above the template.
#[test]
fn init_writes_the_invoice_template_of_the_repository() {
    let temp = temp();
    let directory = temp.path().join("documents/sales/invoice");
    let brand = temp.path().join("documents/brand");

    let output = run(&mut init_invoice(&directory, &brand));

    assert_success(&output);
    assert_eq!(read_files(&directory), repository_invoice());

    // The invoice template is the one that has to stay valid. The first step
    // creates the brand, which does not exist yet.
    let publish = run_local_steps(&output, temp.path());

    let directory = directory.display().to_string();
    let brand = brand.display().to_string();
    assert_eq!(
        publish,
        [
            vec!["brand", "publish", "acme", &brand],
            vec![
                "template", "publish", "invoice", &directory, "--brand", "acme@1",
            ],
        ]
    );
}

#[test]
fn init_adapts_the_invoice_template_to_the_place_of_the_brand() {
    let temp = temp();
    let directory = temp.path().join("documents/invoice");
    let brand = init_brand(temp.path(), "documents/brand");

    assert_success(&run(&mut init_invoice(&directory, &brand)));

    let expected: BTreeMap<_, _> = repository_invoice()
        .into_iter()
        .map(|(path, content)| {
            let content = String::from_utf8(content).expect("a template file is not utf-8");
            (
                path,
                content.replace("../../brand", "../brand").into_bytes(),
            )
        })
        .collect();

    assert_eq!(read_files(&directory), expected);

    let output = run(document()
        .arg("compile")
        .arg(directory.join("main.typ"))
        .arg("--output")
        .arg(temp.path().join("out.pdf")));

    assert_success(&output);
}

#[test]
fn init_names_the_brand_only_in_the_entrypoint_and_the_settings() {
    for (template, brand_path) in [
        ("documents/invoice", "../brand"),
        ("documents/sales/invoice", "../../brand"),
    ] {
        let temp = temp();
        let directory = temp.path().join(template);
        let brand = init_brand(temp.path(), "documents/brand");

        assert_success(&run(&mut init_invoice(&directory, &brand)));
        assert_success(&run(document().args(["template", "check"]).arg(&directory)));

        let files = read_files(&directory);

        assert_eq!(
            files.keys().map(|path| path_str(path)).collect::<Vec<_>>(),
            [
                "example/data.json",
                "format.typ",
                "lang/de.json",
                "lang/en.json",
                "layout.typ",
                "main.typ",
                "template.json",
            ]
        );

        let naming_the_brand: Vec<_> = files
            .iter()
            .filter(|(_, content)| String::from_utf8_lossy(content).contains(brand_path))
            .map(|(path, _)| path_str(path))
            .collect();

        assert_eq!(naming_the_brand, ["main.typ", "template.json"]);
    }
}

#[test]
fn the_built_in_templates_describe_only_themselves() {
    let files = read_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/templates"));

    assert!(files.contains_key(Path::new("invoice/main.typ")));
    assert!(files.contains_key(Path::new("minimal/main.typ")));

    for (path, content) in files {
        let content = String::from_utf8(content)
            .expect("a template file is not utf-8")
            .to_lowercase();

        for word in [
            "engine", "factur", "host", "inject", "rust", "server", "xml", "zugferd",
        ] {
            assert!(
                !content.contains(word),
                "{} contains `{word}`",
                path.display()
            );
        }
    }
}

/// Only the entrypoint reads the inputs. `set image(height: ...)` is allowed,
/// because it reads nothing.
#[test]
fn the_invoice_layout_and_formatters_read_no_files() {
    let files = repository_invoice();

    for name in ["format.typ", "layout.typ"] {
        let source = std::str::from_utf8(&files[Path::new(name)]).expect("not utf-8");

        for access in ["../", "image(\"", "json(", "read(", "#import", "#include"] {
            assert!(!source.contains(access), "{name} contains `{access}`");
        }
    }
}

/// The template reads plain data, not a request around it.
#[test]
fn only_the_invoice_entrypoint_reads_the_example_data() {
    let mut reading = Vec::new();

    for (path, content) in repository_invoice() {
        let name = path.display().to_string();
        let content = String::from_utf8(content).expect("a template file is not utf-8");

        for term in ["request", "__data"] {
            assert!(!name.contains(term), "{name} contains `{term}`");
            assert!(!content.contains(term), "{name} contains `{term}`");
        }

        if content.contains("example/data.json") {
            reading.push(name);
        }
    }

    assert_eq!(reading, ["main.typ"]);
}

/// `document` attaches the XML itself, so nothing may suggest code for it, or a
/// request that asks for it.
#[test]
fn the_invoice_template_and_the_documentation_show_no_code_for_the_xml() {
    let mut texts: Vec<_> = repository_invoice()
        .into_iter()
        .map(|(path, content)| {
            let content = String::from_utf8(content).expect("a template file is not utf-8");
            (path.display().to_string(), content)
        })
        .collect();

    texts.push((
        "README.md".to_owned(),
        include_str!("../README.md").to_owned(),
    ));

    for command in [
        &[][..],
        &["compile"],
        &["serve"],
        &["brand"],
        &["template"],
        &["template", "check"],
        &["template", "init"],
        &["template", "publish"],
    ] {
        let output = run(document().args(command).arg("--help"));

        assert_success(&output);
        texts.push((format!("{command:?} --help"), stdout(&output)));
    }

    for (name, text) in texts {
        for term in [
            "has_xml",
            "pdf.attach",
            "request.attachment",
            "\"document\":",
            "`document` block",
        ] {
            assert!(!text.contains(term), "{name} contains `{term}`");
        }
    }
}

#[test]
fn init_writes_the_same_brand_path_from_every_directory() {
    let temp = temp();
    let sales = temp.path().join("documents/sales");

    fs::create_dir_all(&sales).expect("failed to create directory");

    for (current_dir, directory, brand) in [
        (temp.path(), "documents/sales/invoice", "./documents/brand"),
        (&sales, "quote", "../brand"),
    ] {
        assert_success(&run(
            init_invoice(Path::new(directory), Path::new(brand)).current_dir(current_dir)
        ));
    }

    assert_eq!(
        read_files(&sales.join("invoice")),
        read_files(&sales.join("quote"))
    );
    assert_eq!(
        fs::read_to_string(sales.join("invoice/template.json"))
            .expect("failed to read template settings"),
        "{\n  \"brand\": \"../../brand\",\n  \"languages\": [\"de\", \"en\"],\n  \"profile\": \"en16931\",\n  \"type\": \"invoice\"\n}\n"
    );
}

/// One level and the most levels a template can lie below the directory that
/// contains the brand.
#[test]
fn init_writes_the_settings_of_an_invoice_template_at_every_depth() {
    for (template, brand_path) in [
        ("documents/invoice", "../brand"),
        (
            "documents/sales/europe/germany/invoice",
            "../../../../brand",
        ),
    ] {
        let temp = temp();
        let directory = temp.path().join(template);
        let brand = init_brand(temp.path(), "documents/brand");

        assert_success(&run(&mut init_invoice(&directory, &brand)));

        let settings: serde_json::Value = serde_json::from_slice(
            &fs::read(directory.join("template.json")).expect("failed to read template settings"),
        )
        .expect("the template settings are not json");

        assert_eq!(
            settings,
            serde_json::json!({
                "brand": brand_path,
                "languages": ["de", "en"],
                "profile": "en16931",
                "type": "invoice",
            })
        );
        assert_success(&run(document().args(["template", "check"]).arg(&directory)));
    }
}

/// The quote has to be escaped in `template.json` and in the Typst sources.
#[cfg(unix)]
#[test]
fn init_escapes_the_name_of_the_brand() {
    let temp = temp();
    let directory = temp.path().join("documents/invoice");
    let brand = init_brand(temp.path(), "documents/acme\"");

    let output = run(init_invoice(&directory, &brand).arg("--compile"));

    assert_success(&output);
    assert!(directory.join("invoice.de.pdf").is_file());
    assert!(directory.join("invoice.en.pdf").is_file());
}

#[test]
fn init_refuses_a_brand_the_template_cannot_name() {
    for (directory, brand) in [
        ("documents/invoice", "documents/sales/brand"),
        ("documents/invoice", "documents/invoice/brand"),
        ("documents/brand/invoice", "documents/brand"),
        ("documents/invoice", "documents/__data"),
    ] {
        let temp = temp();

        let output = run(&mut init_invoice(
            &temp.path().join(directory),
            &temp.path().join(brand),
        ));

        assert_failure(&output);
        assert!(
            stderr(&output).contains(&format!("{brand}`: `brand` in `template.json` must lead"))
        );
        assert_eq!(read_files(temp.path()), BTreeMap::new());
    }
}

#[test]
fn init_writes_the_settings_of_a_minimal_template_with_a_brand() {
    let temp = temp();
    let directory = temp.path().join("documents/sales/quote");

    let output = run(document()
        .args(["template", "init"])
        .arg(&directory)
        .arg("--brand")
        .arg(temp.path().join("documents/brand")));

    assert_success(&output);

    let mut expected = read_files(&init_template(temp.path(), "plain"));
    expected.insert(
        PathBuf::from("template.json"),
        b"{\n  \"brand\": \"../../brand\"\n}\n".to_vec(),
    );

    assert_eq!(read_files(&directory), expected);
}

/// Runs the commands `template init` prints under `next:` through a shell, as
/// a user would paste them. Those that need a server are not run: their
/// arguments are returned as the shell splits them.
fn run_local_steps(init: &Output, current_dir: &Path) -> Vec<Vec<String>> {
    let printed = stdout(init);
    let (_, steps) = printed
        .split_once("next:\n")
        .expect("init prints no next steps");

    let (publish, local): (Vec<_>, Vec<_>) =
        steps.lines().partition(|step| step.contains(" publish "));

    let shell = |document: &str, step: &str| {
        let output = run(Command::new("sh")
            .current_dir(current_dir)
            .env("EXE", EXE)
            .arg("-c")
            .arg(format!("document() {{ {document}; }}\n{step}")));

        assert_success(&output);
        output
    };

    for step in local {
        shell(r#""$EXE" "$@""#, step);
    }

    assert!(current_dir.join("main.de.pdf").is_file());

    publish
        .into_iter()
        .map(|step| {
            stdout(&shell(r#"printf '%s\n' "$@""#, step))
                .lines()
                .map(ToOwned::to_owned)
                .collect()
        })
        .collect()
}

#[test]
fn init_requires_a_brand_for_the_invoice_template() {
    let temp = temp();
    let directory = temp.path().join("invoice");

    let output = run(document()
        .args(["template", "init"])
        .arg(&directory)
        .args(["--template", "invoice"]));

    assert_failure(&output);
    assert!(stderr(&output).contains("add `--brand <directory>`"));
    assert!(!directory.exists());
}

#[test]
fn init_defaults_to_the_minimal_template() {
    let temp = temp();
    let directory = init_template(temp.path(), "default");

    assert!(directory.join("main.typ").is_file());
    assert!(!directory.join("layout.typ").exists());
}

#[test]
fn init_rejects_an_unknown_template() {
    let temp = temp();

    let output = run(document()
        .args(["template", "init"])
        .arg(temp.path().join("bad"))
        .args(["--template", "definitely-not-a-template"]));

    assert_failure(&output);
}

// -----------------------------------------------------------------------------
// Brand
// -----------------------------------------------------------------------------

fn init_brand(parent: &Path, name: &str) -> PathBuf {
    let directory = parent.join(name);

    assert_success(&run(document().args(["brand", "init"]).arg(&directory)));

    directory
}

/// Reads and names the brand at `documents/brand`, two levels above.
fn branded_template(parent: &Path) -> PathBuf {
    let directory = parent.join("documents/sales/invoice");

    fs::create_dir_all(&directory).expect("failed to create template");
    fs::write(
        directory.join("main.typ"),
        "#json(\"../../brand/identity.json\").business.name\n#image(\"../../brand/logo.svg\")",
    )
    .expect("failed to write template");
    name_brand(&directory, "../../brand");

    directory
}

/// The text of the first page.
fn pdf_text(path: &Path) -> String {
    lopdf::Document::load(path)
        .expect("failed to load pdf")
        .extract_text(&[1])
        .expect("failed to extract text")
}

/// Writes `template.json` into `directory`.
fn name_brand(directory: &Path, brand: &str) {
    fs::write(
        directory.join("template.json"),
        serde_json::json!({ "brand": brand }).to_string(),
    )
    .expect("failed to write template settings");
}

/// Every command that reads a template. No server is running, so `publish` can
/// only fail with the expected message if it checks before it uploads.
fn template_commands(template: &Path) -> Vec<Command> {
    let mut commands = Vec::new();

    for args in [&["check"][..], &["hash"], &["publish", "invoice"]] {
        let mut command = document();
        command.arg("template").args(args).arg(template);
        commands.push(command);
    }

    let mut compile = document();
    compile.arg("compile").arg(template.join("main.typ"));
    commands.push(compile);

    commands
}

fn check_with_brand(template: &Path, brand: &Path) -> Output {
    run(document()
        .args(["template", "check"])
        .arg(template)
        .arg("--brand")
        .arg(brand))
}

/// Breaks a fresh brand and returns what `template check` reports about it.
fn brand_error(break_brand: impl FnOnce(&Path)) -> String {
    let temp = temp();
    let brand = init_brand(temp.path(), "brand");
    break_brand(&brand);

    let output = check_with_brand(&branded_template(temp.path()), &brand);

    assert_failure(&output);
    stderr(&output)
}

#[test]
fn brand_init_refuses_to_replace_either_file() {
    for (name, other) in [("identity.json", "logo.svg"), ("logo.svg", "identity.json")] {
        let temp = temp();

        fs::write(temp.path().join(name), "mine").expect("failed to write existing file");

        let output = run(document().args(["brand", "init"]).arg(temp.path()));

        assert_failure(&output);
        assert!(stderr(&output).contains(&format!("{name} already exists")));
        assert_eq!(
            fs::read_to_string(temp.path().join(name)).expect("failed to read existing file"),
            "mine"
        );
        assert!(!temp.path().join(other).exists());
    }
}

#[test]
fn brand_check_passes_for_a_valid_brand() {
    let temp = temp();
    let brand = init_brand(temp.path(), "brand");

    let hash = run(document().args(["brand", "hash"]).arg(&brand));
    assert_success(&hash);

    let output = run(document().args(["brand", "check"]).arg(&brand));
    assert_success(&output);
    assert!(stdout(&output).contains(&format!(
        "{} {} (2 files)",
        brand.display(),
        &stdout(&hash)[..12]
    )));
}

/// No server is running, so the message proves that `publish` checks the brand
/// before it uploads.
#[test]
fn an_invalid_brand_fails_every_command_that_reads_it() {
    let temp = temp();
    let brand = init_brand(temp.path(), "brand");

    fs::write(brand.join("logo.svg"), "<html></html>").expect("failed to write logo");

    for command in [&["check"][..], &["hash"], &["publish", "acme"]] {
        let output = run(document().arg("brand").args(command).arg(&brand));

        assert_failure(&output);
        assert!(stderr(&output).contains("logo.svg`: not an SVG image"));
    }
}

#[test]
fn compile_renders_two_brands_with_one_template() {
    let temp = temp();
    let template = branded_template(temp.path());
    let first = init_brand(temp.path(), "first");
    let second = init_brand(temp.path(), "second");

    let identity =
        fs::read_to_string(second.join("identity.json")).expect("failed to read identity");
    fs::write(
        second.join("identity.json"),
        identity.replace("Example Company Ltd", "Another Company Ltd"),
    )
    .expect("failed to write identity");

    for (brand, name) in [
        (first, "Example Company Ltd"),
        (second, "Another Company Ltd"),
    ] {
        let pdf = brand.with_extension("pdf");

        assert_success(&run(document()
            .arg("compile")
            .arg(template.join("main.typ"))
            .arg("--brand")
            .arg(&brand)
            .arg("--output")
            .arg(&pdf)));

        let text = pdf_text(&pdf);

        assert!(text.contains(name), "expected `{name}`, page text:\n{text}");
    }
}

#[test]
fn the_invoice_footer_shows_the_vat_id_or_the_tax_number() {
    let temp = temp();
    let brand = init_brand(temp.path(), "documents/brand");
    let template = temp.path().join("documents/sales/invoice");
    let pdf = temp.path().join("invoice.pdf");

    assert_success(&run(&mut init_invoice(&template, &brand)));

    // This profile allows a business with neither number.
    fs::write(
        template.join("template.json"),
        serde_json::json!({
            "brand": "../../brand",
            "languages": ["de", "en"],
            "profile": "basic",
            "type": "invoice",
        })
        .to_string(),
    )
    .expect("failed to write template settings");

    let identity = fs::read(brand.join("identity.json")).expect("failed to read identity");
    let mut identity: serde_json::Value =
        serde_json::from_slice(&identity).expect("failed to parse identity");
    identity["business"]
        .as_object_mut()
        .expect("business is not an object")
        .remove("vat_id");

    let vat_id = "DE123456789";
    let tax_number = "12/345/67890";
    let cases = [
        (serde_json::json!({ "vat_id": vat_id }), Some("vat_id")),
        (
            serde_json::json!({ "vat_id": vat_id, "tax_number": tax_number }),
            Some("vat_id"),
        ),
        (
            serde_json::json!({ "tax_number": tax_number }),
            Some("tax_number"),
        ),
        (
            serde_json::json!({ "vat_id": null, "tax_number": tax_number }),
            Some("tax_number"),
        ),
        (serde_json::json!({}), None),
        (
            serde_json::json!({ "vat_id": null, "tax_number": null }),
            None,
        ),
    ];

    let repository = repository_invoice();

    for language in ["de", "en"] {
        let strings = &repository[Path::new(&format!("lang/{language}.json"))];
        let strings: serde_json::Value =
            serde_json::from_slice(strings).expect("failed to parse strings");

        for (numbers, expected) in &cases {
            let mut identity = identity.clone();
            identity["business"]
                .as_object_mut()
                .expect("business is not an object")
                .extend(numbers.as_object().expect("not an object").clone());
            fs::write(brand.join("identity.json"), identity.to_string())
                .expect("failed to write identity");

            assert_success(&run(document()
                .arg("compile")
                .arg(template.join("main.typ"))
                .args(["--lang", language])
                .arg("--output")
                .arg(&pdf)));

            let text = pdf_text(&pdf.with_extension(format!("{language}.pdf")));

            for (key, number) in [("vat_id", vat_id), ("tax_number", tax_number)] {
                let label = strings[key].as_str().expect("missing label");

                if *expected == Some(key) {
                    let line = format!("{label} {number}");
                    assert!(
                        text.contains(&line),
                        "{language}, {numbers}: expected `{line}`, page text:\n{text}"
                    );
                } else {
                    assert!(
                        !text.contains(label),
                        "{language}, {numbers}: unexpected `{label}`, page text:\n{text}"
                    );
                }
            }
        }
    }
}

/// `template check` and `compile`. The PDFs of `compile` go to `current_dir`.
fn local_renders(template: &Path, current_dir: &Path) -> [Command; 2] {
    let mut check = document();
    check.args(["template", "check"]).arg(template);

    let mut compile = document();
    compile.arg("compile").arg(template.join("main.typ"));

    [check, compile].map(|mut command| {
        command.current_dir(current_dir);
        command
    })
}

fn has_pdf(directory: &Path) -> bool {
    fs::read_dir(directory)
        .expect("failed to read directory")
        .map(|entry| entry.expect("failed to read entry").path())
        .any(|path| path.extension().is_some_and(|extension| extension == "pdf"))
}

#[test]
fn check_and_compile_refuse_an_invoice_template_without_example_data() {
    let temp = temp();
    let brand = init_brand(temp.path(), "documents/brand");
    let template = temp.path().join("documents/sales/invoice");

    assert_success(&run(&mut init_invoice(&template, &brand)));
    fs::remove_file(template.join("example/data.json")).expect("failed to remove data");

    for mut command in local_renders(&template, temp.path()) {
        let output = run(&mut command);

        assert_failure(&output);
        assert_eq!(stderr(&output), "error: missing field `number`\n");
    }

    assert!(!has_pdf(temp.path()));
}

#[test]
fn check_and_compile_refuse_a_brand_the_profile_does_not_allow() {
    let temp = temp();
    let brand = init_brand(temp.path(), "documents/brand");
    let valid = init_brand(temp.path(), "valid");
    let template = temp.path().join("documents/sales/invoice");

    assert_success(&run(&mut init_invoice(&template, &brand)));

    let identity = fs::read(brand.join("identity.json")).expect("failed to read identity");
    let mut identity: serde_json::Value =
        serde_json::from_slice(&identity).expect("failed to parse identity");
    let business = identity["business"]
        .as_object_mut()
        .expect("business is not an object");
    business.remove("vat_id");
    business.remove("tax_number");
    fs::write(brand.join("identity.json"), identity.to_string()).expect("failed to write identity");

    for mut command in local_renders(&template, temp.path()) {
        let output = run(&mut command);

        assert_failure(&output);
        assert!(
            stderr(&output).contains("vat_id"),
            "unexpected error: {}",
            stderr(&output)
        );
        assert!(!has_pdf(temp.path()));
    }

    for mut command in local_renders(&template, temp.path()) {
        assert_success(&run(command.arg("--brand").arg(&valid)));
    }

    assert!(has_pdf(temp.path()));
}

#[test]
fn a_plain_document_has_a_fixed_date_in_check_and_the_current_one_in_compile() {
    for (condition, check_succeeds) in [("== 1970", true), ("> 1970", false)] {
        let temp = temp();
        let template = temp.path().join("plain");

        fs::create_dir(&template).expect("failed to create template");
        fs::write(
            template.join("main.typ"),
            format!("#assert(datetime.today().year() {condition})\nDated"),
        )
        .expect("failed to write template");

        let [mut check, mut compile] = local_renders(&template, temp.path());

        assert_eq!(
            run(&mut check).status.success(),
            check_succeeds,
            "check {condition}"
        );
        assert_eq!(
            run(&mut compile).status.success(),
            !check_succeeds,
            "compile {condition}"
        );
    }
}

#[test]
fn check_accepts_a_brand_and_ignores_its_hidden_files() {
    let temp = temp();
    let brand = init_brand(temp.path(), "brand");

    fs::write(brand.join(".DS_Store"), "ignored").expect("failed to write hidden file");

    let output = check_with_brand(&branded_template(temp.path()), &brand);

    assert_success(&output);
    assert!(stdout(&output).contains("PASSED"));
}

#[test]
fn check_and_compile_read_the_brand_the_template_names() {
    let temp = temp();
    let template = branded_template(temp.path());
    let named = temp.path().join("documents/brand");
    let other = init_brand(temp.path(), "other");
    let files = read_files(&template);

    let hash = run(document().args(["template", "hash"]).arg(&template));
    assert_success(&hash);
    let verdict = format!("PASSED  invoice {} (2 files,", &stdout(&hash)[..12]);

    let check = || {
        let mut command = document();
        command.args(["template", "check"]).arg(&template);
        command
    };
    let compile = || {
        let mut command = document();
        command
            .arg("compile")
            .arg(template.join("main.typ"))
            .arg("--output")
            .arg(temp.path().join("out.pdf"));
        command
    };

    // First the directory is missing, then its logo is invalid.
    for problem in ["brand`: ", "logo.svg`: not an SVG image"] {
        for command in [&mut check(), &mut compile()] {
            let output = run(command);

            assert_failure(&output);
            assert!(stderr(&output).contains(problem), "{}", stderr(&output));
        }

        let output = run(&mut check());

        assert!(stderr(&output).contains("error: `../../brand"));
        assert!(stdout(&output).contains("FAILED  invoice (1 errors)"));

        let output = run(check().arg("--brand").arg(&other));

        assert_success(&output);
        assert!(stdout(&output).contains(&verdict));
        assert_success(&run(compile().arg("--brand").arg(&other)));

        if !named.exists() {
            init_brand(temp.path(), "documents/brand");
            fs::write(named.join("logo.svg"), "<html></html>").expect("failed to write logo");
        }
    }

    fs::remove_dir_all(&named).expect("failed to remove brand");
    init_brand(temp.path(), "documents/brand");

    let output = run(&mut check());

    assert_success(&output);
    assert!(stdout(&output).contains(&verdict));
    assert_success(&run(&mut compile()));
    assert_eq!(read_files(&template), files);

    // The place of the template is no part of its hash.
    fs::rename(temp.path().join("documents"), temp.path().join("moved"))
        .expect("failed to move documents");

    let output = run(document()
        .args(["template", "check"])
        .arg(temp.path().join("moved/sales/invoice")));

    assert_success(&output);
    assert!(stdout(&output).contains(&verdict));
}

#[test]
fn a_misplaced_brand_is_refused_by_every_command() {
    let temp = temp();
    let template = branded_template(temp.path());
    let existing = init_brand(temp.path(), "documents/brand");
    init_brand(temp.path(), "documents/sales/brand");
    init_brand(temp.path(), "documents/__data");

    for brand in [
        path_str(&existing),
        "../../sales/brand",
        "./brand",
        "..",
        "../../__data",
    ] {
        name_brand(&template, brand);

        let mut commands = template_commands(&template);

        // The option replaces the brand, not the rule for its place.
        for mut command in template_commands(&template) {
            let arguments: Vec<_> = command.get_args().collect();

            if arguments.contains(&"check".as_ref()) || arguments.contains(&"compile".as_ref()) {
                command.arg("--brand").arg(&existing);
                commands.push(command);
            }
        }

        for command in &mut commands {
            let output = run(command);

            assert_failure(&output);
            assert!(
                stderr(&output)
                    .contains(&format!("`{brand}`: `brand` in `template.json` must lead")),
                "{command:?}: {}",
                stderr(&output)
            );
        }
    }
}

#[test]
fn invalid_settings_are_refused_by_every_command() {
    const LANGUAGES: &str = "`languages` must list one or more distinct languages";

    let temp = temp();
    let template = branded_template(temp.path());

    init_brand(temp.path(), "documents/brand");

    for (settings, problem) in [
        (r#"{"brands":"../../brand"}"#, "unknown field `brands`"),
        (
            r#"{"brand":"../../brand","profile":"basic","type":"letter"}"#,
            "unknown variant `letter`, expected `invoice`",
        ),
        (
            r#"{"brand":"../../brand","profile":"extended","type":"invoice"}"#,
            "unknown variant `extended`, expected one of `minimum`, `basic`, `en16931`",
        ),
        (
            r#"{"brand":"../../brand","type":"invoice"}"#,
            "`type` needs `profile`",
        ),
        (
            r#"{"profile":"basic","type":"invoice"}"#,
            "`type` needs `brand`",
        ),
        (
            r#"{"brand":"../../brand","profile":"basic"}"#,
            "`profile` needs `type`",
        ),
        (
            r#"{"languages":"de"}"#,
            "invalid type: string \"de\", expected a sequence",
        ),
        (r#"{"languages":[]}"#, LANGUAGES),
        (r#"{"languages":["de","de"]}"#, LANGUAGES),
        (r#"{"languages":["DE"]}"#, LANGUAGES),
        (r#"{"languages":["deu"]}"#, LANGUAGES),
    ] {
        fs::write(template.join("template.json"), settings)
            .expect("failed to write template settings");

        for command in &mut template_commands(&template) {
            let output = run(command);

            assert_failure(&output);
            assert!(
                stderr(&output).contains(&format!("template.json`: {problem}")),
                "{command:?}: {}",
                stderr(&output)
            );
        }
    }
}

/// Nothing is found by searching directories.
#[test]
fn a_brand_the_template_does_not_name_changes_nothing() {
    let temp = temp();
    let template = init_template(temp.path(), "documents/invoice");

    let check_and_hash = || {
        ["check", "hash"].map(|command| {
            let output = run(document().args(["template", command]).arg(&template));

            assert_success(&output);
            stdout(&output)
        })
    };

    let before = check_and_hash();
    let brand = init_brand(temp.path(), "documents/brand");

    assert_eq!(check_and_hash(), before);

    let output = check_with_brand(&template, &brand);

    assert_failure(&output);
    assert!(stderr(&output).contains("the template names no brand: add `brand`"));
}

#[test]
fn check_hints_at_the_missing_settings() {
    let temp = temp();
    let template = branded_template(temp.path());

    init_brand(temp.path(), "documents/brand");
    fs::remove_file(template.join("template.json")).expect("failed to remove template settings");

    let output = run(document().args(["template", "check"]).arg(&template));

    assert_failure(&output);
    assert!(stderr(&output).contains("to read a brand, add `brand` to `template.json`"));
}

/// The settings, the data, and every path start beside the entrypoint.
#[test]
fn check_reads_the_brand_and_the_data_of_a_nested_entrypoint() {
    let temp = temp();
    let template = temp.path().join("documents/invoice");
    let source = template.join("src");

    init_brand(temp.path(), "documents/brand");
    init_brand(&template, "brand");
    fs::create_dir_all(source.join("example")).expect("failed to create template");
    fs::write(source.join("example/data.json"), r#"{"title":"Nested"}"#)
        .expect("failed to write example data");
    fs::write(
        source.join("main.typ"),
        "#json(\"example/data.json\").title\n#image(\"../../brand/logo.svg\")",
    )
    .expect("failed to write template");

    let check = || {
        run(document()
            .args(["template", "check"])
            .arg(&template)
            .args(["--entrypoint", "src/main.typ"]))
    };

    name_brand(&source, "../../brand");
    assert_success(&check());

    // Inside the template directory.
    name_brand(&source, "../brand");
    let output = check();

    assert_failure(&output);
    assert!(stderr(&output).contains("`../brand`: `brand` in `template.json` must lead"));
}

#[test]
fn a_missing_brand_directory_fails() {
    let error =
        brand_error(|brand| fs::remove_dir_all(brand).expect("failed to remove brand directory"));

    assert!(error.contains("brand`: "));
}

#[test]
fn a_missing_brand_file_fails() {
    for name in ["identity.json", "logo.svg"] {
        let error = brand_error(|brand| {
            fs::remove_file(brand.join(name)).expect("failed to remove brand file");
        });

        assert!(error.contains(&format!("{name}`: file is missing")));
    }
}

#[test]
fn a_malformed_identity_fails() {
    let error = brand_error(|brand| {
        fs::write(brand.join("identity.json"), "{ nope").expect("failed to write identity");
    });

    assert!(error.contains("identity.json`: key must be a string"));
}

#[test]
fn an_invalid_identity_fails() {
    let error = brand_error(|brand| {
        let path = brand.join("identity.json");
        let identity = fs::read_to_string(&path).expect("failed to read identity");

        fs::write(path, identity.replace("\"DE\"", "\"Germany\""))
            .expect("failed to write identity");
    });

    assert!(error.contains("identity.json`: `business.address.country` is not"));
}

#[test]
fn a_logo_that_is_not_an_svg_image_fails() {
    let error = brand_error(|brand| {
        fs::write(brand.join("logo.svg"), "<html></html>").expect("failed to write logo");
    });

    assert!(error.contains("logo.svg`: not an SVG image"));
}

/// An empty directory, because reading the files alone would miss it.
#[test]
fn an_additional_brand_entry_fails() {
    let error = brand_error(|brand| {
        fs::create_dir(brand.join("fonts")).expect("failed to create directory");
    });

    assert!(error.contains("fonts`: a brand contains only the files"));

    let error = brand_error(|brand| {
        fs::rename(brand.join("identity.json"), brand.join("issuer.json"))
            .expect("failed to rename identity");
    });

    assert!(error.contains("issuer.json`: a brand contains only the files"));
}

#[test]
fn a_brand_file_over_the_size_limit_fails() {
    let error = brand_error(|brand| {
        fs::write(brand.join("logo.svg"), vec![b' '; 8 * 1024 * 1024 + 1])
            .expect("failed to write logo");
    });

    assert!(error.contains("logo.svg` exceeds the per-file limit"));
}

/// The link leads to a valid logo, so only the link can be the reason.
#[cfg(unix)]
#[test]
fn a_symlink_in_a_brand_fails() {
    let outside = temp();
    let logo = outside.path().join("valid.svg");

    let error = brand_error(|brand| {
        fs::rename(brand.join("logo.svg"), &logo).expect("failed to move logo");
        std::os::unix::fs::symlink(&logo, brand.join("logo.svg")).expect("failed to link logo");
    });

    assert!(error.contains("illegal virtual path"));
    assert!(error.contains("logo.svg"));
}
