import { PinnedBox } from "./Thinking.tsx";
import { SummaryPreview } from "./SideStreams.tsx";
// The transcript's items at their levels (docs/web-client.md, "Detail by
// recency"; the rules are ui/transcriptLevels.ts): a call whole, capped under
// a fade, or as a one-line row; thinking whole, previewed, or as a pill; and
// the live thinking tail, which scrolls inside itself. User turns and
// assistant prose always render whole, through the ordinary leaf renderer.

import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { CallId, ContentBlock } from "../api/types.ts";
import { assistantView } from "../session/assistant.ts";
import type { CallNode, LeafNode, TranscriptNode } from "../session/tree.ts";
import { resultRender } from "../render/parse.ts";
import { callView } from "./signature.ts";
import { InlineMarkdown, Markdown } from "./Markdown.tsx";
import type { FollowLink } from "./Markdown.tsx";
import {
  flatten,
  isThinking,
  type Level,
  levelsFor,
  THINKING_FLOOR,
  wordCount,
} from "./transcriptLevels.ts";
import "./Transcript.css";

const joinText = (blocks: ContentBlock[]) =>
  blocks
    .map((b) =>
      "Text" in b
        ? b.Text
        : "Thinking" in b
          ? b.Thinking.text
          : "[redacted thinking]",
    )
    .join("\n\n");

/** A thinking block at a level. Short blocks ignore the level. A long one in
 * the recent tier stays in the box it streamed in, stopped at its last line,
 * so committing it moves nothing; older tiers preview it or fold it to a
 * pill. */
function Thinking({
  text,
  level,
  followLink,
}: {
  text: string;
  level: Level;
  /** The workspace links the transcript follows; absent in embedded
   * specimens (docs/web-client.md). */
  followLink?: FollowLink;
}) {
  const [open, setOpen] = useState(false);
  const words = wordCount(text);
  const effective = open || words <= THINKING_FLOOR ? "whole" : level;
  if (effective === "brief") {
    return (
      <button className="t-fold" onClick={() => setOpen(true)}>
        Thought · {words} words
      </button>
    );
  }
  if (effective === "trimmed") {
    return (
      <Capped
        short
        label={`Show all ${words} words`}
        onExpand={() => setOpen(true)}
      >
        <div className="t-thinking">
          <Markdown followLink={followLink}>{text}</Markdown>
        </div>
      </Capped>
    );
  }
  if (effective === "full") {
    return (
      <>
        <div className="t-box-head">
          Thought · {words} words ·{" "}
          <button className="t-box-open" onClick={() => setOpen(true)}>
            show all
          </button>
        </div>
        <PinnedBox grows={text} className="t-thinking">
          <Markdown followLink={followLink}>{text}</Markdown>
        </PinnedBox>
      </>
    );
  }
  return (
    <div className="t-thinking">
      <Markdown followLink={followLink}>{text}</Markdown>
    </div>
  );
}

/** A running command's output, in its call's result slot: the tail in the
 * same pinned box, under a header counting lines. The triaged result replaces
 * it when it lands. */
export function LiveResult({ text }: { text: string }) {
  const lines = text.split("\n").length;
  return (
    <div className="block t-live-result">
      <div className="kind result-head">
        running · {lines} {lines === 1 ? "line" : "lines"}
      </div>
      <PinnedBox grows={text} className="t-output">
        <pre>{text}</pre>
      </PinnedBox>
    </div>
  );
}

/** The call's head in words: its tool, then what it acted on. */
function ActionHead({
  node,
  followLink,
}: {
  node: CallNode;
  /** The workspace links the intent follows; `undefined` leaves them to
   * the browser (docs/web-client.md). */
  followLink?: FollowLink;
}) {
  const view = useMemo(() => {
    const issued = node.issued.payload;
    const call =
      "Assistant" in issued
        ? assistantView(issued.Assistant).calls.find(
            (c) => c.id === node.callId,
          )
        : undefined;
    return call ? callView(call.name, call.input) : null;
  }, [node]);
  if (view === null) return <span className="t-tool">{node.name}</span>;
  // A multi-line command reads as its first line: the row is one glance.
  const firstLine =
    view.shell !== null && view.bodies[0] !== undefined
      ? `${view.bodies[0].text.split("\n")[0]} …`
      : null;
  const target =
    view.target ??
    firstLine ??
    view.args
      // What it acted on is its string arguments; flags and counts are how.
      ?.flatMap((arg) =>
        typeof arg.value === "string"
          ? [arg.value]
          : Array.isArray(arg.value)
            ? arg.value.filter((item) => typeof item === "string")
            : [],
      )
      .join(" · ") ??
    "";
  // The intent is the row's title, as it is a full call's; what the call
  // was comes under it, smaller.
  return (
    <>
      {view.intent !== null && (
        <span className="t-intent">
          <InlineMarkdown followLink={followLink}>{view.intent}</InlineMarkdown>
        </span>
      )}
      {/* A shell command reads after its prompt, as a full call's does,
          not after the tool's name. */}
      {view.shell !== null ? (
        <span className="t-tool t-prompt">›</span>
      ) : (
        <span className="t-tool">
          {view.server !== null && `${view.server}.`}
          {view.tool}
        </span>
      )}
      <span className="t-target">{target}</span>
    </>
  );
}

function noteOf(node: CallNode): string | null {
  const payload = node.result?.payload;
  if (!payload || !("ToolResult" in payload)) return null;
  const { raw, wire, selection } = payload.ToolResult;
  return resultRender(node.name, raw, wire, selection).note;
}

