// The allowlist over what KaTeX produced for one formula (docs/web-client.md,
// "Math in prose"). `rehype-katex` turns TeX into markup; this module decides
// whether that markup is the kind KaTeX emits with `trust` off, element by
// element, attribute by attribute and style declaration by style declaration.
// It reads a hast subtree and nothing else, so it can be tested without KaTeX,
// and it does not import KaTeX, so it is not part of the main bundle either
// way: `rehypeMath.ts` is its only importer.
//
// The lists come from KaTeX's source (`src/mathMLTree.ts`, `src/domTree.ts`,
// every `setAttribute` and `style.` assignment under `src/`); the corpus test
// in `mathCheck.test.ts` renders one formula per feature family and fails when
// a KaTeX upgrade emits something the lists do not name.

/** A hast node as far as this check reads one. */
export interface HastNode {
  type: string;
  tagName?: string;
  properties?: Record<string, unknown>;
  children?: HastNode[];
  value?: string;
}

/** The elements KaTeX builds: `span` for the HTML tree; MathML for the
 * accessible tree (`MathNodeType` in `mathMLTree.ts`, less `mglyph`, which only
 * `\includegraphics` makes, and `mlabeledtr`, which no builder constructs); `svg`, `path` and `line` for stretchy glyphs
 * and `\cancel`. `a` (`\href`) and `img` (`\includegraphics`) are not here. */
const MATHML_ELEMENTS = [
  "math",
  "semantics",
  "annotation",
  "mtext",
  "mn",
  "mo",
  "mi",
  "mspace",
  "mover",
  "munder",
  "munderover",
  "msup",
  "msub",
  "msubsup",
  "mfrac",
  "mroot",
  "msqrt",
  "mtable",
  "mtr",
  "mtd",
  "mrow",
  "menclose",
  "mstyle",
  "mpadded",
  "mphantom",
];
const SVG_ELEMENTS = ["svg", "path", "line"];

/** Attributes by element, as hast property names (`aria-hidden` is
 * `ariaHidden`, `stroke-width` is `strokeWidth`). */
const HTML_PROPERTIES = ["className", "style", "ariaHidden"];
/** What KaTeX sets on MathML nodes with `setAttribute` or `attributes.*`
 * (`functions/*.ts`, `environments/*.ts`, `buildMathML.ts`, `stretchy.ts`). */
const MATHML_PROPERTIES = [
  "className",
  "style",
  "xmlns",
  "display",
  "encoding",
  "mathvariant",
  "mathcolor",
  "mathbackground",
  "mathsize",
  "stretchy",
  "fence",
  "separator",
  "accent",
  "accentunder",
  "largeop",
  "lspace",
  "rspace",
  "width",
  "height",
  "depth",
  "voffset",
  "minsize",
  "maxsize",
  "linethickness",
  "notation",
  "columnalign",
  "columnlines",
  "columnspacing",
  "rowspacing",
  "rowlines",
  "scriptlevel",
  "displaystyle",
  "linebreak",
];
/** What `SvgNode`, `PathNode` and `LineNode` carry. */
const SVG_PROPERTIES: Record<string, string[]> = {
  svg: ["xmlns", "width", "height", "style", "viewBox", "preserveAspectRatio"],
  path: ["d"],
  line: ["x1", "y1", "x2", "y2", "strokeWidth"],
};

const allowedProperties = new Map<string, Set<string>>([
  ["span", new Set(HTML_PROPERTIES)],
  ...MATHML_ELEMENTS.map((name): [string, Set<string>] => [
    name,
    new Set(MATHML_PROPERTIES),
  ]),
  ...SVG_ELEMENTS.map((name): [string, Set<string>] => [
    name,
    new Set(SVG_PROPERTIES[name]),
  ]),
]);

/** KaTeX's own error span: the TeX in a colour, with the parse error as its
 * title. The title is the one attribute whose value is free text. */
function isErrorSpan(element: HastNode): boolean {
  return (
    element.tagName === "span" &&
    classNames(element.properties?.className)?.includes("katex-error") === true
  );
}

function classNames(value: unknown): string[] | null {
  if (Array.isArray(value)) {
    return value.every((v) => typeof v === "string")
      ? (value as string[])
      : null;
  }
  if (typeof value === "string") return value.split(/\s+/).filter(Boolean);
  return null;
}

/** A class token as KaTeX writes it (`mord`, `size3`, `delim-size1`,
 * `vlist-t2`, `mtight`). */
const CLASS_TOKEN = /^[A-Za-z][A-Za-z0-9_-]*$/;
/** An attribute value as KaTeX writes one: lengths, keywords, numbers, the
 * XML namespaces, a path's data. */
