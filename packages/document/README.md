# document

![Version](https://img.shields.io/badge/version-0.1.0-blue)
![Coverage](https://img.shields.io/badge/coverage-100%25-brightgreen)
![Clippy](https://img.shields.io/badge/clippy-pedantic-brightgreen)
![MSRV](https://img.shields.io/badge/rust-1.92%2B-orange)
![License](https://img.shields.io/badge/license-BSD--3--Clause-blue)

**Documents you can prove.**

A reproducible document production toolchain built around an embedded Typst engine.

```text
Template workflow                         Document production

template init
     ↓
template check
     ↓                               ┌─────────────────┐
template publish ── publish once ──→ │ document server │
                                     │                 │
JSON ─────────────── render many ──→ │                 │ ── produce many → PDF
JSON ──────────────────────────────→ │                 │ ────────────────→ PDF
JSON ──────────────────────────────→ │                 │ ────────────────→ PDF
                                     └─────────────────┘
```

**Build and validate a template once, publish it to the server, then turn JSON into documents at scale.**

Templates are checked against local data before publishing. Published versions are immutable, every render is pinned to an explicit template version, fonts are embedded, and timestamps are explicit.

With the same template bundle, data, render profile, and renderer build, `document` produces the same PDF bytes — locally, in CI, and in production.

One static binary. No Chromium, no system fonts, no network.

Built for documents that must remain explainable years later: invoices, records, notices, reports, and other long-lived artifacts.

## Quick start

```console
cargo install document
document template init ./hello
```

That writes a starter template — an entrypoint and its local data — and leaves you
a directory to edit. Check it before it goes anywhere:

```console
document template check ./hello
```

```
PASSED  hello d08f007a6566 (1 files, 10515 bytes, 0 warnings)
```

Exit code `0` when it renders, `1` when it does not, with the compiler
diagnostics on stderr. That is the CI gate.

Then start the server and publish it:

```console
document serve --listen 127.0.0.1:8080
document template publish hello ./hello
```

```
PUBLISHED  hello v1 (d08f007a6566)
```

Publishing first validates the template: it renders the example data in
`example/data.json` exactly like a real request and stores no PDF. A published
version is never overwritten; republishing identical content returns the existing
version instead of minting a new one.

Rendering it takes data only:

```console
curl -X POST localhost:8080/templates/hello/1/render \
  -H 'content-type: application/json' \
  -d '{"title": "Hello", "message": "An example message."}' \
  -o hello.pdf
```

For previews there is `POST /render`, which takes template and data together
and stores nothing.

## Templates

A template is a directory. Templates that share a [brand](#brands) lie below the
directory that contains it, at most 4 levels deep:

```text
documents/
  brand/                    identity.json, logo.svg
  invoice/
  sales/invoice/
    example/data.json       example data, for editing locally and for the
                            validation at publish
    format.typ              the formatters for dates, amounts and rates
    lang/                   de.json, en.json: the texts of the page
    layout.typ              the building blocks of the page
    main.typ                the entrypoint: reads the inputs and composes the page
    template.json           the settings: the brand, the languages and the kind of document
  sales/quote/
```

Everything that varies per document travels in the request. Layout and texts
live in the template. The identity and the logo come from the brand. Templates
and brands have immutable versions, so neither can drift between renders.

Data arrives as a value, never as syntax:

```typst
#let data = json("example/data.json")
```

That removes the entire escaping bug class — a customer name containing `&`
cannot break the document, because it never becomes part of the source.
Missing or malformed data is a compile error, so a mistake fails loudly instead
of rendering an empty field.

At render time the server puts the data of the request at that path, beside the
entrypoint, so the template reads the same file locally and in production.
`archival`, `brand` and `lang` are reserved at the top level of a request and are
not data. `__data/` is reserved for `document`.

`entrypoint` defaults to `main.typ` and only needs naming for file sets with
several roots. Each uploaded part's filename becomes its path inside the
bundle, so `#import "layout.typ"` resolves and subdirectories survive. A template
consists only of files ending in `.gif`, `.jpeg`, `.jpg`, `.json`, `.png`, `.svg`,
`.typ` or `.webp`. The CLI leaves out any other file, and the server refuses it.

A template reaches nothing outside its own file set and its brand: no file system
resolver, no package resolver, no network. Not providing them *is* the sandbox.
Compiles run in pooled worker processes, because a runaway Typst loop cannot be
cancelled from inside its own thread.

A template lists its languages in `template.json`, for example
`"languages": ["de", "en"]`, and reads the one to render from `sys.inputs.lang`.
`lang` in a request selects one of them, and without it the first one applies.

Two templates ship in the binary. `--template minimal` is the default and needs
no brand; `--template invoice` is a complete Factur-X invoice and requires
`--brand`.

## Brands

A brand is a directory with exactly two files, `identity.json` (`business` and
`payment`: your company, your bank details) and `logo.svg`. Hidden files are
ignored; anything else, an invalid identity, or a logo that is not an SVG image is
an error. `document brand init` writes an example and never replaces an existing
file.

A template names its brand in `template.json`, beside the entrypoint, and reads it
by the same relative path:

```json
{ "brand": "../../brand" }
```

```typst
#let identity = json("../../brand/identity.json")

#identity.business.name
#image("../../brand/logo.svg")
```

The path leads 1 to 4 levels above the template directory and then
into exactly one directory, which cannot be named `__data`. Every command and the
server apply this rule. Nothing is found by searching: a template without
`template.json`, or without `brand` in it, has no brand.

Plain Typst, or an editor with `documents/` as its root, renders the same files:

```console
typst compile --root ./documents ./documents/sales/invoice/main.typ
```

`--brand` of `template check` and `compile` replaces the brand for one run, in the
place that `template.json` names.

The brand is not part of the published template, whose files are named relative to
the template directory.

The server stores brands next to templates, each with its own ID and immutable
versions. A brand and a template may share an ID.

| Endpoint | Answer |
|---|---|
| `POST /brands/{id}` | 201 with `brand_id`, `version` and `content_hash`; 422 with `accepted: false` and the reason for an invalid brand |
| `GET /brands` | every brand with its versions |
| `GET /brands/{id}/{version}` | the manifest of one version, or 404 |

The upload is multipart with one `file` part for each of the two files. The server
checks the files and the identity but does not decode the logo; only the CLI checks
that it is an SVG image. Publishing known content returns its existing version.

### Rendering with a published brand

From an empty directory, create a brand and a template that names it, and check
both:

```console
document brand init ./documents/brand
document template init ./documents/sales/invoice --template invoice --brand ./documents/brand
document template check ./documents/sales/invoice
```

Publish both. `--brand` now names the published brand for the validation. It is not
stored with the template:

```console
document brand publish acme ./documents/brand
document template publish invoice ./documents/sales/invoice --brand acme@1
```

Every render then names the brand and its version, so one template serves several
businesses:

```console
jq '.brand = {id: "acme", version: 1}' \
  ./documents/sales/invoice/example/data.json > request.json

curl -fsS -X POST localhost:8080/templates/invoice/1/render \
  -H 'content-type: application/json' \
  -d @request.json \
  -o invoice.pdf
```

A render answers 422 if the template names a brand and the request selects none, or
one that does not exist. A template without a brand ignores `brand` in the request.
A publish answers 422 for the same reasons, and for an invalid `template.json`, and
stores nothing.

## Invoices

`document` generates the Factur-X XML itself. The template names a profile and you
send invoice data; the server validates the data against that profile, builds the XML,
embeds it, and writes the XMP metadata that makes the result a ZUGFeRD invoice
rather than a PDF with a file stuck to it.

[Rendering with a published brand](#rendering-with-a-published-brand) shows every
step from an empty directory to the finished invoice.

A template states in `template.json` that it produces invoices:

```json
{
  "brand": "../../brand",
  "profile": "en16931",
  "type": "invoice"
}
```

`profile` is `minimum`, `basic` or `en16931`, and a template without `type` produces
a plain document.

The request carries the brand next to the data:

```json
{
  "brand": { "id": "acme", "version": 1 },
  "number": "2026-0042",
  "issued": "2026-08-13"
}
```

Business and payment details are not in the request. The page and the XML both
read them from the identity of the selected brand, so they cannot name different
businesses.

A template contains no code for the XML: `document` attaches it to every invoice
as `factur-x.xml`. An invoice template that attaches a file with this name itself is
refused by `template check` and `document compile`, and with 422 at publish.
Other attachments are kept.

`template check` and `document compile` check the example data like the server, with
the identity of the local brand. `compile` writes the PDF the server renders.

An invoice is always rendered as PDF/A-3b with a fixed timestamp —
that is the container attachments require, so you never have to ask for it.

`minimum`, `basic` and `en16931` are implemented and each validates against
Mustangproject. Note that MINIMUM and BASIC WL are not valid invoices for
German VAT purposes and do not satisfy the e-invoicing mandate (BMF, October
2024) — they count as booking aids. Use `basic` at minimum, `en16931` for the
full data set.

## CLI

One binary, whether you are editing a template or running the service.

| | |
|---|---|
| `document template init <dir> [--template minimal\|invoice] [--compile] [--brand <dir>]` | write a built-in template that names the brand, and render it with `--compile` |
| `document template check <dir> [--brand <dir>]` | compile against the data, and check the data of an invoice, exit 0 or 1 |
| `document template hash <dir>` | the bundle's content address |
| `document template publish <id> <dir> [--brand <id>@<version>]` | validate it with the example data and store it as a new version |
| `document template list` | what is published |
| `document template get <id> <version>` | the manifest of one version |
| `document brand init <dir>` | write an example identity and logo |
| `document brand check <dir>` | check the identity and logo, exit 0 or 1 |
| `document brand hash <dir>` | the brand's content address |
| `document brand publish <id> <dir>` | upload it as a new version |
| `document brand list` | what is published |
| `document brand get <id> <version>` | the manifest of one version |
| `document compile <entrypoint> [--brand <dir>] [--lang <language>]` | render locally, no server: one PDF per language, or only the given one; checks the data of an invoice too |
| `document serve` | the HTTP service |

`hash` is what makes the claim at the top checkable. It prints the same address
the server derives at publish time, so a bundle on disk can be matched against
a published version without uploading it:

```console
test "$(document template hash ./hello)" \
   = "$(document template get hello 1 | jq -r .content_hash)"
```

`DOCUMENT_TOKEN` and `--server` apply to every command that talks to a server.

## Configuration

```dotenv
DOCUMENT_TOKEN=
DOCUMENT_DATA_DIR=./data

DOCUMENT_S3_BUCKET=documents
DOCUMENT_S3_REGION=eu-central-1
DOCUMENT_S3_ENDPOINT=https://s3.example.com
DOCUMENT_S3_ACCESS_KEY_ID=
DOCUMENT_S3_SECRET_ACCESS_KEY=
```

Storage holds published templates, brands, and archived renders. A bucket wins when
configured, then a data directory, otherwise memory — and memory means nothing
survives a restart, which the server says out loud on startup. A bucket that
*is* configured but unreachable is a hard failure at startup rather than a
surprise on the first archival render. Anything unset falls back to the
standard `AWS_*` variables.

Built on `object_store`, so S3, R2, MinIO, Garage and Hetzner should work.
Version numbers are claimed with a conditional put, so the backend has to
support it — `document` has been exercised against RustFS.

## Security

With `DOCUMENT_TOKEN` set, every endpoint except the health probes requires
`Authorization: Bearer <token>`. Unset, the service is open — fine behind a
private network or a proxy that authenticates, a footgun anywhere else. The
token is hashed at startup and compared as a hash, so its plaintext does not
outlive the boot and the comparison leaks no timing.

Templates are sandboxed by omission: the compilation environment provides no
file system resolver, no package resolver and no network, so a template reaches
nothing beyond the files handed to it. Absolute paths, `..`, and
[reserved paths](#templates) are rejected before compilation, and compiles run in
worker processes so a runaway loop cannot take the service with it. A memory limit
is **not** enforced in-process — `setrlimit` needs `unsafe`, which this crate
forbids. Set it in your deployment.

A brand's `identity.json` is published, and a published version is never deleted.
Put your own business details there, not a real customer record. The example data
in `example/data.json` is sent to the server for the validation, but not stored.

## Performance

Release build, 8 physical cores / 16 threads, WSL2. Renders of the `invoice`
template — layout only, without the Factur-X path, which adds XML generation,
embedding and the XMP patch on top. Storage was memory-backed.
Two runs per level after a 10 s warm-up, averaged.

| Concurrency | req/s | avg | p50 | p95 | p99 |
| --- | --- | --- | --- | --- | --- |
| 1 | 437 | 2.3 ms | 2.1 ms | 3.3 ms | 4.8 ms |
| 4 | 1167 | 3.4 ms | 2.6 ms | 6.3 ms | 11.0 ms |
| 8 | 1367 | 5.8 ms | 4.5 ms | 12.0 ms | 22.8 ms |
| 16 | 1592 | 10.0 ms | 9.0 ms | 18.7 ms | 27.3 ms |
| 32 | 1534 | 20.9 ms | 18.9 ms | 33.4 ms | 50.2 ms |

Throughput peaks at the thread count and falls off past it, where the queue
costs more than the parallelism buys. Latency grows, nothing fails: no errors
across any run.

## Status

**Working**

- Both render paths: published templates by id and version, and ad-hoc renders that store nothing
- Byte-identical output for the same bundle, data, profile and renderer build
- PDF/A-3b, with fonts embedded and the timestamp fixed
- Factur-X generated from the invoice data — MINIMUM, BASIC and EN 16931, each validated against Mustangproject
- Versioned, immutable templates on disk or S3, addressed by content hash
- Published brands, versioned and stored the same way, named by path in `template.json` and selected per render by id and version
- Compiles in pooled worker processes, with wall-clock and size limits
- One binary for both: CLI and HTTP service

**Next**

- XRechnung for public-sector invoices
- `document preview`: a local server that re-renders on save
- OpenTelemetry: render rate, latencies, cache hits, per-stage timings
- named output profiles instead of the `archival` boolean
- Typst packages, vendored into the bundle at publish time

A renderer alone does not give you gapless numbering, transaction isolation,
tax decisions, or signatures. Those belong to the system that owns the
transaction.

## Development

```console
cargo llvm-cov clean --workspace
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo llvm-cov \
  --fail-under-lines 100 \
  --fail-under-functions 100 \
  --fail-under-regions 100
```

Typst is pre-1.0 and its Rust API changes between minor versions. The engine
implements Typst's compilation environment directly, so an upgrade is a local
change — but check it: the `World` trait itself, the path and `FileId` types,
`PdfOptions`, the attachment API, that `output_is_deterministic` stays green,
and that a ZUGFeRD render still validates.

## License

BSD 3-Clause. See [LICENSE](LICENSE).

The binary embeds Roboto, licensed under the SIL Open Font License 1.1
([assets/fonts/OFL.txt](assets/fonts/OFL.txt)). Third-party crate licenses are
in [NOTICE](NOTICE).
