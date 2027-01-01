// The colors and building blocks of the page.
//
// The pieces are functions that take values and content, so they nest inside each
// other without string assembly. They read no files: the entrypoint reads the
// inputs and passes them in.

#let colors = (
  accent: rgb("#1d4ed8"),
  muted: rgb("#6b7280"),
  rule: rgb("#e5e7eb"),
  divider: rgb("#d1d5db"),
  surface: rgb("#f9fafb"),
)

#let setup(lang: "de", footer: none, body) = {
  set page(
    paper: "a4",
    margin: (x: 22mm, top: 24mm, bottom: 42mm),

    footer: footer,
  )

  set text(size: 10pt, lang: lang)

  body
}

// The caller passes the logo as content. Its size is part of the layout.
#let header(business, logo) = {
  set image(height: 16mm)

  logo
  v(4pt)

  text(size: 8.5pt, fill: colors.muted)[
    #underline(stroke: 0.4pt + colors.muted, offset: 2pt)[
      #business.name · #business.address.street · #business.address.postcode #business.address.city
    ]
  ]

  v(8pt)
}

#let recipient(customer) = {
  v(10pt)

  text(size: 10pt)[
    #customer.name
    #linebreak()
    #customer.address.street
    #linebreak()
    #customer.address.postcode #customer.address.city
    #linebreak()
    #customer.address.country
  ]
}

#let summary(rows) = {
  let pairs = rows
    .chunks(2)
    .map(row => (row.at(0), row.at(1)))

  align(right)[
    #block(
      width: 82mm,
      fill: white,
      radius: 9pt,
      stroke: 0.9pt + rgb("#cbd5e1"),
      clip: true,
    )[
      #table(
        columns: (1fr, auto),
        align: (left, right),
        stroke: none,
        inset: (x: 14pt, y: 9pt),

        ..pairs
          .enumerate()
          .map(((index, row)) => {
            let is_total = index == pairs.len() - 1

            (
              table.cell(
                stroke: if is_total {
                  (top: 0.6pt + colors.divider)
                } else {
                  none
                },
              )[
                #row.at(0)
              ],

              table.cell(
                stroke: if is_total {
                  (top: 0.6pt + colors.divider)
                } else {
                  none
                },
              )[
                #row.at(1)
              ],
            )
          })
          .flatten(),
      )
    ]
  ]
}

// The whole page footer: business, contact, bank details and the page number.
#let footer(business, payment, strings) = context {
  let column(heading, lines) = {
    text(weight: "bold")[#heading]
    linebreak()
    lines.filter(line => line != none).join(linebreak())
  }

  [
    #set text(size: 7.5pt, fill: colors.muted)

    #line(length: 100%, stroke: 0.5pt + colors.rule)
    #v(6pt)

    #grid(
      columns: (1fr, 1fr, 1fr),
      column-gutter: 10pt,
      align: (left, left, left),

      column(
        business.name,
        (
          business.address.street,
          business.address.postcode + " " + business.address.city,
          if business.at("vat_id", default: none) != none {
            strings.vat_id + " " + business.vat_id
          } else if business.at("tax_number", default: none) != none {
            strings.tax_number + " " + business.tax_number
          },
        ),
      ),

      column(
        strings.contact,
        (
          business.at("email", default: none),
          business.at("phone", default: none),
        ),
      ),

      column(
        strings.bank_details,
        (
          payment.at("holder", default: none),
          payment.at("iban", default: none),
          if "bic" in payment { "BIC " + payment.bic },
        ),
      ),
    )

    #v(4pt)

    #align(center)[
      #strings.page #counter(page).display()
      #strings.of #counter(page).final().first()
    ]
  ]
}
