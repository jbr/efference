// `rehype-katex` with the allowlist over its output (docs/web-client.md, "Math
// in prose"). This module is what `loadMath` imports, so KaTeX, the plugin and
// the check arrive together and nothing else imports any of them.
//
// Each formula runs through `rehype-katex` on a tree of its own: a detached
// `div` holding the formula's node. The nodes that came out are checked
// (`formulaAllowed`) before they reach the document, and only then replace the
// formula. A formula whose output fails the check stays as the node the parser
// produced, a `code.language-math` that the `code` component draws as its TeX.
// The original node is the source of that text, so what a reader sees for a
// rejected formula is what they saw before the renderer loaded. Because the
// document is only changed by this module's own replacement, no ordering of
// plugins can render KaTeX's output unchecked.

import rehypeKatex from "rehype-katex";
import { formulaAllowed, type HastNode } from "./mathCheck.ts";

type Katex = ReturnType<typeof rehypeKatex>;
type Tree = Parameters<Katex>[0];
type File = Parameters<Katex>[1];
type KatexOptions = Parameters<typeof rehypeKatex>[0];

function classes(node: HastNode): string[] {
  const value = node.properties?.className;
  return Array.isArray(value) ? (value as string[]) : [];
}

function isMath(node: HastNode): boolean {
  if (node.type !== "element") return false;
  const names = classes(node);
  return (
    names.includes("language-math") ||
    names.includes("math-display") ||
    names.includes("math-inline")
  );
}

/** The node `rehype-katex` replaces for `node`: a `pre` whose `code` child
 * is a fenced formula, or the formula element itself. */
function isFormula(node: HastNode): boolean {
  if (isMath(node)) return true;
  return (
    node.tagName === "pre" &&
    (node.children ?? []).some(
      (child) =>
        child.tagName === "code" && classes(child).includes("language-math"),
    )
  );
}

/** Typeset one formula on a tree of its own; the nodes KaTeX made, or `null`
 * when there are none or any is not on the lists. */
function typeset(
  katex: Katex,
  formula: HastNode,
  file: File,
): HastNode[] | null {
  const holder: HastNode = {
    type: "element",
    tagName: "div",
    properties: {},
    children: [formula],
  };
  const root = { type: "root", children: [holder] };
  try {
    katex(root as unknown as Tree, file);
  } catch {
    return null;
  }
  const produced = holder.children ?? [];
  if (produced.includes(formula)) return null;
  return formulaAllowed(produced) ? produced : null;
}

function walk(katex: Katex, node: HastNode, file: File): void {
  const children = node.children;
  if (children === undefined) return;
  for (let index = 0; index < children.length; index++) {
    const child = children[index];
    if (!isFormula(child)) {
      walk(katex, child, file);
      continue;
    }
    const produced = typeset(katex, child, file);
    // A rejected formula stays as the parser's node.
    if (produced === null) continue;
    children.splice(index, 1, ...produced);
    index += produced.length - 1;
  }
}

/** Wrap a KaTeX transform so that each formula it makes is checked: the
 * document receives the transform's output for a formula only when it passes,
 * and the formula's own node otherwise. */
export function withCheck(katex: Katex) {
  return function (tree: Tree, file: File): undefined {
    walk(katex, tree as unknown as HastNode, file);
  };
}

/** `rehype-katex` with the check on each formula; takes `rehype-katex`'s
 * options. */
export default function rehypeCheckedKatex(options?: KatexOptions) {
  return withCheck(rehypeKatex(options));
}
