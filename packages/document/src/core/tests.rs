//! Engine tests.
//!
//! In their own file because they carry template fixtures and would otherwise
//! double the length of the module they exercise. Still a child module, not an
//! integration test: `Compilation` is deliberately not exported from `core`, so
//! nothing outside this tree can reach it.

use std::path::PathBuf;

use super::{
    DocumentKind, DocumentSpec, Error, IDENTITY, Identity, Invoice, Profile,
    engine::{CompileError, Engine, RenderOptions},
    files::Files,
    finalize_pdf,
};

fn template_root(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("assets")
        .join("templates")
        .join(name)
}

/// Loads a template the same way the CLI and the server do.
///
/// Deliberately not a bespoke walker: reading the bundle through the real code
/// path means these tests also cover which files are excluded from it.
fn template(name: &str) -> Files {
    Files::read_dir(&template_root(name), "main.typ")
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// The invoice template with the sample brand, which it needs to render.
fn invoice() -> Files {
    let mut files = template("invoice");

    files
        .add_brand(&template_root("invoice"), None)
        .unwrap_or_else(|error| panic!("{error}"));

    files
}

/// The render data a template ships for local work, as the host would inject
/// it. Only the `data` half is passed to the engine -- the rest of the request
/// is context the engine derives itself.
fn request_data(name: &str) -> serde_json::Value {
    let path = template_root(name).join("__data/request.json");

    let request: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display())),
    )
    .unwrap_or_else(|error| panic!("{}: {error}", path.display()));

    request["data"].clone()
}

/// The starter template, the one `template init` writes and the container
/// serves. Testing it here means a broken example cannot ship unnoticed.
#[test]
fn renders_the_example() {
    let mut engine = Engine::new();

    match engine.render(
        &template("minimal"),
        Some(&request_data("minimal")),
        None,
        &RenderOptions::default(),
    ) {
        Ok(document) => {
            assert!(document.pdf.starts_with(b"%PDF"), "not a pdf");

            for warning in &document.warnings {
                println!("warning: {warning}");
            }
        }
        Err(error) => panic!("{error:#?}"),
    }
}

#[test]
fn renders_the_invoice() {
    let mut engine = Engine::new();

    match engine.render(
        &invoice(),
        Some(&request_data("invoice")),
        None,
        &RenderOptions::default(),
    ) {
        Ok(document) => {
            assert!(document.pdf.starts_with(b"%PDF"), "not a pdf");
            std::fs::write("target/test-invoice.pdf", &document.pdf).unwrap();
        }
        Err(error) => panic!("{error:#?}"),
    }
}

/// The sample request with one untaxed line of 100.00 per category and reason.
/// Checked like the server checks it, so the tests only render valid invoices.
fn untaxed_invoice(entries: &[(&str, &str)]) -> serde_json::Value {
    let mut data = request_data("invoice");
    let net = format!("{}.00", entries.len() * 100);

    data["customer"]["vat_id"] = "DE987654321".into();
    data["lines"] = entries
        .iter()
        .map(|(category, reason)| {
            serde_json::json!({
                "name": "Service",
                "quantity": "1",
                "unit": "LS",
                "unit_price": "100.00",
                "net": "100.00",
                "tax": { "category": category, "rate": "0", "exemption_reason": reason },
            })
        })
        .collect();
    data["totals"] = serde_json::json!({
        "net": net,
        "tax": "0.00",
        "gross": net,
        "due": net,
        "breakdown": entries
            .iter()
            .map(|(category, reason)| {
                serde_json::json!({
                    "category": category,
                    "rate": "0",
                    "net": "100.00",
                    "tax": "0.00",
                    "exemption_reason": reason,
                })
            })
            .collect::<Vec<_>>(),
    });

    let identity = std::fs::read(template_root("invoice").join("../../brand").join(IDENTITY))
        .expect("failed to read identity");
    let identity: Identity = serde_json::from_slice(&identity).expect("failed to parse identity");

    serde_json::from_value::<Invoice>(data.clone())
        .expect("failed to parse invoice")
        .validate(&identity, Profile::En16931)
        .unwrap_or_else(|error| panic!("{:?}", error.problems));

    data
}

fn render_invoice(data: &serde_json::Value) -> Vec<u8> {
    Engine::new()
        .render(&invoice(), Some(data), None, &RenderOptions::default())
        .unwrap_or_else(|error| panic!("{error:#?}"))
        .pdf
}

