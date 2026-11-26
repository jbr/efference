// @vitest-environment jsdom
// The send-to-transcript path for a session reference (docs/web-client.md):
// chosen from completion, submitted as a structured document, echoed while
// queued, and rendered as a clickable chip with exactly one `@` once committed.

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { discoverAgents } from "../api/discovery.ts";
import type { LogEntry } from "../api/entry.ts";
import type { Arrival, UserContent } from "../api/types.ts";
import {
  emptySession,
  emptyStreaming,
  pushPendingTurn,
  type PendingTurn,
} from "../session/store.ts";
import { buildTree } from "../session/tree.ts";
import {
  editorOf,
  installStorage,
  mount,
  setEditorText,
  submitForm,
} from "./composerTestKit.tsx";
import { Transcript } from "./Transcript.tsx";

vi.mock("../api/discovery.ts", () => ({
  discoverPaths: vi.fn(),
  discoverAgents: vi.fn(),
}));

vi.hoisted(() => {
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  });
  Object.defineProperty(window, "scrollTo", { value: () => {} });
  Object.defineProperty(window, "matchMedia", {
    value: () => ({
      matches: false,
      addEventListener: () => {},
      removeEventListener: () => {},
    }),
  });
});

const cleanups: (() => void)[] = [];
beforeEach(() => {
  installStorage();
  vi.mocked(discoverAgents).mockImplementation(async (_base, prefix) => ({
    prefix,
    truncated: false,
    agents: [
      { id: "solid-field", title: "An agent", status: "idle", processes: 0 },
    ],
  }));
});
afterEach(() => {
  cleanups.splice(0).forEach((close) => close());
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

type Submit = (
  text: string,
  attachments: Arrival[],
  document?: UserContent | null,
) => Promise<void>;

async function settle() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 140));
  });
}

function type(host: HTMLElement, text: string) {
  setEditorText(host, text);
  act(() => editorOf(host).chain().focus("end").run());
  act(() => host.querySelector<HTMLElement>(".composer-editor")!.focus());
}

function renderTranscript({
  entries = [],
  pending = [],
}: {
  entries?: LogEntry[];
  pending?: PendingTurn[];
}): HTMLElement {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  cleanups.push(() =>
    act(() => {
      root.unmount();
      host.remove();
    }),
  );
  act(() =>
    root.render(
      <Transcript
        nodes={buildTree(entries)}
        streaming={emptyStreaming}
        pending={pending}
        ask={null}
        gatedCall={null}
        artifactEnabled={false}
        onGateSlot={() => {}}
        onRecall={() => {}}
        onInspect={() => {}}
        onOpenFile={() => {}}
      />,
    ),
  );
  return host;
}

test("a session chosen from completion stays one clickable @session chip after sending", async () => {
  const send = vi.fn<Submit>(() => Promise.resolve());
  const view = mount(send, { keyed: false });
  cleanups.push(view.close);
  view.render("sent-reference");

  type(view.host, "look at @so");
  await settle();
  const row = view.host.querySelector<HTMLElement>('[role="option"]')!;
  expect(row.querySelector(".reference-completion-label")?.textContent).toBe(
    "@solid-field",
  );
  expect(row.querySelector(".reference-kind")).toBeNull();
  expect(row.textContent?.match(/@/g)).toHaveLength(1);

  await act(async () => row.click());
  await submitForm(view.host);
  const submitted = send.mock.calls[0]![2]!;
  expect(Object.values(submitted.references)[0]).toEqual({
    label: "solid-field",
    target: { type: "agent", session: "solid-field" },
  });

  // While queued, the echo renders the submitted document rather than the flat
  // readable text: the same chip, the same single @.
  const queued = pushPendingTurn(
    emptySession,
    "sub-1",
    "@solid-field",
    [],
    submitted,
  );
  const pendingHost = renderTranscript({ pending: queued.pendingTurns });
  expect(pendingHost.textContent).toContain(
    "Queued · the agent reads it at its next step",
  );
  const pendingChip = pendingHost.querySelector("a.reference-chip")!;
  expect(pendingChip.getAttribute("href")).toBe("/sessions/solid-field/");
  expect(pendingChip.textContent).toBe("@solid-field");
  expect(pendingChip.querySelector(".reference-kind")).toBeNull();

  // The committed User entry carries the document the host validated, and the
  // transcript draws the same anchor.
  const committed: LogEntry = {
    seq: 1,
    turn: 1,
    at: 0,
    payload: { User: [{ Document: submitted }] },
  };
  const committedHost = renderTranscript({ entries: [committed] });
  const committedChip = committedHost.querySelector("a.reference-chip")!;
  expect(committedChip.getAttribute("href")).toBe("/sessions/solid-field/");
  expect(committedChip.textContent).toBe("@solid-field");
  expect(committedHost.innerHTML).not.toContain("@@");
});
