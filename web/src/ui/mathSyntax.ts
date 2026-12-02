// How prose math is parsed (docs/web-client.md, "Math in prose"). `remark-math`
// supplies the `$$` block construct and the mdast nodes. Its inline `$…$` and
// `$$…$$` constructs are replaced here, because their grammar has no white
// space, digit or word-boundary rule and would read `$4 or $10`, `$HOME/$USER`
// and `$PATH:$HOME/bin` as formulas. The replacement is a micromark construct
// on `$` with Pandoc's rule plus boundary rules; the `$$` block opens only
// when a closing `$$` follows; the GitHub `` $`…`$ `` form is an mdast
// transform; and an unclosed `math` fence is read as text. Nothing here renders:
// the nodes leave as `code.language-math` elements, which `rehype-katex`
// typesets once it has loaded (ui/math.ts).

import type {
  Code,
  Construct,
  Extension,
  State,
  Tokenizer,
} from "micromark-util-types";
import remarkMath from "remark-math";

// The token types `remark-math`'s own constructs emit, which `mdast-util-math`
// reads; this file's construct emits the same ones.
declare module "micromark-util-types" {
  interface TokenTypeMap {
    mathText: "mathText";
    mathTextData: "mathTextData";
    mathTextSequence: "mathTextSequence";
  }
}

const DOLLAR = 36;
const BACKSLASH = 92;
const BACKTICK = 96;
const SPACE = 32;
const OPENING_BRACKETS = new Set([40, 91, 123]); // ( [ {
const LETTER_OR_DIGIT = /[\p{L}\p{N}]/u;

/** A tab, a line ending or a virtual space (the negative codes), an ASCII
 * space, or anything Unicode counts as white space. */
function whitespace(code: Code): boolean {
  if (code === null || code < 0 || code === SPACE) return true;
  return /\s/u.test(String.fromCodePoint(code));
}

/** A letter or a digit, in any script. */
const wordLike = (code: Code) =>
  code !== null && code > 0 && LETTER_OR_DIGIT.test(String.fromCodePoint(code));

/** Where an inline formula may begin: after the start of the text, white
 * space, or punctuation, but not after a letter, a digit, `$` or `\`. */
function mayFollow(code: Code): boolean {
  return (
    whitespace(code) ||
    (!wordLike(code) && code !== DOLLAR && code !== BACKSLASH)
  );
}

/** Where an inline formula may end: before the end of the text, white space,
 * or punctuation, but not before a letter, a digit, `$` or an opening bracket. */
function mayPrecede(code: Code): boolean {
  return (
    whitespace(code) ||
    (!wordLike(code) && code !== DOLLAR && !OPENING_BRACKETS.has(code!))
  );
}

/** The inline construct, for `$…$` and `$$…$$`. The text just inside each
 * delimiter is not white space (Pandoc's rule), the character before the
 * opener and the character after the closer are the boundaries above, and the
 * formula holds no backtick and no line ending. The first unescaped `$`
 * after a one-dollar opener has to be a valid closer, or the opener is text:
 * `$4 or $10` and `$5–$10` have none. `\` makes the next character data, so
 * `\$` is a dollar in the TeX. An opener followed by a backtick is the GitHub
 * form, which a transform reads. A third `$` makes the sequence text. */
const dollarMath: Construct = {
  name: "dollarMath",
  tokenize: tokenizeDollarMath,
  previous: mayFollow,
};