fn invoice_text(data: &serde_json::Value) -> String {
    lopdf::Document::load_mem(&render_invoice(data))
        .expect("failed to load pdf")
        .extract_text(&[1])
        .expect("failed to extract text")
}

#[test]
fn the_invoice_shows_each_exemption_reason_once_below_the_summary() {
    let cases = [
        (vec![("E", "Exempt service")], vec!["Exempt service"]),
        (
            vec![("E", "No VAT charged"), ("O", "No VAT charged")],
            vec!["No VAT charged"],
        ),
        (
            vec![("E", "Exempt service"), ("G", "Export delivery")],
            vec!["Exempt service", "Export delivery"],
        ),
        (
            vec![("AE", "Liability shifted"), ("E", "Exempt service")],
            vec!["Exempt service"],
        ),
    ];

    for (entries, reasons) in cases {
        let text = invoice_text(&untaxed_invoice(&entries));
        let (_, below) = text.split_once("Gesamt").expect("missing summary");

        for reason in reasons {
            assert_eq!(text.matches(reason).count(), 1, "{entries:?}:\n{text}");
            assert!(below.contains(reason), "{entries:?}:\n{text}");
        }

        assert!(!text.contains("Liability shifted"), "{entries:?}:\n{text}");
    }
}

#[test]
fn the_invoice_shows_an_exemption_reason_as_given() {
    let reason = r#"*A* _b_ #c $d$ -- "e" 'f' <g> & § 4"#;
    let text = invoice_text(&untaxed_invoice(&[("E", reason)]));

    assert!(text.contains(reason), "expected `{reason}`:\n{text}");
}

/// The reason a standard rate carries is printed like any other.
#[test]
fn the_invoice_shows_the_reason_of_a_taxed_entry() {
    let mut data = request_data("invoice");
    data["totals"]["breakdown"][0]["exemption_reason"] = "Special scheme".into();

    assert!(invoice_text(&data).contains("Special scheme"));
}

#[test]
fn an_invoice_without_a_reason_to_show_stays_the_same() {
    let sample = request_data("invoice");

    for reason in [serde_json::Value::Null, "".into()] {
        let mut data = sample.clone();
        data["totals"]["breakdown"][0]["exemption_reason"] = reason;

        assert_eq!(render_invoice(&sample), render_invoice(&data));
    }

    assert_eq!(
        render_invoice(&untaxed_invoice(&[("AE", "Liability shifted")])),
        render_invoice(&untaxed_invoice(&[("AE", "Another reason")])),
        "reverse charge must keep its own note"
    );
}

/// Missing data is a compile error, not a silently empty document.
#[test]
fn rejects_missing_data() {
    let mut engine = Engine::new();

    let result = engine.render(
        &invoice(),
        None::<&serde_json::Value>,
        None,
        &RenderOptions::default(),
    );

    assert!(
        matches!(result, Err(CompileError::Template { .. })),
        "a template without data must fail to compile"
    );
}

/// The guard for the archival path: embedded fonts plus a fixed timestamp must
/// produce byte-identical output. If this ever fails, something host-dependent
/// crept back in.
#[test]
fn output_is_deterministic() {
    let mut engine = Engine::new();
    let options = RenderOptions::default();
    let data = request_data("invoice");
    let files = invoice();

    let first = engine
        .render(&files, Some(&data), None, &options)
        .unwrap()
        .pdf;

    let second = engine
        .render(&files, Some(&data), None, &options)
        .unwrap()
        .pdf;

    assert_eq!(
        first, second,
        "identical input must produce identical bytes"
    );
}

/// The example directory carries its request file for local editing, but it is
/// not part of what gets published.
#[test]
fn request_file_stays_out_of_the_bundle() {
    let files = template("invoice");

    assert!(
        !files.content.contains_key("__data/request.json"),
        "the injected request must not travel in the bundle"
    );
}

#[test]
fn finalize_pdf_maps_metadata_error() {
    let spec = DocumentSpec {
        kind: DocumentKind::Invoice,
        profile: Profile::Minimum,
    };

    let result = finalize_pdf(b"not a pdf".to_vec(), Some(&spec));

    assert!(matches!(result, Err(Error::Internal(_))));
}

#[test]
fn profile_display_uses_conformance_level() {
    assert_eq!(Profile::Minimum.to_string(), "MINIMUM");
    assert_eq!(Profile::Basic.to_string(), "BASIC");
    assert_eq!(Profile::En16931.to_string(), "EN 16931");
}
