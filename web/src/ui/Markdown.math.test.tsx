// @vitest-environment jsdom
// Math in rendered prose (docs/web-client.md, "Math in prose"): KaTeX and its
// stylesheet are fetched only when a parsed formula needs drawing, a formula
// is typeset into elements, and a formula that cannot be typeset shows its
// source without taking the rest of the reply with it. Which spellings are
// formulas is ui/mathSyntax.test.tsx.

import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, test, vi } from "vitest";
import { InlineMarkdown, Markdown } from "./Markdown.tsx";
import { loadMath } from "./math.ts";

vi.hoisted(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
});

// A mock factory runs when its module is first imported, so each counter
// is the number of times the import happened.
const imported = vi.hoisted(() => ({ katex: 0, css: 0 }));
vi.mock("rehype-katex", async (original) => {
  imported.katex++;
  return original();
});
vi.mock("katex/dist/katex.min.css", () => {
  imported.css++;
  return {};
});

// A formula whose text contains `rejectme` fails the allowlist, whatever KaTeX
// made of it: the hand-built subtrees are in ui/mathCheck.test.ts, and this
// is the render of a rejection.
vi.mock("./mathCheck.ts", async (original) => {
  const real = await original<typeof import("./mathCheck.ts")>();
  return {
    ...real,
    formulaAllowed: (nodes: Parameters<typeof real.formulaAllowed>[0]) =>
      !JSON.stringify(nodes).includes("rejectme") && real.formulaAllowed(nodes),
  };
});

const mounted: (() => void)[] = [];
afterEach(() => {
  for (const unmount of mounted.splice(0)) unmount();
});

function mount() {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  mounted.push(() => act(() => root.unmount()));
  return {
    host,
    render: (node: ReactNode) =>
      act(async () => {
        root.render(node);
      }),
    /** Wait for the math import and the render that follows it. */
    loaded: () =>
      act(async () => {
        await loadMath();
      }),
  };
}

const PLAIN = [
  "# Heading",
  "",
  "Some **prose** with `code`, a [link](https://example.com/a), and prices:",
  "$4 or $10, $5–$10, and an escaped \\$x\\$.",
  "",
  "```ts",
  "const price = `$${amount}`;",
  "```",
  "",
  "| a | b |",
  "| - | - |",
  "| 1 | 2 |",
].join("\n");

// This test comes first: the loader keeps what it has imported for the life
// of the module, so a later test's formula would have loaded it already.
test("plain Markdown does not import KaTeX or its stylesheet", async () => {
  const view = mount();
  await view.render(<Markdown>{PLAIN}</Markdown>);
  await view.render(<InlineMarkdown>{"inline `$x$` and $y$"}</InlineMarkdown>);
  expect(imported).toEqual({ katex: 0, css: 0 });
  await view.render(<Markdown>{PLAIN}</Markdown>);
  expect(view.host.querySelector("strong")).not.toBeNull();
  expect(imported).toEqual({ katex: 0, css: 0 });

  await view.render(<Markdown>{"Now a formula: $x^2$."}</Markdown>);
  await view.loaded();
  expect(imported).toEqual({ katex: 1, css: 1 });
  expect(view.host.querySelector(".katex")).not.toBeNull();
});

test("inline and display formulas are typeset into elements", async () => {
  const view = mount();
  await view.render(
    <Markdown>
      {"Inline $x^2$ here.\n\n$$\n\\frac{a}{b}\n$$\n\n```math\n\\sqrt{c}\n```"}
    </Markdown>,
  );
  await view.loaded();
  expect(view.host.querySelectorAll("p > .katex")).toHaveLength(1);
  const display = view.host.querySelectorAll(".katex-display");
  expect(display).toHaveLength(2);
  // The TeX stays in the MathML for a screen reader and for copying.
  expect(
    view.host.querySelector('annotation[encoding="application/x-tex"]')
      ?.textContent,
  ).toBe("x^2");
  // KaTeX's output is elements, and nothing is left of the placeholder.
  expect(view.host.querySelector(".math-source")).toBeNull();
  // Its inline styles are set through the style object, not as markup.
  const styled = view.host.querySelector<HTMLElement>(".katex-html [style]");
  expect(styled).not.toBeNull();
  expect(styled?.style.length).toBeGreaterThan(0);
});