function tokenizeDollarMath(
  ...[effects, ok, nok]: Parameters<Tokenizer>
): ReturnType<Tokenizer> {
  // The last character consumed inside the formula, and the opener's length.
  let before: Code = null;
  let size = 1;
  let lone: ReturnType<typeof effects.enter> | undefined;
  return open;

  function open(code: Code): ReturnType<State> {
    effects.enter("mathText");
    effects.enter("mathTextSequence");
    effects.consume(code);
    return second;
  }

  function second(code: Code): ReturnType<State> {
    if (code === DOLLAR) {
      effects.consume(code);
      size = 2;
      effects.exit("mathTextSequence");
      return afterOpen;
    }
    effects.exit("mathTextSequence");
    return afterOpen(code);
  }

  function afterOpen(code: Code): ReturnType<State> {
    if (code === DOLLAR || code === BACKTICK || whitespace(code)) {
      return nok(code);
    }
    effects.enter("mathTextData");
    return inData(code);
  }

  function inData(code: Code): ReturnType<State> {
    // A formula ends before the end of its line.
    if (
      code === null ||
      code === BACKTICK ||
      (code < 0 && code !== -2 && code !== -1)
    ) {
      return nok(code);
    }
    if (code === DOLLAR) {
      if (size === 1) {
        if (whitespace(before)) return nok(code);
        effects.exit("mathTextData");
        effects.enter("mathTextSequence");
        effects.consume(code);
        effects.exit("mathTextSequence");
        return afterClose;
      }
      // A `$` after white space cannot start the closer; it is data.
      if (!whitespace(before)) {
        effects.exit("mathTextData");
        lone = effects.enter("mathTextSequence");
        effects.consume(code);
        return secondClose;
      }
    }
    effects.consume(code);
    before = code;
    return code === BACKSLASH ? escaped : inData;
  }

  /** The character after the first `$` of a two-dollar closer. */
  function secondClose(code: Code): ReturnType<State> {
    if (code === DOLLAR) {
      effects.consume(code);
      effects.exit("mathTextSequence");
      return afterClose;
    }
    // A lone `$` inside a `$$` formula is data.
    lone!.type = "mathTextData";
    effects.exit("mathTextData");
    effects.enter("mathTextData");
    before = DOLLAR;
    return inData(code);
  }

  /** The character after a `\`, which cannot close the formula. */
  function escaped(code: Code): ReturnType<State> {
    if (code === null || (code < 0 && code !== -2 && code !== -1)) {
      return nok(code);
    }
    effects.consume(code);
    before = code;
    return inData;
  }

  function afterClose(code: Code): ReturnType<State> {
    if (!mayPrecede(code)) return nok(code);
    effects.exit("mathText");
    return ok(code);
  }
}

/** The lines of `source` (1-based, as micromark counts them) where a `$$`
 * block opens and a closing `$$` line follows. A line is read through the
 * block quote and list markers before it, and a `$$` inside a code fence is
 * not a fence of math. A block with no closer is not in the set, and a `$$`
 * that opens nothing stays text. */
export function mathBlockOpeners(source: string): Set<number> {
  const container = /^(?:[ \t]*>)*[ \t]*(?:(?:[-*+]|\d+[.)])[ \t]+)*/;
  const openers = new Set<number>();
  let fence: { char: string; size: number } | undefined;
  let block: { line: number; size: number } | undefined;
  source.split(/\r\n|\r|\n/).forEach((text, index) => {
    const line = index + 1;
    const body = text.slice(container.exec(text)![0].length);
    if (block !== undefined) {
      const closing = /^(\$+)[ \t]*$/.exec(body);
      if (closing !== null && closing[1].length >= block.size) {
        openers.add(block.line);
        block = undefined;
      }
    } else if (fence !== undefined) {
      const closing = /^(`{3,}|~{3,})[ \t]*$/.exec(body);
      if (
        closing !== null &&
        closing[1][0] === fence.char &&
        closing[1].length >= fence.size
      ) {
        fence = undefined;
      }
    } else {
      const opening = /^(`{3,}|~{3,})/.exec(body);
      if (opening !== null) {
        fence = { char: opening[1][0], size: opening[1].length };
        return;
      }
      const dollars = /^(\${2,})[^$]*$/.exec(body);
      if (dollars !== null) block = { line, size: dollars[1].length };
    }
  });
  return openers;
}

/** The `$$` block construct of `remark-math`, tried only on a line
 * `openers` names. micromark reads a block's lines as one unit and decides
 * block quotes and lists inside it before it knows whether a closer arrives,
 * so a block that turns out to be unclosed cannot be given back to the
 * paragraph rules. The decision is made from the source first instead
 * ([`mathBlockOpeners`]). */
function whenClosed(
  inner: Construct,
  openers: () => ReadonlySet<number>,
): Construct {
  return {
    ...inner,
    tokenize(effects, ok, nok) {
      const start = inner.tokenize.call(this, effects, ok, nok);
      return (code) =>
        openers().has(this.now().line) ? start(code) : nok(code);
    },
  };
}

/** The mdast nodes this file reads and writes. */
interface Node {
  type: string;
  value?: string;
  lang?: string | null;
  children?: Node[];
  position?: { start: { offset?: number }; end: { offset?: number } };
  data?: Record<string, unknown>;
}

/** `remark-math` builds a node with these hast hints; a node this file builds
 * has the same ones, so every route to a formula ends at one element shape. */
function inlineMath(value: string, display: boolean): Node {
  return {
    type: "inlineMath",
    value,
    data: {
      hName: "code",
      hProperties: {
        className: ["language-math", display ? "math-display" : "math-inline"],
      },
      hChildren: [{ type: "text", value }],
    },
  };
}

