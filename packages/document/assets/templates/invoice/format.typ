// Formatters for dates, amounts and rates.
//
// They depend only on their arguments, read no files and decide no layout.

// The data carries ISO dates; the document shows the local form.
#let date(iso) = {
  let parts = iso.split("-")
  parts.at(2) + "." + parts.at(1) + "." + parts.at(0)
}

// Amounts arrive as decimal strings, never as floats. The host has already
// computed and validated them; parsing to a float here would reintroduce
// exactly the rounding the string representation exists to avoid.
#let money(amount, currency: "EUR") = {
  let parts = str(amount).split(".")
  let whole = parts.at(0)
  let fraction = if parts.len() > 1 {
    (parts.at(1) + "00").slice(0, 2)
  } else {
    "00"
  }

  [#whole,#fraction #currency]
}

// `19` and `19.0` both print as "19".
#let percent(rate) = {
  let value = str(rate)
  if "." in value {
    value.trim("0", at: end).trim(".", at: end)
  } else {
    value
  }
}
