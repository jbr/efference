// KaTeX's stylesheet, as the build includes it (docs/web-client.md, "Math in
// prose"). The package's CSS names each face three times (woff2, woff, ttf)
// with paths relative to itself; left alone, Vite would bundle all sixty
// files and inline the small ones as `data:` URIs, which the CSP refuses. The
// woff2 faces are checked in under `public/fonts/katex/` with their licence
// (`public/fonts/OFL-KaTeX.txt`), so this rewrites each `src` to the one
// same-origin woff2 URL and stops there. The text it expects is checked, so a
// KaTeX release that spells its CSS differently fails the build instead of
// shipping the unrewritten file.

import type { Plugin } from "vite";

/** The stylesheet's id, as the module graph resolves it. */
const STYLESHEET = /[\\/]katex[\\/]dist[\\/]katex\.min\.css$/;

/** One `src` descriptor as the package writes it. */
const SRC =
  /src:url\(fonts\/(KaTeX_[\w-]+)\.woff2\) format\("woff2"\),url\(fonts\/\1\.woff\) format\("woff"\),url\(fonts\/\1\.ttf\) format\("truetype"\)/g;

/** The stylesheet with each face's sources replaced by the checked-in woff2. */
export function rewriteKatexCss(css: string): string {
  const out = css.replace(
    SRC,
    'src:url(/fonts/katex/$1.woff2) format("woff2")',
  );
  if (out === css || out.includes("url(fonts/")) {
    throw new Error(
      "katex.min.css has @font-face sources this rewrite does not match",
    );
  }
  return out;
}

export function katexFonts(): Plugin {
  return {
    name: "efference-katex-fonts",
    enforce: "pre",
    transform(code, id) {
      const file = id.split("?")[0];
      if (!STYLESHEET.test(file)) return null;
      return { code: rewriteKatexCss(code), map: null };
    },
  };
}
