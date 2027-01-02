// The title and the message of the page.
#let data = json("example/data.json")

#set page(paper: "a4", margin: 3cm)
#set text(font: "Roboto", size: 12pt)

#align(center + horizon)[
  #text(size: 28pt, weight: "bold")[#data.title]

  #v(1em)

  #text(size: 14pt)[#data.message]
]
