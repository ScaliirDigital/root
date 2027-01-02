// Formatters for dates, amounts and rates.

// `2026-07-30` prints as "30.07.2026".
#let date(iso) = {
  let parts = iso.split("-")
  parts.at(2) + "." + parts.at(1) + "." + parts.at(0)
}

// `1289.5` prints as "1289,50 EUR". The amount stays text, because a float would
// round it.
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
