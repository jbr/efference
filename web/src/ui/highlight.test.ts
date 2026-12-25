// The streaming tokenizer's one property: feeding a buffer in arbitrary
// chunks yields exactly the tokens of one whole-buffer pass. Everything else
// about it — grammar state at line boundaries, the open line redone per call —
// is implementation; this equality is the contract.

import type { HighlighterCore } from "shiki/core";
import { beforeAll, describe, expect, it } from "vitest";
import { createCodeCore, StreamingTokenizer } from "./highlight.ts";
import { CSS_VARIABLES_THEME } from "./shikiTheme.ts";

const THEME = CSS_VARIABLES_THEME;

// Multi-line constructs on purpose: the raw string and the doc comment span
// lines, so a tokenizer that lost grammar state at a boundary would color the
// continuation wrong and fail the equality.
const CODE = `//! A doc comment spanning
//! two lines.
fn main() {
    let s = r#"a raw
string over lines"#;
    println!("{s}");
}
`;

let core: HighlighterCore;

/** What the renderer consumes — content and color. `offset` is relative to
 * the string each pass tokenized, so it legitimately differs between an
 * incremental pass and a whole-buffer one, and nothing reads it. */
const drawn = (lines: { content: string; color?: string }[][]) =>
  lines.map((line) => line.map(({ content, color }) => ({ content, color })));

beforeAll(async () => {
  core = await createCodeCore();
}, 60_000);

/** One pass over the whole of `code`, with no time limit on a line, so that
 * neither side of a comparison depends on how fast the machine is. */
const oneShot = (code: string, lang: string) =>
  core.codeToTokensBase(code, { lang, theme: THEME, tokenizeTimeLimit: 0 });

const whole = () => oneShot(CODE, "rust");

describe("the css-variables theme", () => {
  // Shiki v4 has no createCssVariablesTheme; ui/shikiTheme.ts hand-authors
  // the same shape. This pins what that relies on: var() strings pass
  // through tokenization untouched, so the browser — not shiki — resolves
  // them against the active theme's tokens.
  it("passes var() colors through to tokens", () => {
    const colors = new Set(
      whole()
        .flat()
        .map(({ color }) => color)
        .filter((color) => color !== undefined),
    );
    expect(colors.size).toBeGreaterThan(1);
    for (const color of colors) {
      expect(color).toMatch(/^var\(--shiki-[a-z-]+\)$/);
    }
  });
});

describe("StreamingTokenizer", () => {
  it("matches the one-shot tokens at every prefix, fed byte by byte", () => {
    const tokenizer = new StreamingTokenizer(core, "rust", THEME);
    for (let end = 1; end <= CODE.length; end++) {
      const prefix = CODE.slice(0, end);
      expect(drawn(tokenizer.tokens(prefix))).toEqual(
        drawn(oneShot(prefix, "rust")),
      );
    }
  });

  it("matches the one-shot tokens fed in uneven chunks", () => {
    const tokenizer = new StreamingTokenizer(core, "rust", THEME);
    let fed = "";
    let last: unknown = null;
    for (const size of [3, 17, 1, 40, 7, CODE.length]) {
      fed = CODE.slice(0, Math.min(CODE.length, fed.length + size));
      last = drawn(tokenizer.tokens(fed));
    }
    expect(last).toEqual(drawn(whole()));
  });

  it("is idempotent for a repeated buffer", () => {
    // A StrictMode double render calls with the same text twice.
    const tokenizer = new StreamingTokenizer(core, "rust", THEME);
    tokenizer.tokens(CODE);
    expect(drawn(tokenizer.tokens(CODE))).toEqual(drawn(whole()));
  });

  it("starts over when the buffer is not an append", () => {
    const tokenizer = new StreamingTokenizer(core, "rust", THEME);
    tokenizer.tokens(CODE);
    const other = 'fn other() { println!("changed"); }\n';
    expect(drawn(tokenizer.tokens(other))).toEqual(
      drawn(oneShot(other, "rust")),
    );
  });
});

// The other languages, each with constructs that span lines or close late: a
// state lost at a line boundary colours what follows wrong.
describe.each([
  [
    "python",
    'p = Path("docs/a-b.md")\ndef f():\n    """Two\n    lines."""\n    return \'x\'\n',
  ],
  [
    "yaml",
    "on: [push]\nsteps:\n  - run: |\n      cargo test\n      echo done\n  - name: 'Lint'\n    if: true\n",
  ],
  [
    "markdown",
    '# T\n\nan *em* and **strong** word\n\n```rust\nfn main() { let s = "a"; }\n```\n\n- [a](b.md) `c`\n',
  ],
  ["toml", '[profile.dev]\ns = """a\nb"""\n[x."*"]\nn = [1,\n  2]\n'],
  [
    "css",
    "@media (max-width: 4rem) {\n  a:hover {\n    top: 0;\n  }\n}\n/* two\n lines */\n.b { color: red; }\n",
  ],
  [
    "html",
    '<style>\na { top: 0; }\n</style>\n<script>\nconst a = `x\ny`;\n</script>\n<p class="b">t</p>\n',
  ],
  ["bash", "cat <<'E' | head -3\na $b\nE\necho \"two\nlines\" && ls -la\n"],
])("streaming %s", (lang, code) => {
  it("matches the one-shot tokens at every prefix", () => {
    const tokenizer = new StreamingTokenizer(core, lang, THEME);
    for (let end = 1; end <= code.length; end++) {
      const prefix = code.slice(0, end);
      expect(drawn(tokenizer.tokens(prefix))).toEqual(
        drawn(oneShot(prefix, lang)),
      );
    }
  });
});

it("a shell command is colored past its first word", () => {
  const [line] = oneShot('cd /tmp && rg -n "a|b" src | head -20', "bash");
  const colored = line.filter((t) => t.content.trim() !== "");
  expect(colored.map((t) => t.content)).toContain('"a|b"');
  expect(new Set(colored.map((t) => t.color)).size).toBeGreaterThan(2);
});
