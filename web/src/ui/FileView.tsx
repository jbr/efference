// Current-file context in the shared inspection sidebar (docs/web-client.md).
// The bytes are from disk now, not a historical reconstruction. A selected
// operation anchor and observed changes since viewing are separate highlight
// sources. File refreshes retain the selected anchor.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { apiBase } from "../api/base.ts";
import type { ErrorBody } from "../api/types.ts";
import { useDrawerWidth } from "./inspector/useDrawerWidth.ts";
import "./FileSidebar.css";
import { fetchFile, fileStream, type ChangeStream } from "../api/files.ts";
import {
  locateAnchor,
  type AnchorMatch,
  type DiffAnchor,
} from "../session/editAnchor.ts";
import {
  diffLines,
  NO_CHANGES,
  type LineChanges,
} from "../session/lineDiff.ts";
import type { EditEvent, FileActivity } from "../session/touchedFiles.ts";
import { useFileTree } from "../session/useFileTree.ts";
import { langForPath } from "../render/parse.ts";
import { NumberedCode } from "./Code.tsx";
import { FilePath } from "./FilePath.tsx";
import { FileTreePane } from "./FileTree.tsx";
import { splitFrontmatter } from "./frontmatter.ts";
import { Markdown, type FollowLink } from "./Markdown.tsx";
import {
  linkName,
  resolveLink,
  treeHref,
  type LineTarget,
} from "./fileLinks.ts";

interface Shown {
  text: string;
  changed: LineChanges;
  /** Where the edit that opened (or last landed on) this file is now, if one
   * was named. */
  anchored: AnchorMatch | null;
  /** The line or inclusive range a link's `#L42` fragment named, once checked
   * against the file's length; `null` when there is no target or it is out of
   * range. */
  line: [number, number] | null;
}

/** A route's refusal as the viewer reads it: the error body's code and message. */
type Refusal = Pick<ErrorBody, "code" | "message">;

/** A scroll request. `demanded` distinguishes "you asked for this edit" — which
 * happens whether or not follow is on — from "the file moved under you", which
 * the follow toggle suppresses. */
interface ScrollTo {
  line: number;
  demanded: boolean;
}

/** The bytes last rendered, per path — the diff baseline. Module-scoped
 * rather than component state so "since you last looked" survives closing
 * and reopening the viewer: the reader did look, whether or not the overlay
 * stayed mounted. Client-session-scoped, like everything derived here. */
const lastShown = new Map<string, string>();

/** The refusal, legible against the path — never a blank pane. The endpoint
 * refuses rather than degrades (docs/web-bind.md), so every body that does
 * arrive is whole and there is no truncation state here. */
function refusalText(refusal: Refusal): string {
  switch (refusal.code) {
    case "too_large":
      return "too large to view";
    case "unsupported_content":
      return "not a text file";
    case "not_found":
      return "no such file under the working directory";
    default:
      return "could not read this file";
  }
}

/** What the viewer says about an anchor it could not place confidently. An
 * exact match says nothing: the highlight is the statement. */
function anchorNote(anchored: AnchorMatch): string | null {
  switch (anchored.kind) {
    case "exact":
      return null;
    case "approximate":
      return "position approximate — the file has changed since this edit";
    case "unlocated":
      return "this edit's lines are not in the file any more";
  }
}

/** What the viewer is currently loading and why. One value rather than a path
 * plus a mutable side channel: every reason to show a file — an `open ⤢`, a
 * tree click, follow landing on a new edit — is one of these, and `key` makes
 * "the same file again, for a different call's edit" a distinct request.
 *
 * The load the viewer runs for one of these is unconditional. It carries an
 * anchor to resolve against the bytes, and a `304` would leave nothing to
 * resolve against — while the case it would save (an edit landed, fetch the
 * file) is exactly the case where the body comes back anyway. The stream's
 * conditional refresh answers for the same request too, but only re-reads it;
 * a `304` there leaves the settled bytes in place. */
interface Target {
  path: string;
  anchor: DiffAnchor | null;
  /** The line or range a `#L42` link named, to highlight and scroll to. */
  line: LineTarget | null;
  /** The reader asked for this one — an `open ⤢`, a tree click, or an edit
   * arriving while follow is on. A jump for a demanded target happens whether
   * or not follow is on; the toggle governs the file moving under you. */
  demanded: boolean;
  key: number;
}

