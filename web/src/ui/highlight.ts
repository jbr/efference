// Syntax highlighting (docs/web-client.md). Shiki, in its fine-grained
// bundle: the app embeds into the binary at compile time, so the full
// grammar set is not affordable and the languages are exactly the ones
// `render/parse.ts`'s `langForPath` can name.
//
// Two choices worth keeping:
//
// - **The full grammars on the JavaScript regex engine, not the Oniguruma
//   WASM one.** No `.wasm` to ship or fetch, and no `wasm-unsafe-eval` needed
//   in the CSP the bind serves (docs/web-client.md). The engine converts each
//   grammar's Oniguruma patterns to JavaScript `RegExp` as they are first used.
//   Its transpiler and the grammars are chunks of their own, fetched when
//   something is first highlighted. Shiki also publishes the grammars
//   precompiled, for an engine with no transpiler; those miscolour bash, Python,
//   YAML, Markdown, TOML and CSS (docs/web-client.md), so none is used here.
// - **Tokens, not HTML.** `codeToTokens` returns plain
//   `{ content, color }[]` grouped by line, which the callers render as
//   spans. `codeToHtml` would hand back a markup string, and nothing on
//   this page turns untrusted text into markup. The line grouping is also
//   exactly the shape the numbered-gutter and diff views already use.
//
// One core holds every language, since a grammar colours a language embedded in
// it — a fence in Markdown, a `<style>` in HTML — only from its own core.
//
// Highlighting is best-effort: until the grammars finish loading, and
// forever if they fail to, callers render the same plain text they did
// before. Nothing here is on the path to *reading* a transcript.

import {
  createHighlighterCore,
  type GrammarState,
  type HighlighterCore,
} from "shiki/core";
import { useEffect, useMemo, useSyncExternalStore } from "react";
import { CSS_VARIABLES_THEME, cssVariablesTheme } from "./shikiTheme.ts";

/** One entry per language `langForPath` returns. Dynamic imports so the
 * grammars are their own chunks rather than main-bundle weight. */
const grammars = () => [
  import("@shikijs/langs/rust"),
  import("@shikijs/langs/toml"),
  import("@shikijs/langs/markdown"),
  import("@shikijs/langs/json"),
  import("@shikijs/langs/javascript"),
  import("@shikijs/langs/typescript"),
  import("@shikijs/langs/python"),
  import("@shikijs/langs/yaml"),
  import("@shikijs/langs/html"),
  import("@shikijs/langs/css"),
  import("@shikijs/langs/bash"),
];

export interface Token {
  content: string;
  color?: string;
}

/** The loaded core, or `null` until then: one snapshot value for
 * `useSyncExternalStore`. */
let core: HighlighterCore | null = null;
let loading: Promise<void> | null = null;

const listeners = new Set<() => void>();

/** Load the core, once per page; resolves when it is there, or has failed to
 * load and every caller falls back to plain text. */
export function loadHighlighter(): Promise<void> {
  loading ??= createCodeCore().then(
    (loaded) => {
      core = loaded;
      for (const listener of listeners) listener();
    },
    () => undefined,
  );
  return loading;
}

const start = () => void loadHighlighter();

/** The core every block is tokenized by. The grammars are requested together
 * with the engine rather than once it has arrived, which would add a round trip
 * before the first color. */
export function createCodeCore(): Promise<HighlighterCore> {
  return createHighlighterCore({
    langs: grammars(),
    themes: [cssVariablesTheme],
    engine: import("@shikijs/engine-javascript").then((module) =>
      module.createJavaScriptRegexEngine(),
    ),
  });
}

/** Characters past which a line is tokenized under a time limit. */
const LONG_LINE = 5_000;
/** That limit, in ms: shiki's own default. */
const LINE_TIME_LIMIT_MS = 500;

/**
 * Shiki's per-line time limit for tokenizing `code`; `0` is none.
 *
 * A line that outlasts the limit comes back with its tail as one uncolored
 * token, and callers memoize their tokens, so it stays that way. The limit is
 * for lines like a minified bundle's, whose cost grows with their length. An
 * ordinary line can only outlast it by compiling: the regex engine converts a
 * grammar's patterns when tokenizing first reaches them, which for one line of
 * HTML with a style and a script takes about a quarter of a second in Node on a
 * server, and several times that on a phone. So ordinary lines have no limit.
 * Warming each grammar ahead would do the same work whether or not the
 * language is ever shown.
 */
