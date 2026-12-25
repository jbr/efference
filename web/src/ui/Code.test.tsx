// @vitest-environment jsdom
// Code as a reader sees it (docs/web-client.md, "Syntax highlighting"): the
// production component, its own grammars, and the colour each piece of text ends
// up with.

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeAll, expect, test, vi } from "vitest";
import { Code } from "./Code.tsx";
import { loadHighlighter } from "./highlight.ts";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

// The one wait here, for the grammars' chunks; the deadline is only for a hang.
beforeAll(() => loadHighlighter(), 60_000);
afterEach(() => void vi.restoreAllMocks());

/** Render `text` highlighted and give the color name of each character:
 * `string` for `var(--shiki-token-string)`. */
async function coloured(text: string, lang: string) {
  const host = document.createElement("div");
  const root = createRoot(host);
  await act(async () => root.render(<Code text={text} lang={lang} />));
  expect(host.querySelector("span")).not.toBeNull();
  expect(host.textContent).toBe(text);
  const colours = [...host.querySelector("pre")!.childNodes].flatMap((node) => {
    const colour =
      node instanceof HTMLElement
        ? node.style.color.replace(/^var\(--shiki-(token-)?(.*)\)$/, "$2")
        : "";
    return [...(node.textContent ?? "")].map(() => colour);
  });
  act(() => root.unmount());
  /** The one color `piece` is drawn in, or every color it is split into. */
  return (piece: string) => {
    const at = text.indexOf(piece);
    expect(at).toBeGreaterThanOrEqual(0);
    return [...new Set(colours.slice(at, at + piece.length))].join(" + ");
  };
}

test("text inside Python quotes is coloured as a string, and what follows it as code", async () => {
  const colour = await coloured(
    [
      'path = Path("docs/web-client.md")',
      "label = 'Context window'",
      "def f():",
      '    """Do nothing in',
      '    two lines."""',
      "    return None",
    ].join("\n"),
    "python",
  );
  expect(colour('"docs/web-client.md"')).toBe("string");
  expect(colour("'Context window'")).toBe("string");
  expect(colour('"""Do nothing in')).toBe("string");
  expect(colour('two lines."""')).toBe("string");
  expect(colour("def")).toBe("keyword");
  expect(colour("return")).toBe("keyword");
});

test("YAML after a block scalar is coloured as keys and values", async () => {
  const text = [
    "steps:",
    "  - run: |",
    "      cargo test",
    "  - name: Lint",
    "    uses: actions/checkout@v4",
  ].join("\n");
  const colour = await coloured(text, "yaml");
  expect(colour("cargo test")).toBe("string");
  expect(colour("uses")).not.toBe("string");
  expect(colour("uses")).toBe(colour("steps"));
});

test("Markdown emphasis ends at its closing mark, and a fence is coloured in its own language", async () => {
  const colour = await coloured(
    'an *emphatic* word\n\n```rust\nfn main() { let s = "a"; }\n```\n\n```ts\nconst b = 1;\n```\n',
    "markdown",
  );
  expect(colour("*emphatic")).toBe("punctuation + foreground");
  expect(colour("* word")).toBe("punctuation + foreground");
  expect(colour("fn")).toBe("keyword");
  expect(colour('"a"')).toBe("string");
  expect(colour("const")).toBe("keyword");
});

test("a TOML table header under a comment is coloured as one", async () => {
  const colour = await coloured("# note\n[profile.dev]\nopt = 3\n", "toml");
  expect(colour("[profile")).toBe("punctuation + foreground");
});

test("CSS after an at-rule's block is coloured as rules and comments", async () => {
  const colour = await coloured(
    "@media (max-width: 40rem) {\n  a {\n    color: red;\n  }\n}\n/* note */\n.b {\n  top: 0;\n}\n",
    "css",
  );
  expect(colour(" note ")).toBe("comment");
  expect(colour(".b")).toBe("punctuation + foreground");
});

/** A device on which every step of tokenizing takes a second: the tokenizer
 * reads this clock to decide whether a line has run past its limit. */
function slowDevice() {
  let now = 0;
  vi.spyOn(Date, "now").mockImplementation(() => (now += 1_000));
}

test("a line is coloured to its end however long a slow device takes over it", async () => {
  slowDevice();
  const colour = await coloured(
    '<style>a { color: red; }</style><p class="b">last</p>',
    "html",
  );
  expect(colour('"b"')).toBe("string");
});

test("a line of many thousand characters is still given up on, so that it cannot hold the page", async () => {
  slowDevice();
  const text = `x = [${"'a', ".repeat(2_000)}'last']`;
  const colour = await coloured(text, "python");
  expect(colour("'last'")).not.toBe("string");
});
