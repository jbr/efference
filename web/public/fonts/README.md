# Self-hosted fonts

Declared by src/theme.css; served same-origin because the CSP is
`default-src 'self'`. Official builds, unmodified — subsetting counts as
modification under the OFL's reserved-name clause, so the whole files ship
with their license texts beside them (docs/web-client.md has the
reasoning):

- `newsreader-var.woff2` / `newsreader-italic-var.woff2` — Newsreader
  variable (opsz, wght), Production Type — `OFL-Newsreader.txt`
- `plex-mono-regular.woff2` / `plex-mono-italic.woff2` /
  `plex-mono-medium.woff2` — IBM Plex Mono 400 / 400 italic / 500, IBM —
  `OFL-IBMPlex.txt`
- `plex-sans-regular.woff2` / `plex-sans-medium.woff2` — IBM Plex Sans
  400 / 500, IBM — `OFL-IBMPlex.txt` (one license covers the Plex family)
- `katex/KaTeX_*.woff2` — the twenty faces KaTeX's stylesheet names, unmodified
  from the `katex` package (Design Science and Khan Academy) — `OFL-KaTeX.txt`.
  They are not declared in src/theme.css: `web/katexCss.ts` rewrites the
  package's own stylesheet to point here, and `web/katexCss.test.ts` compares
  each file with the installed package.

Adding a face means dropping the file here and declaring it in src/theme.css.