function lineTimeLimit(code: string): number {
  for (let from = 0; ;) {
    const end = code.indexOf("\n", from);
    if ((end < 0 ? code.length : end) - from > LONG_LINE) {
      return LINE_TIME_LIMIT_MS;
    }
    if (end < 0) return 0;
    from = end + 1;
  }
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** A `(code, lang) => lines of tokens` function, or `null` while the
 * grammars are still loading (or if they failed). Re-renders its caller once
 * when highlighting becomes available. The one theme is the css-variables
 * theme (ui/shikiTheme.ts): token "colors" are var() references the browser
 * resolves against the active theme's tokens, so a theme swap recolors every
 * block with no re-render and no re-tokenize.
 *
 * The returned function is **stable** across renders (it changes only when the
 * highlighter does) so that callers can memoize their tokens on it. That is
 * load-bearing, not tidiness: a store update re-renders the whole transcript,
 * so an unstable identity re-tokenizes every code block in the session on
 * every streamed token. */
export function useHighlight():
  ((code: string, lang: string) => Token[][] | null) | null {
  useEffect(start, []);
  const loaded = useSyncExternalStore(
    subscribe,
    () => core,
    () => null,
  );
  return useMemo(() => {
    if (loaded === null) return null;
    return (code: string, lang: string) => {
      if (!loaded.getLoadedLanguages().includes(lang)) return null;
      try {
        return loaded.codeToTokens(code, {
          lang,
          theme: CSS_VARIABLES_THEME,
          tokenizeTimeLimit: lineTimeLimit(code),
        }).tokens;
      } catch {
        return null;
      }
    };
  }, [loaded]);
}

/**
 * Tokenizing for an append-only buffer — a tool call's contents while they
 * stream. Re-tokenizing the whole buffer per delta is O(n) work per chunk and
 * O(n²) over a large file write; Shiki's grammar state makes tokenizing
 * resumable at a line boundary instead. Tokens for complete lines are kept,
 * and each update tokenizes only what arrived since the last complete line.
 *
 * The correctness property (pinned by test): the result is identical to
 * tokenizing the whole buffer at once.
 */
export class StreamingTokenizer {
  /** Token lines for [`prefix`], which is complete-line (`\n`-terminated)
   * and only ever extends. */
  private done: Token[][] = [];
  private prefix = "";
  /** The grammar's state at the end of [`prefix`] — what makes the next
   * lines tokenizable without the ones already done. */
  private state: GrammarState | undefined = undefined;

  constructor(
    private readonly core: HighlighterCore,
    private readonly lang: string,
    private readonly theme: string,
  ) {}

  tokens(text: string): Token[][] {
    if (!text.startsWith(this.prefix)) {
      // Not an append: a new call reusing this component slot, or a buffer
      // that hit the store's cap and slid. Start over.
      this.done = [];
      this.prefix = "";
      this.state = undefined;
    }
    const rest = text.slice(this.prefix.length);
    const cut = rest.lastIndexOf("\n");
    if (cut >= 0) {
      const lines = rest.slice(0, cut);
      const closed = this.core.codeToTokensBase(lines, {
        lang: this.lang,
        theme: this.theme,
        grammarState: this.state,
        tokenizeTimeLimit: lineTimeLimit(lines),
      });
      this.done.push(...closed);
      this.state = this.core.getLastGrammarState(closed);
      this.prefix = text.slice(0, this.prefix.length + cut + 1);
    }
    // The line still open re-tokenizes every time — it is one line.
    const last = text.slice(this.prefix.length);
    const open = this.core.codeToTokensBase(last, {
      lang: this.lang,
      theme: this.theme,
      grammarState: this.state,
      tokenizeTimeLimit: lineTimeLimit(last),
    });
    return [...this.done, ...open];
  }
}

/** [`StreamingTokenizer`] as a hook: `null` outside highlighting's reach
 * (grammars loading or failed, unknown language), tokens otherwise. The
 * tokenizer is memoized on language and theme, so it persists across the
 * deltas of one value and starts over when either changes. Advancing it
 * inside the memo is safe: the same text tokenizes to the same result, so a
 * double invocation redoes only the open line. If React ever drops the memo,
 * the fresh tokenizer's first call is one whole-buffer pass — the cost this
 * hook exists to avoid paying *per delta*, acceptable once. */
export function useStreamingTokens(
  text: string,
  lang: string | null,
): Token[][] | null {
  useEffect(start, []);
  const loaded = useSyncExternalStore(
    subscribe,
    () => core,
    () => null,
  );
  const tokenizer = useMemo(
    () =>
      loaded !== null &&
      lang !== null &&
      loaded.getLoadedLanguages().includes(lang)
        ? new StreamingTokenizer(loaded, lang, CSS_VARIABLES_THEME)
        : null,
    [loaded, lang],
  );
  return useMemo(() => {
    if (tokenizer === null) return null;
    try {
      return tokenizer.tokens(text);
    } catch {
      return null;
    }
  }, [tokenizer, text]);
}
