// Prose rendering (docs/web-client.md). User turns, assistant text,
// thinking, and consolidation-mark notes are markdown and render as such;
// tool output is not prose and does not come through here — the cordon owns
// its representation. Thinking is markdown on the same footing as the rest; the
// reversal trigger it landed with was retired as measured-inert (docs/web-client.md).
//
// The renderer produces a React element tree, never an HTML string: the
// text is model-authored, and a page holding a session credential must
// never turn untrusted content into markup (docs/web-client.md).
// Two properties of react-markdown carry that, and both are defaults rather
// than configuration — raw HTML is escaped unless `rehype-raw` is added, and
// `defaultUrlTransform` passes only http/https/irc/ircs/mailto/xmpp, so a
// `javascript:` or `data:` link in a model's output does not survive into an
// href. Neither should be switched off without reading that section.

import { useMemo, type ReactNode } from "react";
import type { Components } from "react-markdown";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { ArtifactKind, ArtifactLink } from "../api/types.ts";
import { Artifact, ArtifactPlaceholder } from "./Artifact.tsx";
import { Code } from "./Code.tsx";
import { MathRequest, useMath } from "./math.ts";
import { MathSource } from "./MathSource.tsx";
import type { MarkdownAtoms } from "./markdownAtoms.tsx";
import { remarkProseMath } from "./mathSyntax.ts";

/** A fenced block goes through the same highlighter as a tool result body,
 * so prose code and tool code are coloured by one language map rather than
 * two. Only a fence carries `language-*`; inline code has no class and stays
 * an ordinary `<code>`. `<pre>` unwraps to nothing because `Code` renders
 * its own. */
const components: Components = {
  pre: ({ children }) => <>{children}</>,
  code: ({ className, children }) => fencedCode(className, children),
};

function fencedCode(className: string | undefined, children: ReactNode) {
  const lang = /language-(\w+)/.exec(className ?? "")?.[1];
  if (lang === undefined) return <code>{children}</code>;
  // A formula the renderer has not typeset yet (ui/math.ts); typeset ones no
  // longer arrive here.
  if (lang === "math")
    return <MathSource className={className}>{children}</MathSource>;
  return <Code text={String(children).replace(/\n$/, "")} lang={lang} />;
}

/** One assistant text block's place among its entry's, and the links the entry
 * view carries for its artifacts (docs/artifacts.md). */
interface ArtifactContext {
  textBlock: number;
  links: readonly ArtifactLink[];
}

/** The hast properties the fence numbering leaves on an artifact's `<code>`:
 * its ordinal and its kind. */
const ARTIFACT_FENCE = "dataArtifactFence";
const ARTIFACT_KIND = "dataArtifactKind";

/** An artifact fence whose link the entry view carries renders as its
 * sandboxed frame; one without a link (a mismatch, a session with no id) stays
 * code, which `language-(\w+)` reads as HTML or Mermaid. */
function artifactComponents({ textBlock, links }: ArtifactContext): Components {
  return {
    ...components,
    code: ({ className, children, node }) => {
      const fence = node?.properties[ARTIFACT_FENCE];
      const kind = node?.properties[ARTIFACT_KIND];
      const link = links.find(
        (link) =>
          link.text_block === textBlock &&
          link.fence === fence &&
          link.kind === kind,
      );
      if (link === undefined) return fencedCode(className, children);
      return (
        <Artifact
          kind={link.kind}
          source={String(children).replace(/\n$/, "")}
          url={link.url}
        />
      );
    },
  };
}

/** While a reply streams, an artifact fence draws as a placeholder line with
 * its source folded beneath; the frame replaces it once the entry commits and
 * its view carries the fence's link. */
const placeholderComponents: Components = {
  ...components,
  code: ({ className, children, node }) => {
    const kind = node?.properties[ARTIFACT_KIND];
    if (kind !== "html" && kind !== "mermaid")
      return fencedCode(className, children);
    return (
      <ArtifactPlaceholder
        kind={kind}
        source={String(children).replace(/\n$/, "")}
      />
    );
  },
};

/** The shape of a hast node this file needs — structural, because hast's own
 * types are a transitive dependency this package does not declare. */
interface StampNode {
  type: string;
  tagName?: string;
  position?: { start: { line: number }; end: { line: number } };
  properties?: Record<string, unknown>;
  data?: { meta?: string | null };
  children?: StampNode[];
}

/** The info string each kind of artifact fence opens with. */
const ARTIFACT_INFO = new Map<unknown, ArtifactKind>([
  ["language-html-artifact", "html"],
  ["language-mermaid", "mermaid"],
]);