const PLAIN_VALUE = /^[A-Za-z0-9\s.,:/%#+_*-]*$/;

function plainValue(value: unknown): boolean {
  if (typeof value === "number" || typeof value === "boolean") return true;
  return typeof value === "string" && PLAIN_VALUE.test(value);
}

// ---------------------------------------------------------------------------
// Style
// ---------------------------------------------------------------------------

const LENGTH = /^[-+]?(?:\d+\.?\d*|\.\d+)(?:em|ex|px|pt|pc|mm|cm|in|%)?$/;
const COLOR = /^(?:#[0-9a-f]{3,8}|[a-z]+|var\(--warn\))$/i;
const BORDER_STYLE = /^(?:solid|dashed|dotted|double|none)$/;

function lengths(min: number, max: number): (value: string) => boolean {
  return (value) => {
    const parts = value.split(/\s+/);
    return parts.length >= min && parts.length <= max && parts.every(isLength);
  };
}

function isLength(token: string): boolean {
  return LENGTH.test(token);
}

/** The CSS properties KaTeX writes inline (`CssStyle` in `domTree.ts`, and
 * the `style` attributes set by `\pmb`, `\fbox`, `\colorbox`, delimiters), each
 * with the form of value it takes. `position` is `relative` only: a limit's
 * baseline shift in `functions/op.ts`. There is no `z-index`, `font-size`,
 * `background`, `float`, `display` or `content`. */
const STYLE_VALUES: Record<string, (value: string) => boolean> = {
  height: lengths(1, 1),
  width: lengths(1, 1),
  "min-width": lengths(1, 1),
  top: lengths(1, 1),
  bottom: lengths(1, 1),
  left: lengths(1, 1),
  "margin-left": lengths(1, 1),
  "margin-right": lengths(1, 1),
  "margin-top": lengths(1, 1),
  margin: lengths(1, 4),
  "padding-left": lengths(1, 1),
  "vertical-align": lengths(1, 1),
  "border-width": lengths(1, 4),
  "border-top-width": lengths(1, 1),
  "border-bottom-width": lengths(1, 1),
  "border-right-width": lengths(1, 1),
  "border-style": (value) => BORDER_STYLE.test(value),
  "border-right-style": (value) => BORDER_STYLE.test(value),
  "border-color": (value) => COLOR.test(value),
  border: (value) =>
    value
      .split(/\s+/)
      .every((t) => isLength(t) || BORDER_STYLE.test(t) || COLOR.test(t)),
  color: (value) => COLOR.test(value),
  "background-color": (value) => COLOR.test(value),
  "text-shadow": lengths(3, 3),
  position: (value) => value === "relative",
};

/** What a value may not contain whatever its property: a function that fetches
 * or evaluates, an at-rule, an escape, a comment, an `!important`. */
const FORBIDDEN_IN_VALUE = /url\(|expression\(|@|\\|\/\*|!/i;

/** Why a `style` value is not allowed, or `null`. */
function badStyle(style: unknown): string | null {
  if (typeof style !== "string") return "style is not a string";
  for (const declaration of style.split(";")) {
    if (declaration.trim() === "") continue;
    const colon = declaration.indexOf(":");
    if (colon < 0) return `style declaration without a colon: ${declaration}`;
    const property = declaration.slice(0, colon).trim().toLowerCase();
    const value = declaration.slice(colon + 1).trim();
    const check = Object.hasOwn(STYLE_VALUES, property)
      ? STYLE_VALUES[property]
      : undefined;
    if (check === undefined) return `style property not allowed: ${property}`;
    if (FORBIDDEN_IN_VALUE.test(value) || !check(value.toLowerCase()))
      return `style value not allowed: ${property}: ${value}`;
  }
  return null;
}

// ---------------------------------------------------------------------------
// The walk
// ---------------------------------------------------------------------------

/** The MathML attributes that hold a colour: the error colour is a
 * `var(--warn)`, which the plain value pattern does not take. */
const COLOR_PROPERTIES = new Set(["mathcolor", "mathbackground"]);

function badProperty(element: HastNode, allowed: Set<string>): string | null {
  const properties = element.properties ?? {};
  for (const [name, value] of Object.entries(properties)) {
    if (value === undefined || value === null) continue;
    const where = `<${element.tagName}> ${name}`;
    if (name === "title" && isErrorSpan(element)) continue;
    if (!allowed.has(name)) return `${where}: attribute not allowed`;
    if (name === "className") {
      const tokens = classNames(value);
      if (tokens === null || !tokens.every((t) => CLASS_TOKEN.test(t)))
        return `${where}: class not allowed`;
    } else if (name === "style") {
      const bad = badStyle(value);
      if (bad !== null) return `${where}: ${bad}`;
    } else if (COLOR_PROPERTIES.has(name)) {
      if (typeof value !== "string" || !COLOR.test(value))
        return `${where}: value not allowed`;
    } else if (!plainValue(value)) {
      return `${where}: value not allowed`;
    }
  }
  return null;
}

function badNode(node: HastNode): string | null {
  if (node.type === "text")
    return typeof node.value === "string" ? null : "text without a value";
  if (node.type !== "element") return `${node.type} node not allowed`;
  // An element with content outside `children` (a `template`) is not KaTeX's.
  if (node.tagName === undefined || "content" in node)
    return "element without a name, or with content";
  const allowed = allowedProperties.get(node.tagName);
  if (allowed === undefined) return `<${node.tagName}> not allowed`;
  const bad = badProperty(node, allowed);
  if (bad !== null) return bad;
  for (const child of node.children ?? []) {
    const inner = badNode(child);
    if (inner !== null) return inner;
  }
  return null;
}

/** The first thing in the nodes KaTeX produced for one formula that is not on
 * the lists, as a sentence for a test failure; `null` when all of it is. An
 * empty list is a reason too. The caller shows the formula's source instead
 * of any of it (`rehypeMath.ts`); nothing is removed from the tree. */
export function formulaRejection(nodes: readonly HastNode[]): string | null {
  if (nodes.length === 0) return "no nodes";
  for (const node of nodes) {
    const bad = badNode(node);
    if (bad !== null) return bad;
  }
  return null;
}

/** Whether every node KaTeX produced for one formula is on the lists. */
export function formulaAllowed(nodes: readonly HastNode[]): boolean {
  return formulaRejection(nodes) === null;
}
