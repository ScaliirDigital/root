// An invoice: the letterhead, the lines, the totals and the notes.
//
// `layout.typ` holds the building blocks of the page and `format.typ` the
// formatters.

#import "format.typ": date, money, percent
#import "layout.typ": colors, footer, header, recipient, setup, summary

// The business and its bank details, and the data of the invoice.
#let identity = json("../../brand/identity.json")
#let data = json("example/data.json")

// ---------------------------------------------------------------------------
// Language
//
// `lang/` holds one file with the texts of the page per language.
// ---------------------------------------------------------------------------

#let lang = sys.inputs.at("lang", default: "de")
#let strings = json("lang/" + lang + ".json")

// ---------------------------------------------------------------------------
// Required fields
// ---------------------------------------------------------------------------

#let require(dict, keys, where: "root") = {
  for key in keys {
    assert(key in dict, message: "missing field `" + key + "` in " + where)
  }
}

#require(identity, ("business",), where: "identity")
#require(data, ("number", "issued", "currency", "customer", "lines", "totals"))
#assert(data.lines.len() > 0, message: "invoice must have at least one line")

// ---------------------------------------------------------------------------
// Presentation
// ---------------------------------------------------------------------------

#let currency = data.currency

// UNTDID 5305 `AE`: the customer owes the VAT, so the invoice charges none.
#let reverse_charge = data.totals.breakdown.any(entry => entry.category == "AE")

// Each reason once. Reverse charge has its own note.
#let exemption_reasons = {
  data.totals.breakdown
    .filter(entry => entry.category != "AE")
    .map(entry => entry.at("exemption_reason", default: none))
    .filter(reason => reason not in (none, ""))
    .dedup()
}

// ---------------------------------------------------------------------------

#show: setup.with(
  lang,
  footer: footer(identity.business, identity.at("payment", default: (:)), strings),
)

#header(identity.business, image("../../brand/logo.svg"))
#recipient(data.customer)

#v(16pt)

#grid(
  columns: (1fr, auto),
  align: (left, right),
  text(size: 14pt, weight: "bold")[
    #strings.invoice #data.number
  ],
  text(fill: colors.muted)[#date(data.issued)],
)

#v(12pt)

#block(
  width: 100%,
  fill: white,
  radius: 9pt,
  stroke: 0.9pt + rgb("#cbd5e1"),
  clip: true,
)[
  #table(
    columns: (1fr, auto, auto, auto),
    align: (left, right, right, right),
    stroke: (x: none, y: 0.6pt + rgb("#d1d5db")),
    inset: (x: 12pt, y: 11pt),

    table.header(
      table.cell(fill: colors.accent.lighten(86%), inset: (x: 12pt, y: 10pt))[*#strings.position*],
      table.cell(fill: colors.accent.lighten(86%), inset: (x: 12pt, y: 10pt))[*#strings.quantity*],
      table.cell(fill: colors.accent.lighten(86%), inset: (x: 12pt, y: 10pt))[*#strings.unit_price*],
      table.cell(fill: colors.accent.lighten(86%), inset: (x: 12pt, y: 10pt))[*#strings.amount*],
    ),

    ..data.lines
      .map(line => (
        table.cell(fill: white)[#line.name],
        table.cell(fill: white)[#line.quantity],
        table.cell(fill: white)[#money(line.unit_price, currency: currency)],
        table.cell(fill: white)[#money(line.net, currency: currency)],
      ))
      .flatten(),
  )
]

#v(8pt)

// The net amount, the VAT per rate and the total, as the data states them.
#summary((
  [#strings.net], money(data.totals.net, currency: currency),

  ..data.totals.breakdown
    .map(entry => (
      if entry.category == "AE" {
        [#strings.vat]
      } else {
        [#strings.vat #percent(entry.rate) %]
      },
      if entry.category == "AE" {
        [--]
      } else {
        money(entry.tax, currency: currency)
      },
    ))
    .flatten(),

  text(weight: "bold")[#strings.total],
  text(weight: "bold", size: 11pt)[#money(data.totals.gross, currency: currency)],
))

#if reverse_charge [
  #v(14pt)

  #text(size: 9pt, fill: colors.muted)[
    #strings.reverse_charge
    #linebreak()
    #strings.recipient_vat_id: #data.customer.vat_id
  ]
]

#if exemption_reasons.len() > 0 [
  #v(14pt)

  #text(size: 9pt, fill: colors.muted)[#exemption_reasons.join(linebreak())]
]

#if "terms" in data [
  #v(14pt)
  #text(size: 9pt)[#data.terms]
]

#if "note" in data [
  #v(6pt)
  #text(size: 9pt)[#data.note]
]
