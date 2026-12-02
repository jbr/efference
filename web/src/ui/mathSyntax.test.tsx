// @vitest-environment jsdom
// How prose math is parsed (docs/web-client.md, "Math in prose"): which
// spellings are formulas and which stay text. The renderer is not involved:
// the `code` component marks each formula the parser produced, so these tests
// read the parse and nothing KaTeX does with it.

import { act } from "react";
import { createRoot } from "react-dom/client";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { afterEach, expect, test, vi } from "vitest";
import { remarkProseMath } from "./mathSyntax.ts";

vi.hoisted(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
});

const mounted: (() => void)[] = [];
afterEach(() => {
  for (const unmount of mounted.splice(0)) unmount();
});

interface Parsed {
  /** Each formula, in order: its TeX and whether it is a display one. */
  formulas: { tex: string; display: boolean }[];
  /** The text of the rendered document, with each formula as `⟦tex⟧`. */
  text: string;
  /** The `<code>` elements that are not formulas. */
  code: string[];
  /** The text of each `<strong>`, and the number of list items. */
  bold: string[];
  items: number;
}

function parse(source: string): Parsed {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  mounted.push(() => act(() => root.unmount()));
  act(() => {
    root.render(
      <ReactMarkdown
        remarkPlugins={[remarkGfm, remarkProseMath]}
        components={{
          pre: ({ children }) => <>{children}</>,
          code: ({ className, children }) =>
            /language-math/.test(className ?? "") ? (
              <i
                data-math={
                  /math-inline/.test(className ?? "") ? "inline" : "display"
                }
              >
                ⟦{children}⟧
              </i>
            ) : (
              <code>{children}</code>
            ),
        }}
      >
        {source}
      </ReactMarkdown>,
    );
  });
  return {
    formulas: [...host.querySelectorAll("[data-math]")].map((el) => ({
      tex: (el.textContent?.slice(1, -1) ?? "").replace(/\n$/, ""),
      display: el.getAttribute("data-math") === "display",
    })),
    text: host.textContent?.trim() ?? "",
    code: [...host.querySelectorAll("code")].map((el) => el.textContent ?? ""),
    bold: [...host.querySelectorAll("strong")].map(
      (el) => el.textContent ?? "",
    ),
    items: host.querySelectorAll("li").length,
  };
}

const inline = (tex: string) => ({ tex, display: false });
const display = (tex: string) => ({ tex, display: true });

test("a $$ block is display math", () => {
  const parsed = parse("Before.\n\n$$\nE = mc^2\n$$\n\nAfter.");
  expect(parsed.formulas).toEqual([display("E = mc^2")]);
  expect(parsed.text).toBe("Before.\n⟦E = mc^2⟧\nAfter.");
});

test("$$…$$ inside a paragraph is display math", () => {
  expect(parse("so $$a + b$$ here").formulas).toEqual([display("a + b")]);
});

test("a math fence is display math", () => {
  const parsed = parse("```math\n\\int_0^1 x\\,dx\n```");
  expect(parsed.formulas).toEqual([display("\\int_0^1 x\\,dx")]);
});

test("the GitHub form $`…`$ is inline math, and its text keeps what is around it", () => {
  const parsed = parse("cost $`a_b + c_d`$ here");
  expect(parsed.formulas).toEqual([inline("a_b + c_d")]);
  expect(parsed.text).toBe("cost ⟦a_b + c_d⟧ here");
  expect(parsed.code).toEqual([]);
});

test("a code span next to dollars is a code span", () => {
  const parsed = parse("run `ls` $ and then `rm` $");
  expect(parsed.formulas).toEqual([]);
  expect(parsed.code).toEqual(["ls", "rm"]);
});

test("inline $x$ is math", () => {
  expect(parse("let $x^2 + y$ be").formulas).toEqual([inline("x^2 + y")]);
});

