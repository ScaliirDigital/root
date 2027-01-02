// The example data, which the data of the document replaces in a render. No
// fallback on purpose: missing or malformed data must fail here.
#let data = json("example/data.json")

#set page(paper: "a4", margin: 3cm)
#set text(font: "Roboto", size: 12pt)

#align(center + horizon)[
  #text(size: 28pt, weight: "bold")[#data.title]

  #v(1em)

  #text(size: 14pt)[#data.message]
]
