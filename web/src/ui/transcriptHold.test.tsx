// @vitest-environment jsdom
// Levels hold while the reader is away from the tail (docs/web-client.md, "Detail
// by recency"): the session's transcript under its real follow-tail listeners,
// with a scripted window geometry.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { LogEntry } from "../api/entry.ts";
import { messagesAssistant } from "../session/assistant.ts";
import { emptyStreaming } from "../session/store.ts";
import { buildTree } from "../session/tree.ts";
import { resumeTail, tailFollowing } from "./followTail.ts";
import { Transcript } from "./Transcript.tsx";
import { ANCIENT, RECENT } from "./transcriptLevels.ts";

vi.hoisted(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  Object.defineProperty(window, "matchMedia", {
    value: () => ({
      matches: false,
      addEventListener: () => {},
      removeEventListener: () => {},
    }),
  });
});

const HEIGHT = 5000;
const VIEW = 800;
let y = 0;
let frames: FrameRequestCallback[] = [];
let host: HTMLElement;
let root: Root;

const scroll = (next: number) => {
  y = next;
  window.dispatchEvent(new Event("scroll"));
};
const flush = () => {
  const due = frames;
  frames = [];
  for (const frame of due) frame(0);
};

beforeEach(() => {
  y = 0;
  frames = [];
  Object.defineProperty(window, "innerHeight", {
    configurable: true,
    value: VIEW,
  });
  Object.defineProperty(window, "scrollY", {
    configurable: true,
    get: () => y,
  });
  Object.defineProperty(document.documentElement, "scrollHeight", {
    configurable: true,
    get: () => HEIGHT,
  });
  vi.stubGlobal("requestAnimationFrame", (frame: FrameRequestCallback) =>
    frames.push(frame),
  );
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  vi.spyOn(window, "scrollTo").mockImplementation((options) => {
    const top = (options as ScrollToOptions).top ?? 0;
    const next = Math.max(0, Math.min(top, HEIGHT - VIEW));
    if (next !== y) scroll(next);
  });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(
    () => null,
  );
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const entry = (seq: number, payload: LogEntry["payload"]): LogEntry => ({
  seq,
  turn: 1,
  at: 1754300000000,
  payload,
});

const issued = (n: number): LogEntry =>
  entry(n * 2, {
    Assistant: messagesAssistant(
      [],
      [],
      [{ id: `c${n}`, name: "read", input: { path: `f${n}` } }],
    ),
  });
const answered = (n: number): LogEntry =>
  entry(n * 2 + 1, {
    ToolResult: {
      call_id: `c${n}`,
      raw: { content: `body ${n}`, is_error: false },
      wire: "Raw",
    },
  });

/** Finished calls `from` up to and not including `to`. */
const calls = (from: number, to: number): LogEntry[] =>
  Array.from({ length: to - from }, (_, i) => [
    issued(from + i),
    answered(from + i),
  ]).flat();

function show(entries: LogEntry[], session = "a") {
  act(() =>
    root.render(
      <Transcript
        key={session}
        nodes={buildTree(entries)}
        streaming={emptyStreaming}
        pending={[]}
        ask={null}
        gatedCall={null}
        onGateSlot={() => {}}
        onRecall={() => {}}
        onInspect={() => {}}
        onOpenFile={() => {}}
      />,
    ),
  );
  act(flush);
}

/** Each call's level as the page shows it, by call id. */
function levels(): Record<string, string> {
  return Object.fromEntries(
    [...host.querySelectorAll<HTMLElement>("[data-transcript-key]")].map(
      (item) => [
        item.dataset.transcriptKey,
        item.classList.contains("t-row")
          ? "brief"
          : item.classList.contains("t-capped")
            ? "trimmed"
            : "full",
      ],
    ),
  );
}

/** The levels of `count` finished calls, numbered from `from`, at the tail. */
const byRecency = (count: number, from = 0): Record<string, string> =>
  Object.fromEntries(
    Array.from({ length: count }, (_, i) => {
      const fromEnd = count - 1 - i;
      return [
        `c${from + i}`,
        fromEnd < RECENT ? "full" : fromEnd < ANCIENT ? "trimmed" : "brief",
      ];
    }),
  );

function scrollUp() {
  act(() => {
    window.dispatchEvent(new WheelEvent("wheel", { deltaY: -100 }));
    scroll(1000);
    flush();
  });
  expect(tailFollowing()).toBe(false);
}

function scrollToBottom() {
  act(() => {
    scroll(HEIGHT - VIEW);
    flush();
  });
  expect(tailFollowing()).toBe(true);
}

test("items keep their levels while the reader is scrolled up, and fold on return", () => {
  show(calls(0, 30));
  expect(levels()).toEqual(byRecency(30));

  scrollUp();
  const reading = levels();
  expect(reading).toEqual(byRecency(30));
  // One at a time, as a running session commits them.
  for (let end = 31; end <= 40; end++) show(calls(0, end));
  expect(levels()).toMatchObject(reading);

  scrollToBottom();
  expect(levels()).toEqual(byRecency(40));
});

test("following the tail folds as items arrive", () => {
  show(calls(0, 30));
  show(calls(0, 34));
  expect(levels()).toEqual(byRecency(34));
});

test("an item that arrives while the reader is away keeps the level it came with", () => {
  show(calls(0, 10));
  scrollUp();
  show(calls(0, 11));
  expect(levels()).toMatchObject({ c10: "full" });
  show(calls(0, 40));
  expect(levels()).toMatchObject({ c10: "full" });

  act(() => {
    resumeTail();
    flush();
  });
  expect(levels()).toEqual(byRecency(40));
});

test("a call that was running stays whole when its result lands under a reader", () => {
  // The first call runs on while later ones finish, so only its being
  // unfinished keeps it whole.
  const running = [issued(0), ...calls(1, 30)];
  show(running);
  expect(levels()).toMatchObject({ c0: "full", c1: "brief" });
  scrollUp();
  show([...running, { ...answered(0), seq: 100 }]);
  expect(host.textContent).toContain("body 0");
  expect(levels()).toMatchObject({ c0: "full", c1: "brief" });

  scrollToBottom();
  expect(levels()).toMatchObject({ c0: "brief" });
});

test("an earlier page read in while scrolled up arrives folded and moves nothing below it", () => {
  show(calls(20, 50));
  scrollUp();
  const reading = levels();
  show(calls(0, 50));
  expect(levels()).toEqual({ ...byRecency(50), ...reading });
  expect(levels()).toMatchObject({ c0: "brief", c19: "brief" });
});

test("another session opened from a scrolled-up one starts at its own tail", () => {
  show(calls(0, 30));
  scrollUp();
  show(calls(0, 34));
  show(calls(100, 130), "b");
  expect(tailFollowing()).toBe(true);
  expect(levels()).toEqual(byRecency(30, 100));
  show(calls(100, 135), "b");
  expect(levels()).toEqual(byRecency(35, 100));
});