/** Number the text block's artifact fences, of both kinds, in document order:
 * the count the server makes over the same text (src/record/artifact.rs), each by
 * CommonMark's rules; `artifact-fences.json` holds the cases both sides are
 * tested against. remark puts an info string's first word in the class and
 * the rest in `meta`, so `html-artifact preview` is not one. */
const numberArtifactFences = () => (tree: StampNode) => {
  let fence = 0;
  const visit = (node: StampNode) => {
    const className = node.properties?.className;
    const kind = Array.isArray(className)
      ? className
          .map((name) => ARTIFACT_INFO.get(name))
          .find((kind) => kind !== undefined)
      : undefined;
    if (
      node.type === "element" &&
      node.tagName === "code" &&
      kind !== undefined &&
      (node.data?.meta ?? "") === ""
    ) {
      node.properties = {
        ...node.properties,
        [ARTIFACT_FENCE]: fence,
        [ARTIFACT_KIND]: kind,
      };
      fence += 1;
    }
    for (const child of node.children ?? []) visit(child);
  };
  visit(tree);
};

/** Stamp `data-changed` onto every top-level block whose source lines overlap
 * a changed range — the file viewer's markdown highlight, at block granularity
 * by design (docs/web-client.md). mdast/hast `position` is the
 * source-to-output mapping, so the one line diff serves this view too; the
 * stamp is an attribute and the tint is CSS. */
const stampChanged =
  (ranges: [number, number][]) => () => (tree: StampNode) => {
    for (const node of tree.children ?? []) {
      if (node.type !== "element" || node.position === undefined) continue;
      const start = node.position.start.line;
      const end = node.position.end.line;
      if (ranges.some(([a, b]) => a <= end && start <= b)) {
        node.properties = { ...node.properties, "data-changed": "" };
      }
    }
  };

/** A link the caller follows: `follow` opens it in place, and `href`, when
 * present, replaces the authored URL on the anchor so the browser's own
 * affordances — a modified click, a middle click, copy-link, the context
 * menu — name what the link opens rather than the page it is written on. */
export type FollowedLink = {
  href?: string;
  /** What the link opens, in words a reader recognizes — a workspace path. It
   * is shown on hover, since an installed app has no status bar for a URL. */
  names?: string;
  follow: () => void;
};

/** An anchor's hover text: where the link goes, under the authored title when
 * the Markdown gave one. */
function hoverTitle(authored: unknown, goes: string | undefined) {
  const title =
    typeof authored === "string" && authored !== "" ? authored : null;
  if (goes === undefined || goes === "") return title ?? undefined;
  return title === null ? goes : `${title}\n${goes}`;
}

/** Resolves a link the caller follows itself, or `null` for one it leaves to
 * the browser — the viewer's and the transcript's relative file links
 * (ui/fileLinks.ts). */
export type FollowLink = (href: string) => FollowedLink | null;

/** The `a` override every render carries (docs/web-client.md). A link the
 * caller follows opens in place on a plain click — a modified click, a
 * middle click, copy-link and the context menu use the anchor's `href`,
 * which a followed link may replace with the URL that names its target. A
 * link left to the browser opens in a new tab when it is cross-origin, and
 * in the viewer, which must not unload the session for a link it does not
 * follow, whenever it is not followed. A `mailto:`-style URL has no origin
 * and stays as written. Every link's hover text says where it goes — a
 * followed link's workspace path, otherwise its `href` — under the authored
 * `title` when there is one.
 */
function linkComponents(
  followLink: FollowLink | undefined,
  unfollowedBlank: boolean,
): Pick<Components, "a"> {
  return {
    // react-markdown adds its hast `node` to every component's props; it is
    // stripped here because a DOM element takes only the anchor's own
    // attributes, which pass through as `rest`. The binding exists to be
    // removed from the spread, not used.
    // eslint-disable-next-line @typescript-eslint/no-unused-vars
    a: ({ node, href, children, ...rest }) => {
      const followed = href === undefined ? null : (followLink?.(href) ?? null);
      if (followed !== null)
        return (
          <a
            {...rest}
            title={hoverTitle(rest.title, followed.names ?? href)}
            href={followed.href ?? href}
            onClick={(e) => {
              if (
                e.button !== 0 ||
                e.metaKey ||
                e.ctrlKey ||
                e.shiftKey ||
                e.altKey
              )
                return;
              e.preventDefault();
              // A call's brief row renders its intent inside the row's own
              // button: following the link is not also a click on the row.
              e.stopPropagation();
              followed.follow();
            }}
          >
            {children}
          </a>
        );
      let crossOrigin = false;
      if (href !== undefined) {
        try {
          const origin = new URL(href, window.location.href).origin;
          crossOrigin = origin !== "null" && origin !== window.location.origin;
        } catch {
          crossOrigin = false;
        }
      }
      if (crossOrigin || unfollowedBlank)
        return (
          <a
            {...rest}
            title={hoverTitle(rest.title, href)}
            href={href}
            target="_blank"
            rel="noopener noreferrer"
          >
            {children}
          </a>
        );
      return (
        <a {...rest} title={hoverTitle(rest.title, href)} href={href}>
          {children}
        </a>
      );
    },
  };
}