export function FileView({
  root,
  path,
  directory,
  openKey,
  openLine,
  openAnchor,
  lastEdit,
  activity,
  closing,
  onSlideOut,
  onClose,
  onBack,
}: {
  /** The working directory's own name, which heads the path. */
  root: string;
  /** The path the viewer was opened on, or `null` for the tree with no file
   * chosen — the `/tree` entry. Following may move off it. */
  path: string | null;
  /** A directory to expand in the tree instead of loading a file. */
  directory?: string;
  /** Bumped by each open request, so re-opening the same path from a
   * different call re-runs its anchor rather than looking like no change. */
  openKey: number;
  /** The line or range a link's `#L42` fragment named, or `null`; applied
   * when the file loads and dropped if it is outside the file. */
  openLine: LineTarget | null;
  /** Where in the file the call that opened this landed, if it was an edit
   * (session/editAnchor.ts). */
  openAnchor: DiffAnchor | null;
  /** The newest committed edit — the follow signal (session/touchedFiles.ts). */
  lastEdit: EditEvent | null;
  /** What the session has touched — the tree's annotations. */
  activity: ReadonlyMap<string, FileActivity>;
  closing: boolean;
  onSlideOut: () => void;
  onClose: () => void;
  onBack?: () => void;
}) {
  const [base] = useState(apiBase);
  const [target, setTarget] = useState<Target | null>(
    path === null
      ? null
      : { path, anchor: openAnchor, line: openLine, demanded: true, key: 0 },
  );
  const current = target?.path ?? null;

  const [shown, setShown] = useState<Shown | null>(null);
  const [refusal, setRefusal] = useState<Refusal | null>(null);
  // Following the agent's edits has no control while what it should mean as a
  // session-level mode is undecided; the machinery stays, held off.
  const [follow] = useState(false);
  // The reader's own mode, remembered across files. A link's target is a
  // second source of source mode, scoped to the open request that named it:
  // it is set when that request settles and cleared when the reader toggles,
  // so an ordinary or stale open does not inherit it while the reader's own
  // choice keeps travelling with them.
  const [readerSource, setReaderSource] = useState(false);
  const [forcedSource, setForcedSource] = useState(false);
  const sourceMode = readerSource || forcedSource;
  const [treeOpen, setTreeOpen] = useState(path === null);

  const etagRef = useRef<string | null>(null);
  const generationRef = useRef(0);
  /** The open request whose bytes have been shown. A load compares identity
   * against this to tell settling a request from refreshing it, rather than
   * reading which fetch happens to return first. */
  const settledRequestRef = useRef<Target | null>(null);
  /** The current request, for the stream's callbacks. That effect is rebuilt on
   * path/anchor/line changes rather than on every request object, so it reads
   * the request here instead of holding a stale one. */
  const liveRequestRef = useRef<Target | null>(target);
  /** The line the next render scrolls to, set when a diff or an anchor lands;
   * whether to honor it is the scroll effect's question, so `load` needs no
   * view of the follow toggle. */
  const scrollTargetRef = useRef<ScrollTo | null>(null);
  const bodyRef = useRef<HTMLDivElement>(null);

  const load = useCallback(
    async (
      /** The open request whose bytes these are. Its identity — not which
       * fetch returns first — decides whether this load settles the request:
       * a refresh that beats the request's own fetch still applies its target,
       * and a later refresh leaves the reader's mode alone. */
      request: Target,
      conditional: boolean,
    ) => {
      const target = request.path;
      const anchor = request.anchor;
      const line = request.line;
      const generation = ++generationRef.current;
      const result = await fetchFile(
        target,
        conditional ? etagRef.current : null,
      ).catch((error: unknown) => ({
        kind: "refused" as const,
        code: "internal" as const,
        message: String(error),
      }));
      // A newer load (a path switch, a faster poll) supersedes this one.
      if (generation !== generationRef.current) return;
      if (result.kind === "unchanged") return;
      if (result.kind === "refused") {
        // Drop the validator: a file restored with its old mtime (a `mv` back)
        // would otherwise revalidate 304 against the refusal screen forever.
        etagRef.current = null;
        setRefusal(result);
        setShown(null);
        return;
      }
      etagRef.current = result.etag;
      const baselineKey = `${base}\n${target}`;
      const prev = lastShown.get(baselineKey);
      const changed =
        prev === undefined ? NO_CHANGES : diffLines(prev, result.text);
      lastShown.set(baselineKey, result.text);

      // The edit's own anchor, resolved against the bytes that just arrived.
      // It outranks the since-you-last-looked diff as a scroll target: the
      // reader asked for this edit, and on a first open the diff has nothing
      // to say.
      const anchored =
        anchor === null ? null : locateAnchor(anchor, result.text);

      // A link's target is usable only if both ends are inside the file; an
      // out-of-range or stale fragment opens the file with no target.
      // Count lines the way a reader does: a final newline ends the last line
      // rather than starting an empty one, so `#L42` on a 41-line file is out
      // of range even though the split has a 42nd element.
      const lineCount =
        result.text === ""
          ? 0
          : result.text.split("\n").length -
            (result.text.endsWith("\n") ? 1 : 0);
      const targetLine =
        line !== null && line.end <= lineCount
          ? ([line.start, line.end] as [number, number])
          : null;

      // The first bytes shown for this request settle it, whichever fetch
      // carried them: a stream open or poke that answers before the request's
      // own fetch is still the request's bytes, so its source mode and demanded
      // scroll apply. A later refresh of the same request only updates the
      // bytes; the reader's mode stays as they left it.
      const settles = settledRequestRef.current !== request;
      if (settles) settledRequestRef.current = request;
      if (settles) {
        setForcedSource(
          targetLine !== null && langForPath(target) === "markdown",
        );
      }
      const demanded = settles ? request.demanded : false;

      setRefusal(null);
      setShown({ text: result.text, changed, anchored, line: targetLine });
      if (targetLine !== null) {
        scrollTargetRef.current = { line: targetLine[0], demanded };
      } else if (anchored !== null && anchored.kind !== "unlocated") {
        scrollTargetRef.current = { line: anchored.line, demanded };
      } else if (changed.changed.length > 0 || changed.removedAt.length > 0) {
        scrollTargetRef.current = {
          line: changed.changed[0]?.[0] ?? changed.removedAt[0] + 1,
          demanded: false,
        };
      }
    },
    [base],
  );

  // Every reason to show a file runs through one target, and always
  // unconditionally: the anchor needs bytes to resolve against, which a 304
  // would not carry.
  const [displayedTarget, setDisplayedTarget] = useState(target);
  if (displayedTarget !== target) {
    setDisplayedTarget(target);
    setShown(null);
    setRefusal(null);
    // A forced source mode belongs to the request that named a target line;
    // the next request starts from the reader's own mode until it settles.
    setForcedSource(false);
  }

  useEffect(() => {
    // The stream callbacks run after this effect and read the request here,
    // so a callback for a same-path request with a fresh key answers for the
    // request that is actually current.
    liveRequestRef.current = target;
    if (target === null) return;
    etagRef.current = null;
    void load(target, false);
  }, [target, load]);

  // The change stream (docs/web-bind.md): pokes for the open path, held only
  // while the tab is visible — the poll's `document.hidden` check, become
  // closing the stream. Its open re-fetches conditionally, which covers what a
  // hidden interval or a dropped connection missed (the reader reconnects on
  // its own, and each reconnect is another open); a poke's answer is the same
  // conditional GET. Keep the selected anchor: external changes may move or
  // remove it.
  useEffect(() => {
    if (current === null) return;
    let stream: ChangeStream | null = null;
    const answer = () => {
      const request = liveRequestRef.current;
      if (request !== null) void load(request, true);
    };
    const open = () => {
      stream = fileStream(current, { onOpen: answer, onChange: answer });
    };
    const visibility = () => {
      if (document.hidden) {
        stream?.close();
        stream = null;
      } else if (stream === null) {
        open();
      }
    };
    if (!document.hidden) open();
    document.addEventListener("visibilitychange", visibility);
    return () => {
      stream?.close();
      document.removeEventListener("visibilitychange", visibility);
    };
  }, [current, target?.anchor, target?.line, load]);

  // A fresh open request — a call's `open ⤢`, or the inspector's. The key
  // changes per request, so a second call's `open ⤢` on the file already shown
  // still re-runs with *its* anchor. Adjusted during render, the sanctioned
  // shape (App.tsx does the same for the drawers' `shown`).
  const [seenOpen, setSeenOpen] = useState(openKey);
  if (openKey !== seenOpen) {
    setSeenOpen(openKey);
    setTarget(
      path === null
        ? null
        : {
            path,
            anchor: openAnchor,
            line: openLine,
            demanded: true,
            key: openKey,
          },
    );
    setTreeOpen(path === null);
  }

  // Following the agent: a landed edit on the open path re-reads it now rather
  // than at the next poke; one elsewhere switches the view — unless following
  // is off, which suppresses the switch while the live reload keeps working.
  // Either way the edit's own anchor is what the next load points at: the edit
  // that just landed *is* the newest change, so its inserted lines are in the
  // bytes about to arrive and the match is exact. Seeding `seenSeq` with the
  // mount-time edit is what makes edits from before the view opened not news:
  // highlights mean "since you last looked", and before the view opened,
  // nobody looked.
  const [seenSeq, setSeenSeq] = useState<number | null>(lastEdit?.seq ?? null);
  if (lastEdit !== null && lastEdit.seq !== seenSeq) {
    setSeenSeq(lastEdit.seq);
    if (follow) {
      setTarget({
        path: lastEdit.path,
        anchor: lastEdit.anchor,
        line: null,
        // Follow off means the file may still reload under you, but nothing
        // moves the viewport.
        demanded: follow,
        key: lastEdit.seq,
      });
    }
  }

  // Scroll to the target once it is on screen. A demanded jump — an edit the
  // reader clicked, or the one follow just switched to — happens regardless of
  // the follow toggle; the toggle only governs the file moving under you. A
  // line target always opens in source view, where every line carries
  // `data-line`; a change highlight in rendered markdown stamps a block.
  useEffect(() => {
    const scroll = scrollTargetRef.current;
    if (scroll === null || shown === null) return;
    scrollTargetRef.current = null;
    if (!follow && !scroll.demanded) return;
    const anchor =
      bodyRef.current?.querySelector(`[data-line="${scroll.line}"]`) ??
      bodyRef.current?.querySelector("[data-changed]");
    const body = bodyRef.current;
    if (anchor && body) {
      const rect = anchor.getBoundingClientRect();
      body.scrollTop +=
        rect.top -
        body.getBoundingClientRect().top -
        body.clientHeight / 2 +
        rect.height / 2;
    }
  }, [shown, sourceMode, follow]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose]);

  const { width, grip } = useDrawerWidth();
  const tree = useFileTree();
  const { reveal } = tree;
  useEffect(() => {
    if (directory !== undefined) reveal(directory, true);
  }, [directory, openKey, reveal]);
  const lang = useMemo(() => langForPath(current ?? ""), [current]);
  const isMarkdown = lang === "markdown";

  const lines = useMemo<[number, string][] | null>(
    () =>
      shown === null
        ? null
        : shown.text.split("\n").map((line, i) => [i + 1, line]),
    [shown],
  );
  const lineClass = useMemo(() => {
    if (shown === null) return undefined;
    const changed = new Set<number>();
    const ranges =
      shown.anchored !== null
        ? shown.anchored.kind === "exact"
          ? shown.anchored.changed
          : []
        : shown.changed.changed;
    for (const [a, b] of ranges) {
      for (let n = a; n <= b; n++) changed.add(n);
    }
    // A pure deletion has no line to tint; the deletion point is drawn on the line
    // after it.
    const deletionPoints = new Set(
      shown.anchored !== null ? [] : shown.changed.removedAt.map((n) => n + 1),
    );
    // A link's line or range is a shift target, not a change: it keeps its own
    // tint and can sit on a line that also reads as changed.
    const targeted = new Set<number>();
    if (shown.line !== null) {
      for (let n = shown.line[0]; n <= shown.line[1]; n++) targeted.add(n);
    }
    return (n: number) => {
      const classes: string[] = [];
      if (changed.has(n)) classes.push("changed");
      else if (deletionPoints.has(n)) classes.push("removed-before");
      if (targeted.has(n)) classes.push("target");
      return classes.length === 0 ? undefined : classes.join(" ");
    };
  }, [shown]);

  const note = shown?.anchored == null ? null : anchorNote(shown.anchored);
  // The tree and the file share the sidebar, one at a time (FileSidebar.css),
  // so choosing a file is also leaving the tree.
  const onOpenFromTree = useCallback(
    (chosen: string, line: LineTarget | null = null) => {
      setTreeOpen(false);
      setTarget((prev) => ({
        path: chosen,
        anchor: null,
        line,
        demanded: true,
        key: (prev?.key ?? 0) + 1,
      }));
    },
    [],
  );

  /** The tree, opened down to `dir` — the path's directory segments and a
   * relative link to a directory both land here. */
  const showTree = useCallback(
    (dir: string) => {
      reveal(dir, true);
      setTreeOpen(true);
    },
    [reveal],
  );
  // A relative link in a rendered file opens its target here: a file in the
  // viewer, a directory in the tree (ui/fileLinks.ts). The anchor carries the
  // tree route as its href, so a modified click, a middle click, copy-link and
  // the context menu name the target too.
  const followLink = useCallback<FollowLink>(
    (href) => {
      if (current === null) return null;
      const link = resolveLink(current, href);
      if (link === null) return null;
      return {
        href: treeHref(apiBase(), link.path, link.dir, link.line),
        names: linkName(link.path, link.dir),
        follow: () =>
          link.dir ? showTree(link.path) : onOpenFromTree(link.path, link.line),
      };
    },
    [current, onOpenFromTree, showTree],
  );
  // A metadata block renders as fields above the prose rather than as the rule
  // and setext heading markdown would make of it.
  const rendered = useMemo(
    () => (shown === null ? null : splitFrontmatter(shown.text)),
    [shown],
  );

  return (
    <div
      className={
        closing
          ? "inspector file-view file-sidebar closing"
          : "inspector file-view file-sidebar"
      }
      style={{ width }}
      onTransitionEnd={(e) => {
        if (
          closing &&
          e.target === e.currentTarget &&
          e.propertyName === "transform"
        )
          onSlideOut();
      }}
    >
      <div className="inspector-grip" {...grip} />
      <div className="file-view-head">
        {onBack && (
          <button className="linkish" onClick={onBack}>
            ← Operation
          </button>
        )}
        <FilePath
          root={root}
          path={treeOpen ? null : current}
          onDir={showTree}
        />
        {!treeOpen && isMarkdown && (
          <button
            className="linkish"
            onClick={() => {
              // The reader's choice becomes the persistent mode and replaces
              // the forced one; a later refresh leaves it alone.
              setReaderSource(!sourceMode);
              setForcedSource(false);
            }}
          >
            {sourceMode ? "rendered" : "source"}
          </button>
        )}
        <button className="linkish" aria-label="Close files" onClick={onClose}>
          ✕
        </button>
      </div>
      <div className="file-view-split">
        {treeOpen && (
          <FileTreePane
            tree={tree}
            activity={activity}
            current={current}
            onOpen={onOpenFromTree}
          />
        )}
        <div className="file-view-body" ref={bodyRef}>
          <div className="file-view-col">
            {current !== null && shown === null && refusal === null && (
              <p role="status" className="dim">
                Loading…
              </p>
            )}
            {refusal !== null && (
              <div className="file-refusal">
                <div className="file-refusal-what">{refusalText(refusal)}</div>
                <div className="dim">{refusal.message}</div>
              </div>
            )}
            {note !== null && <div className="anchor-note dim">{note}</div>}
            {shown !== null &&
              lines !== null &&
              rendered !== null &&
              (isMarkdown && !sourceMode ? (
                <>
                  {rendered.fields !== null && (
                    <dl className="file-fields">
                      {rendered.fields.map(([key, value], i) => (
                        <div key={i}>
                          {key !== "" && <dt>{key}</dt>}
                          <dd>{value}</dd>
                        </div>
                      ))}
                    </dl>
                  )}
                  <Markdown
                    followLink={followLink}
                    unfollowedBlank
                    changedLines={
                      shown.anchored !== null
                        ? shown.anchored.kind === "exact"
                          ? shown.anchored.changed
                          : []
                        : shown.changed.changed
                    }
                  >
                    {rendered.body}
                  </Markdown>
                </>
              ) : (
                <NumberedCode lines={lines} lang={lang} lineClass={lineClass} />
              ))}
          </div>
        </div>
      </div>
    </div>
  );
}