test("KaTeX does not run the TeX commands that need trust", async () => {
  const view = mount();
  await view.render(
    <Markdown>
      {"$\\href{https://example.com}{x}$ and $\\htmlClass{evil}{y}$"}
    </Markdown>,
  );
  await view.loaded();
  expect(view.host.querySelector("a")).toBeNull();
  expect(view.host.querySelector(".evil")).toBeNull();
});

test("a formula that fails the allowlist shows its source and the others render", async () => {
  const view = mount();
  await view.render(
    <Markdown>
      {
        "Before $a$ then $\\text{rejectme}$ and $b$.\n\n$$\n\\sqrt{rejectme}\n$$\n\n$$\nc\n$$"
      }
    </Markdown>,
  );
  await view.loaded();
  const sources = view.host.querySelectorAll(".math-source");
  expect(sources).toHaveLength(2);
  expect(sources[0].textContent).toBe("\\text{rejectme}");
  expect(sources[0].classList.contains("math-display")).toBe(false);
  expect(sources[1].textContent).toBe("\\sqrt{rejectme}");
  expect(sources[1].classList.contains("math-display")).toBe(true);
  // The rejected formula's KaTeX output is nowhere on the page.
  expect(view.host.querySelectorAll(".katex")).toHaveLength(3);
  expect(view.host.textContent).not.toContain("x-tex");
  // The formulas around them are typeset.
  expect(view.host.querySelectorAll("p > .katex")).toHaveLength(2);
  expect(view.host.querySelectorAll(".katex-display")).toHaveLength(1);
});

test("invalid TeX shows its source and leaves the rest of the reply", async () => {
  const view = mount();
  await view.render(
    <Markdown>
      {
        "Before **bold** $\\frac{1$ middle $y$ and\n\n$$\n\\notacommand{\n$$\n\nAfter *em*."
      }
    </Markdown>,
  );
  await view.loaded();
  const errors = view.host.querySelectorAll(".katex-error");
  expect(errors).toHaveLength(2);
  expect(errors[0].textContent).toBe("\\frac{1");
  expect(errors[1].textContent).toBe("\\notacommand{");
  // The formula between the two failures and the prose around them render.
  expect(view.host.querySelectorAll(".katex")).toHaveLength(1);
  expect(view.host.querySelector("strong")?.textContent).toBe("bold");
  expect(view.host.querySelector("em")?.textContent).toBe("em");
});

test("a formula streamed in pieces is text until complete, then typeset", async () => {
  const view = mount();
  await view.render(<Markdown>{"So $x^2 + "}</Markdown>);
  expect(view.host.textContent).toBe("So $x^2 +");
  expect(view.host.querySelector(".katex, .math-source")).toBeNull();

  await view.render(<Markdown>{"So $x^2 + y$ and"}</Markdown>);
  await view.loaded();
  expect(view.host.querySelector(".katex")).not.toBeNull();

  // Once the renderer is in, a later formula needs no placeholder first.
  await view.render(<Markdown>{"So $x^2 + y$ and $z$"}</Markdown>);
  expect(view.host.querySelectorAll(".katex")).toHaveLength(2);
  expect(view.host.querySelector(".math-source")).toBeNull();
});

test("a Markdown mounted after the renderer loaded draws a formula typeset on its first render", async () => {
  const view = mount();
  await view.render(<Markdown>{"$x$"}</Markdown>);
  await view.loaded();
  const again = mount();
  await again.render(<Markdown>{"Fresh $y$."}</Markdown>);
  expect(again.host.querySelector(".katex")).not.toBeNull();
  expect(again.host.querySelector(".math-source")).toBeNull();
});

test("the one-line Markdown reads no math", async () => {
  const view = mount();
  await view.render(
    <InlineMarkdown>{"a note on $x$ and $$y$$"}</InlineMarkdown>,
  );
  await view.loaded();
  expect(view.host.textContent).toBe("a note on $x$ and $$y$$");
  expect(view.host.querySelector(".katex, .math-source")).toBeNull();
});