test("math may sit against punctuation", () => {
  const dot = parse("It is $x$.");
  expect(dot.formulas).toEqual([inline("x")]);
  expect(dot.text).toBe("It is ⟦x⟧.");
  const parens = parse("It is ($x$) here");
  expect(parens.formulas).toEqual([inline("x")]);
  expect(parens.text).toBe("It is (⟦x⟧) here");
  expect(parse("$x$, $y$; and $z$!").formulas).toEqual([
    inline("x"),
    inline("y"),
    inline("z"),
  ]);
});

test("a formula does not run across a line ending", () => {
  const parsed = parse("let $a +\nb$ be\n\nlet $$a\n+ b$$ be");
  expect(parsed.formulas).toEqual([]);
});

test("a formula may sit in emphasis, a table cell and beside a hyphen", () => {
  expect(parse("**$x$**").formulas).toEqual([inline("x")]);
  expect(parse("*$x$* and ~~$y$~~").formulas).toEqual([
    inline("x"),
    inline("y"),
  ]);
  expect(parse("the $x$-axis").formulas).toEqual([inline("x")]);
  expect(parse("| a |\n| - |\n| $x$ |").formulas).toEqual([inline("x")]);
  expect(parse("$x$, then $y$; $z$? ($w$)").formulas).toHaveLength(4);
});

/** Text that has dollars in it and no formula: nothing parses as math, and the
 * text is what was written. */
const NOT_MATH = [
  "$HOME/$USER",
  "$PATH:$HOME/bin",
  "cp $SRC/$DST",
  "$HOME and $PATH",
  "print $1, $2",
  "$('.a') and $('.b')",
  "^foo$ and ^bar$",
  "a$b",
  "${a}-${b}",
  "$(foo)$(bar)",
  "x$a$b",
  "a$x$ and $y$b",
  "$$ and $$",
];

test("shell text, selectors and other dollars are text", () => {
  for (const source of NOT_MATH) {
    const parsed = parse(source);
    expect(parsed.formulas, source).toEqual([]);
    expect(parsed.text, source).toBe(source);
  }
});

test("a sentence with prices, escapes, code and shell paths has no formula", () => {
  const parsed = parse(
    "it costs $4 or $10, between $5–$10, an escaped \\$x\\$, code `$x$`, and the shell path $HOME/$USER and $PATH:$HOME/bin.",
  );
  expect(parsed.formulas).toEqual([]);
  expect(parsed.code).toEqual(["$x$"]);
  expect(parsed.text).toBe(
    "it costs $4 or $10, between $5–$10, an escaped $x$, code $x$, and the shell path $HOME/$USER and $PATH:$HOME/bin.",
  );
});

test("an escaped dollar is a dollar everywhere", () => {
  const parsed = parse("a \\$ to \\$\\$\\$\\$ scale");
  expect(parsed.formulas).toEqual([]);
  expect(parsed.text).toBe("a $ to $$$$ scale");
});

test("a $$ with no closer is two characters, and the rest is Markdown", () => {
  const pid = parse(
    "the PID is $$ and the parent is $PPID\n\nthen a paragraph with **bold**.",
  );
  expect(pid.formulas).toEqual([]);
  expect(pid.text).toBe(
    "the PID is $$ and the parent is $PPID\nthen a paragraph with bold.",
  );
  expect(pid.bold).toEqual(["bold"]);
  const list = parse("$$\n- one\n- two\n\nafter **bold**");
  expect(list.formulas).toEqual([]);
  expect(list.items).toBe(2);
  expect(list.bold).toEqual(["bold"]);
  expect(list.text.startsWith("$$")).toBe(true);
});

test("a dollar before a code span does not reach into it", () => {
  const parsed = parse("$a`b$c`");
  expect(parsed.formulas).toEqual([]);
  expect(parsed.code).toEqual(["b$c"]);
});

test("a $$ block opens only at the start of a line, with a closer later", () => {
  expect(parse("  $$\nx\n$$").formulas).toEqual([display("x")]);
  // Not at the start of a line: inline, on one line, or text.
  expect(parse("a $$\nx\n$$").formulas).toEqual([]);
  expect(parse("$$\nx").formulas).toEqual([]);
  // A closer arriving makes it a formula.
  expect(parse("$$\nx\n$$").formulas).toEqual([display("x")]);
});

