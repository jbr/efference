// Loading the math renderer (docs/web-client.md, "Math in prose"). KaTeX, its
// stylesheet and the `rehype-katex` plugin with its allowlist
// (ui/rehypeMath.ts) are one dynamic import, started
// when a parsed formula that is not typeset yet mounts; a page that never
// shows one never fetches them. The parse side (ui/mathSyntax.ts) is
// synchronous and always present, so detection is the parse itself: a formula
// the renderer has not typeset arrives at the `code` component as
// `code.language-math`, and ui/MathSource.tsx calls `request` on mount. Once
// the import has resolved, the plugin joins that `Markdown`'s rehype list, the
// formulas are typeset into elements in the same tree walk as everything else.

import { createContext, useCallback, useState } from "react";
import type { Options } from "react-markdown";

type RehypePlugins = NonNullable<Options["rehypePlugins"]>;

/** Options for KaTeX. `trust` stays off, so no `\href`, `\url`, `\includegraphics`
 * or `\htmlClass` reaches the page from model text; `maxSize` and `maxExpand`
 * limit the size of a box a formula sets and the number of macro expansions
 * it runs. The
 * options `rehype-katex` owns (`displayMode`, `throwOnError`) are not
 * set here. */
export const KATEX_OPTIONS = {
  trust: false,
  strict: "ignore",
  maxSize: 50,
  maxExpand: 1000,
  // The error span names this colour in a style the renderer sets through
  // CSSOM, so a token can stand in for a literal.
  errorColor: "var(--warn)",
} as const;

/** The empty list, one array, so a caller's memo on it holds. */
const NONE: RehypePlugins = [];

let loaded: RehypePlugins | null = null;
let loading: Promise<RehypePlugins> | null = null;

/** Import KaTeX and its stylesheet, once. A failed import is not kept, so the
 * next formula to mount tries again. */
export function loadMath(): Promise<RehypePlugins> {
  loading ??= Promise.all([
    import("./rehypeMath.ts"),
    import("katex/dist/katex.min.css"),
  ]).then(
    ([plugin]) => {
      loaded = [[plugin.default, KATEX_OPTIONS]];
      return loaded;
    },
    (error: unknown) => {
      loading = null;
      throw error;
    },
  );
  return loading;
}

/** Whether `source` can contain a formula the parser reads: a `$` or a `math`
 * fence. Only consulted once the renderer is loaded, to let a fresh render
 * start with it rather than draw the source first. */
function mayHaveMath(source: string): boolean {
  return source.includes("$") || /(`{3,}|~{3,})\s*math/.test(source);
}

/** The function a formula's placeholder calls when it mounts. */
export const MathRequest = createContext<(() => void) | null>(null);

/** The rehype plugins that typeset formulas for one `Markdown` render, and the
 * function a placeholder calls to start the load. The list is empty until a
 * formula has called `request`, or the renderer is loaded and `source` may hold one. */
export function useMath(source: string): {
  plugins: RehypePlugins;
  request: () => void;
} {
  const [requested, setRequested] = useState(false);
  const [, setLoadedAt] = useState(0);
  const request = useCallback(() => {
    setRequested(true);
    loadMath().then(
      () => setLoadedAt((n) => n + 1),
      // The source stays on the page.
      () => {},
    );
  }, []);
  const active =
    loaded !== null && (requested || mayHaveMath(source)) ? loaded : NONE;
  return { plugins: active, request };
}