/** Block prose parses math as well as GFM; the one-line [`InlineMarkdown`]
 * does not. */
const remarkPlugins = [remarkGfm, remarkProseMath];

export function Markdown({
  children,
  changedLines,
  followLink,
  artifacts,
  unfollowedBlank,
  streamingArtifacts = false,
  atoms,
}: {
  children: string;
  /** 1-based source line ranges to stamp as changed (the file viewer);
   * absent everywhere else. */
  changedLines?: [number, number][];
  /** Resolves the links the caller follows in place — the file viewer's
   * relative links and the transcript's workspace links (ui/fileLinks.ts);
   * everything else is left to the browser. */
  followLink?: FollowLink;
  /** The file viewer's regime: a link it does not follow opens in a new
   * tab whatever its origin, because no link may unload the session the
   * viewer sits on. Absent in the transcript, where only a cross-origin
   * link does. */
  unfollowedBlank?: boolean;
  /** Supplied only by the committed session transcript, for an entry whose
   * view carries artifact links. */
  artifacts?: ArtifactContext;
  /** Supplied by the session transcript's streaming tail: artifact fences in
   * text not yet committed draw as placeholders. */
  streamingArtifacts?: boolean;
  atoms?: MarkdownAtoms;
}) {
  // Both memos key on the context's values, not its object: callers build it
  // inline, and a fresh `code` component on every render would remount every
  // code block, reloading each artifact frame on every streamed token.
  const textBlock = artifacts?.textBlock;
  const links = artifacts?.links;
  const math = useMath(children);
  // Memoized because a fresh plugin array makes react-markdown reprocess on
  // every render of the caller.
  const rehypePlugins = useMemo(
    () => [
      ...(links === undefined && !streamingArtifacts
        ? []
        : [numberArtifactFences]),
      ...(changedLines === undefined || changedLines.length === 0
        ? []
        : [stampChanged(changedLines)]),
      ...math.plugins,
    ],
    [changedLines, links, streamingArtifacts, math.plugins],
  );
  // Memoized because a fresh components object makes react-markdown
  // reprocess on every render of the caller.
  const linked = useMemo<Components>(() => {
    const base = streamingArtifacts
      ? placeholderComponents
      : textBlock === undefined || links === undefined
        ? components
        : artifactComponents({ textBlock, links });
    return { ...base, ...linkComponents(followLink, unfollowedBlank ?? false) };
  }, [followLink, links, streamingArtifacts, textBlock, unfollowedBlank]);
  return (
    <div className="prose">
      <MathRequest value={math.request}>
        <ReactMarkdown
          remarkPlugins={
            atoms === undefined
              ? remarkPlugins
              : [...remarkPlugins, atoms.plugin]
          }
          rehypePlugins={rehypePlugins}
          components={
            atoms === undefined ? linked : { ...linked, span: atoms.span }
          }
        >
          {children}
        </ReactMarkdown>
      </MathRequest>
    </div>
  );
}

/** The inline marks only — code, emphasis, links — for a one-line annotation
 * (the triager's note) that sits in running text rather than as a block.
 * Block structure is unwrapped rather than rendered: a note is one run of
 * text, and a stray `#` or list marker in it is not a heading or a list. The
 * same safety defaults as [`Markdown`] hold. */
const INLINE_ELEMENTS = ["p", "code", "em", "strong", "a", "del"];

export function InlineMarkdown({
  children,
  followLink,
}: {
  children: string;
  /** Resolves the links the caller follows in place — the same workspace
   * links the block renders follow (ui/fileLinks.ts); a link the caller
   * leaves to the browser opens in a new tab when it is cross-origin, and
   * stays with the browser otherwise (docs/web-client.md). */
  followLink?: FollowLink;
}) {
  // Memoized because a fresh components object makes react-markdown
  // reprocess on every render of the caller.
  const components = useMemo<Components>(
    () => ({
      p: ({ children }) => <>{children}</>,
      ...linkComponents(followLink, false),
    }),
    [followLink],
  );
  return (
    <ReactMarkdown
      remarkPlugins={[remarkGfm]}
      allowedElements={INLINE_ELEMENTS}
      unwrapDisallowed
      components={components}
    >
      {children}
    </ReactMarkdown>
  );
}
