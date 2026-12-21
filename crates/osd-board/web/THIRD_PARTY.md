# Third-party files in the board page

The board page loads only files from this folder. These come unchanged from the npm
registry (`npm pack <package>@<version>`, December 2026); each keeps its licence file next
to it.

| Folder | Package | Version | Licence | Files taken | Size |
|---|---|---|---|---|---|
| `third_party/mermaid` | `mermaid` | 12.4.1 | MIT | `dist/mermaid.min.js` | 5.5 MB |
| `third_party/katex` | `katex` | 0.19.1 | MIT | `dist/katex.min.js`, `dist/katex.min.css`, `dist/fonts/*.woff2` | 596 KB |
| `third_party/highlight` | `@highlightjs/cdn-assets` | 11.13.0 | BSD-3-Clause | `highlight.min.js` (the common-languages build) | 140 KB |
| `third_party/rough` | `roughjs` | 4.6.6 | MIT | `bundled/rough.js` | 32 KB |
| `third_party/kalam` | `@fontsource/kalam` | 5.3.1 | SIL OFL 1.1 | `files/kalam-latin-400-normal.woff2`, `files/kalam-latin-700-normal.woff2` | 56 KB |

The whole folder, with our own `index.html`, `board.css` and `board.js`, is about 6.3 MB.

Notes:
- Mermaid 13.0.0 was published days before; 12.4.1 was chosen as the settled release. Its
  minified bundle carries the licence notices of the code it includes.
- KaTeX's stylesheet also names `.woff` and `.ttf` fonts; WebKit uses the `.woff2` files, so
  the others are left out.
- Kalam is by the Indian Type Foundry. The SIL Open Font License lets it be bundled and
  redistributed with software, but not sold on its own.
- To update one: `npm pack` the new version into an empty temporary folder, copy the same
  files over, keep its licence file, and change the version here.