function Note({
  node,
  followLink,
}: {
  node: CallNode;
  /** The workspace links the triager's note follows; `undefined` leaves
   * them to the browser (docs/web-client.md). */
  followLink?: FollowLink;
}) {
  const note = noteOf(node);
  return note === null ? null : (
    <div className="t-note">
      <InlineMarkdown followLink={followLink}>{note}</InlineMarkdown>
    </div>
  );
}

/** Content held to a fixed height. Only when it actually overflows does it
 * fade out and carry the expand button, centred over the fade. */
function Capped({
  children,
  label,
  short = false,
  onExpand,
}: {
  children: ReactNode;
  label: string;
  /** A few lines rather than a screenful: the thinking preview. */
  short?: boolean;
  onExpand: () => void;
}) {
  const clip = useRef<HTMLDivElement>(null);
  const [overflowing, setOverflowing] = useState(false);
  useEffect(() => {
    const element = clip.current;
    if (!element) return;
    const measure = () =>
      setOverflowing(element.scrollHeight > element.clientHeight + 1);
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    for (const child of element.children) observer.observe(child);
    return () => observer.disconnect();
  }, []);
  return (
    <div
      className={["t-cap", short && "short", overflowing && "overflowing"]
        .filter(Boolean)
        .join(" ")}
    >
      <div ref={clip} className="t-cap-clip">
        {children}
      </div>
      {overflowing && (
        <button className="t-more" onClick={onExpand}>
          {label}
        </button>
      )}
    </div>
  );
}

/** A call at a level. `renderFull` is the current full call block. */
function CallItem({
  node,
  level,
  gated,
  renderFull,
  followLink,
}: {
  node: CallNode;
  level: Level;
  /** Held at the approval gate: rendered whole whatever its level, marked,
   * with the decision inside it (ui/Gate.tsx). */
  gated: boolean;
  renderFull: (node: CallNode) => ReactNode;
  /** The workspace links the row's intent and the result's note follow;
   * `undefined` leaves them to the browser (docs/web-client.md). */
  followLink?: FollowLink;
}) {
  const [open, setOpen] = useState(false);
  if (gated) {
    return (
      <div data-transcript-key={node.key} className="t-entry t-call gated">
        {renderFull(node)}
      </div>
    );
  }
  if (open || level === "full") {
    return (
      <div data-transcript-key={node.key} className="t-entry t-call">
        {renderFull(node)}
      </div>
    );
  }
  if (level === "brief") {
    return (
      <button
        data-transcript-key={node.key}
        className="t-entry t-row"
        onClick={() => setOpen(true)}
      >
        <ActionHead node={node} followLink={followLink} />
        <Note node={node} followLink={followLink} />
      </button>
    );
  }
  // Trimmed: the whole call, its result capped to a few lines under a fade,
  // and the note lifted out from under the fade to below it.
  return (
    <div data-transcript-key={node.key} className="t-entry t-call t-capped">
      <Capped label="Show the whole result" onExpand={() => setOpen(true)}>
        {renderFull(node)}
      </Capped>
      <Note node={node} followLink={followLink} />
    </div>
  );
}

export function TranscriptItems({
  nodes,
  thinking,
  following,
  gatedCall,
  followLink,
  renderLeaf,
  renderFullCall,
}: {
  nodes: TranscriptNode[];
  /** The density switch: whether thinking shows at all. */
  thinking: boolean;
  /** Whether the reader is at the tail. While they are not, each item keeps
   * the level it has. */
  following: boolean;
  /** The workspace links the transcript follows; absent in embedded
   * specimens (docs/web-client.md). */
  followLink?: FollowLink;
  /** The call the approval gate holds, if any. */
  gatedCall: CallId | null;
  renderLeaf: (node: LeafNode) => ReactNode;
  renderFullCall: (node: CallNode) => ReactNode;
}) {
  const items = useMemo(
    () =>
      flatten(nodes).filter(
        (item) => thinking || item.kind !== "leaf" || !isThinking(item.node),
      ),
    [nodes, thinking],
  );
  // The levels of the last render are what a departing reader's page holds.
  // Adjusted during render, so a page with the wrong levels is never drawn.
  const [shown, setShown] = useState(() => ({
    items,
    following,
    levels: levelsFor(items, null),
  }));
  let levels = shown.levels;
  if (shown.items !== items || shown.following !== following) {
    levels = levelsFor(items, following ? null : shown.levels);
    setShown({ items, following, levels });
  }
  return (
    <>
      {items.map((item) => {
        const level = levels.get(item.node.key)!;
        if (item.kind === "call") {
          return (
            <CallItem
              key={item.node.key}
              node={item.node}
              level={level}
              gated={item.node.callId === gatedCall}
              renderFull={renderFullCall}
              followLink={followLink}
            />
          );
        }
        if (item.kind === "summary-preview") {
          return (
            <SummaryPreview
              key={item.node.key}
              node={item.node}
              followLink={followLink}
            />
          );
        }
        const payload = item.node.entry.payload;
        if (isThinking(item.node) && "Assistant" in payload) {
          return (
            <div
              key={item.node.key}
              data-transcript-key={item.node.key}
              className="t-entry"
            >
              <Thinking
                text={joinText(assistantView(payload.Assistant).thinking)}
                followLink={followLink}
                level={level}
              />
            </div>
          );
        }
        return (
          <div key={item.node.key} data-transcript-key={item.node.key}>
            {renderLeaf(item.node)}
          </div>
        );
      })}
    </>
  );
}