test("a $$ block is found inside a quote, a list and after a code fence", () => {
  expect(parse("> $$\n> x\n> $$").formulas).toEqual([display("x")]);
  expect(parse("- item\n\n  $$\n  y\n  $$").formulas).toEqual([display("y")]);
  const fenced = parse("```\n$$\n```\n\n$$\nz\n$$");
  expect(fenced.formulas).toEqual([display("z")]);
  expect(fenced.code).toEqual(["$$\n"]);
});

/** Known misses: the boundary rule keeps a formula from touching a letter or
 * a digit, so these read as text although they are formulas. */
test("known misses: a formula joined to a letter or a digit stays text", () => {
  for (const source of ["the $i$th element", "2$\\times$3"]) {
    const parsed = parse(source);
    expect(parsed.formulas, source).toEqual([]);
    expect(parsed.text, source).toBe(source);
  }
});

test("prices are text", () => {
  for (const source of [
    "It costs $4 or $10 today.",
    "Between $5–$10 per seat.",
    "Between $5-$10 per seat.",
    "$4 or $10",
    "pay $5 and then $10 more",
    "US$5 to US$10",
    "$ 5 and $ 10",
    "a $ b",
  ]) {
    const parsed = parse(source);
    expect(parsed.formulas, source).toEqual([]);
    expect(parsed.text, source).toBe(source);
  }
});

test("a price before a formula leaves the formula", () => {
  const parsed = parse("It costs $4 or $10 for $x$ units.");
  expect(parsed.formulas).toEqual([inline("x")]);
  expect(parsed.text).toBe("It costs $4 or $10 for ⟦x⟧ units.");
});

test("a closing dollar followed by a digit does not close", () => {
  expect(parse("$x$5").formulas).toEqual([]);
});

test("an escaped dollar is text, and in a formula is a TeX dollar", () => {
  const escaped = parse("\\$x\\$ and \\$5");
  expect(escaped.formulas).toEqual([]);
  expect(escaped.text).toBe("$x$ and $5");
  expect(parse("$a\\$b$").formulas).toEqual([inline("a\\$b")]);
});

test("code spans and code fences are not parsed", () => {
  const parsed = parse("`$x$` and ``$y$``\n\n```\n$$\nz\n$$\n$w$\n```");
  expect(parsed.formulas).toEqual([]);
  expect(parsed.code).toEqual(["$x$", "$y$", "$$\nz\n$$\n$w$\n"]);
});

test("an incomplete formula is text, and a completed one is math", () => {
  for (const [partial, whole, formula] of [
    ["so $x^2 + ", "so $x^2 + y$", inline("x^2 + y")],
    ["so $$x^2", "so $$x^2$$", display("x^2")],
    ["so $`x", "so $`x`$", inline("x")],
    ["$$\nx^2 +", "$$\nx^2 +\ny\n$$", display("x^2 +\ny")],
    ["$$\nx^2 +\ny\n$", "$$\nx^2 +\ny\n$$", display("x^2 +\ny")],
    ["$$", "$$\nz\n$$", display("z")],
    ["```math\nx^2", "```math\nx^2\n```", display("x^2")],
  ] as const) {
    const before = parse(partial);
    expect(before.formulas, partial).toEqual([]);
    expect(before.text, partial).toContain(partial.trim().split("\n")[0]);
    expect(parse(whole).formulas, whole).toEqual([formula]);
  }
});

test("every prefix of a reply parses, and an unclosed block does not swallow what follows", () => {
  const source =
    "Intro $a$ and $4 or $10.\n\n$$\nb\n$$\n\n```math\nc\n```\n\nOutro `$d$`.";
  for (let n = 0; n <= source.length; n++) parse(source.slice(0, n));
  const whole = parse(source);
  expect(whole.formulas).toEqual([inline("a"), display("b"), display("c")]);
  expect(whole.text.endsWith("Outro $d$.")).toBe(true);
});