/** The `$` ending `node`'s source, which is not an escaped one. */
function endsWithDollar(node: Node, source: string): boolean {
  const end = node.position?.end.offset;
  if (end === undefined || source[end - 1] !== "$") return false;
  let slashes = 0;
  while (source[end - 2 - slashes] === "\\") slashes++;
  return slashes % 2 === 0;
}

/** The source of `node`, if it has a position. */
function sourceOf(node: Node, source: string): string | undefined {
  const start = node.position?.start.offset;
  const end = node.position?.end.offset;
  return start === undefined || end === undefined
    ? undefined
    : source.slice(start, end);
}

/** A `math` code fence whose last line is not a closing fence is a block still
 * being written: its source is read as text until the fence arrives. */
function unclosed(node: Node, source: string): boolean {
  const raw = sourceOf(node, source);
  if (raw === undefined) return false;
  const lines = raw.split(/\r\n|\r|\n/);
  const closing = /^[\s>]*(`{3,}|~{3,})\s*$/;
  return lines.length < 2 || !closing.test(lines[lines.length - 1]);
}

/** Replace the GitHub form's three siblings (text ending in `$`, inline code,
 * text starting with `$`) with one formula, and an inline `$$…$$` with a display one; and read a `math` fence still open as text. */
function transform(node: Node, source: string) {
  const children = node.children;
  if (children === undefined) return;
  for (let i = 0; i < children.length; i++) {
    const child = children[i];
    if (
      child.type === "code" &&
      child.lang === "math" &&
      unclosed(child, source)
    ) {
      const raw = sourceOf(child, source) ?? "";
      children[i] = {
        type: "paragraph",
        children: [{ type: "text", value: raw }],
      };
      continue;
    }
    if (child.type === "inlineMath") {
      // `$$x$$` inside a paragraph is display math, as in Pandoc and GitHub.
      if (child.position?.start.offset !== undefined) {
        const start = child.position.start.offset;
        if (source.startsWith("$$", start)) {
          children[i] = inlineMath(child.value ?? "", true);
        }
      }
      continue;
    }
    const before = children[i - 1];
    const after = children[i + 1];
    if (
      child.type === "inlineCode" &&
      before?.type === "text" &&
      after?.type === "text" &&
      endsWithDollar(before, source) &&
      after.position?.start.offset !== undefined &&
      source[after.position.start.offset] === "$"
    ) {
      const math = inlineMath(child.value ?? "", false);
      before.value = (before.value ?? "").slice(0, -1);
      after.value = (after.value ?? "").slice(1);
      const keep: Node[] = [];
      if (before.value !== "") keep.push(before);
      keep.push(math);
      if (after.value !== "") keep.push(after);
      children.splice(i - 1, 3, ...keep);
      i += keep.length - 2;
      continue;
    }
    transform(child, source);
  }
}

/** The remark plugin for prose math. Takes the `$$` block construct from
 * `remark-math`, drops its inline constructs for the one above, adds the
 * GitHub form, and leaves each formula as a `code.language-math` element for
 * the renderer. A ```` ```math ```` fence stays a `code` node with that
 * language, which `rehype-katex` also reads as display math. */
export function remarkProseMath(this: Processor) {
  remarkMath.call(this as never, { singleDollarTextMath: false });
  const extensions = (this.data() as { micromarkExtensions?: Extension[] })
    .micromarkExtensions!;
  // The extension `remark-math` has just added: `{ flow, text }`.
  const stock = extensions.pop()!;
  const fence = stock.flow?.[DOLLAR];
  const construct = (Array.isArray(fence) ? fence[0] : fence) as Construct;
  // The lines the parse in progress may open a block on, read from its source
  // by the parser this processor already has.
  let openers: ReadonlySet<number> = new Set();
  const parse = this.parser as Parse;
  this.parser = ((source, file) => {
    openers = mathBlockOpeners(source);
    return parse(source, file);
  }) satisfies Parse;
  extensions.push({
    flow: { [DOLLAR]: whenClosed(construct, () => openers) },
    text: { [DOLLAR]: dollarMath },
  });
  return (tree: Node, file: { value: unknown }) => {
    transform(tree, String(file.value));
  };
}

/** A unified parser: the source and its file in, a tree out. */
type Parse = (source: string, file: unknown) => unknown;

/** The part of a unified processor the plugin reaches. */
interface Processor {
  data(): object;
  parser: unknown;
}
