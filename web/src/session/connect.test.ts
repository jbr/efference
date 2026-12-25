import { afterEach, expect, it, vi } from "vitest";
import { bearer } from "../api/bearer.ts";
import { VISIBLE_STALE_MS } from "../api/sse.ts";
import { connect } from "./connect.ts";
import { Store } from "./store.ts";
import { buildTree } from "./tree.ts";

const base = "/sessions/test";
const connectors: ReturnType<typeof connect>[] = [];
afterEach(async () => {
  connectors.splice(0).forEach((connector) => connector.close());
  vi.unstubAllGlobals();
  await bearer.clear();
});

function start(...responses: Response[]) {
  const fetch = vi.fn();
  for (const response of responses) fetch.mockResolvedValueOnce(response);
  vi.stubGlobal("fetch", fetch);
  const store = new Store((flush) => flush());
  connectors.push(connect(store, undefined, base));
  return { store, fetch };
}

const failed = (status: number) =>
  Response.json(
    {
      code:
        status === 404
          ? "not_found"
          : status === 401
            ? "unauthorized"
            : "internal",
      message: "test failure",
    },
    { status },
  );

// A 404 is about the session, not the credential: nothing is behind it to
// reconnect to, and the held bearer stays.
it("parks catch-up on HTTP 404 without opening a stream", async () => {
  await bearer.store("held");
  const { store, fetch } = start(failed(404));
  await vi.waitFor(() => expect(store.snapshot().connection).toBe("missing"));
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(fetch).toHaveBeenCalledWith(
    `${base}/v1/log?tail=80`,
    expect.anything(),
  );
  expect(bearer.held()).toBe("held");
});

it("parks when the events request returns HTTP 404", async () => {
  await bearer.store("held");
  const { store, fetch } = start(Response.json([]), failed(404));
  await vi.waitFor(() => expect(store.snapshot().connection).toBe("missing"));
  expect(fetch).toHaveBeenCalledTimes(2);
  expect(bearer.held()).toBe("held");
});

// A 401 is dropped where it is refused (`apiFetch`) and the app closes the
// connection (ui/App.tsx); until then it is retried like any other refusal.
it.each([401, 403, 500])(
  "keeps HTTP %s recoverable rather than declaring absence",
  async (status) => {
    const { store } = start(failed(status), failed(status));
    await vi.waitFor(() =>
      expect(store.snapshot().connection).toBe("reconnecting"),
    );
  },
);

it("reads the tail again after a 401 for a bearer since replaced, carrying the new one", async () => {
  vi.stubGlobal("location", new URL("http://localhost:7777/"));
  await bearer.store("old");
  let refuse!: (response: Response) => void;
  const fetch = vi
    .fn()
    .mockReturnValueOnce(
      new Promise<Response>((resolve) => {
        refuse = resolve;
      }),
    )
    .mockResolvedValueOnce(Response.json([]))
    .mockResolvedValueOnce(new Response(new ReadableStream()));
  vi.stubGlobal("fetch", fetch);
  const store = new Store((flush) => flush());
  connectors.push(connect(store, undefined, base));

  // A sign-in lands while the catch-up read is out; its refusal comes after.
  await bearer.store("new");
  refuse(failed(401));

  await vi.waitFor(() => expect(store.snapshot().connection).toBe("live"));
  expect(bearer.held()).toBe("new");
  const sent = (call: number) =>
    new Headers((fetch.mock.calls[call][1] as RequestInit).headers).get(
      "authorization",
    );
  expect(sent(0)).toBe("Bearer old");
  expect(sent(1)).toBe("Bearer new");
  expect(fetch.mock.calls[1][0]).toBe(fetch.mock.calls[0][0]);
});

it("keeps network failure recoverable", async () => {
  vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new TypeError("offline")));
  const store = new Store((flush) => flush());
  connectors.push(connect(store, undefined, base));
  await vi.waitFor(() =>
    expect(store.snapshot().connection).toBe("reconnecting"),
  );
});

it("detects external archive when the live stream ends and reconnect is missing", async () => {
  vi.useFakeTimers();
  let end!: () => void;
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      end = () => controller.close();
    },
  });
  const { store, fetch } = start(
    Response.json([]),
    new Response(body),
    failed(404),
  );
  try {
    await vi.advanceTimersByTimeAsync(0);
    expect(store.snapshot().connection).toBe("live");
    end();
    await vi.advanceTimersByTimeAsync(0);
    expect(store.snapshot().connection).toBe("reconnecting");
    await vi.advanceTimersByTimeAsync(1000);
    expect(store.snapshot().connection).toBe("missing");
    await vi.advanceTimersByTimeAsync(30000);
    expect(fetch).toHaveBeenCalledTimes(3);
  } finally {
    vi.useRealTimers();
  }
});

it("retains a fetched tail and opens its stream when a boundary reference is missing", async () => {
  const entry = {
    seq: 50,
    turn: 1,
    at: 0,
    payload: {
      ToolResult: {
        call_id: "absent",
        raw: { content: "ok", is_error: false },
        wire: "Raw",
      },
    },
  };
  const { store, fetch } = start(
    Response.json([entry]),
    failed(404),
    new Response(new ReadableStream()),
  );
  await vi.waitFor(() => expect(store.snapshot().connection).toBe("live"));
  expect(store.snapshot().lastSeq).toBe(50);
  expect(store.snapshot().entries).toEqual([entry]);
  expect(fetch).toHaveBeenLastCalledWith(
    `${base}/v1/events?since=51`,
    expect.anything(),
  );
});

// The scenario the notification-tap report describes, without an iPhone: a live
// stream, the app put away with nothing read while it is gone, a question asked
// in the meantime, and the app raised again. Raising is a focus event after the
// old stream has gone stale, or the notification tap's message — either while
// the stream still looks fresh or after the socket has died and the reader is
// waiting out its first backoff. Each route reconnects at once, replays the
// `Assistant` entry that put the question and folds the `ask` state topic, so
// the question is present without the 35 s read deadline. The dropped-stream
// row advances no timer before the tap, so its replay can only have come from
// the tap.
it.each([
  ["focus", "stale"],
  ["notification-open", "stale"],
  ["notification-open", "dropped"],
])(
  "delivers a question posed while away (%s, %s socket)",
  async (wake, socket) => {
    vi.useFakeTimers();
    const encoder = new TextEncoder();
    // The page: one event target serving as document (visibility,
    // `visibilitychange`) and window (`focus`, `pageshow`).
    const page = Object.assign(new EventTarget(), {
      visibilityState: "visible" as "visible" | "hidden",
    });
    vi.stubGlobal("document", page);
    vi.stubGlobal("window", page);

    const assistant = {
      seq: 2,
      turn: 1,
      at: 0,
      payload: {
        Assistant: {
          output: {
            Messages: [
              {
                ToolUse: {
                  id: "toolu_ask",
                  name: "ask",
                  input: { question: "Ready to continue?" },
                },
              },
            ],
          },
        },
      },
    };
    const ask = {
      call_id: "toolu_ask",
      n: 1,
      of: 1,
      question: "Ready to continue?",
      recalled: [],
    };
    const replay =
      `data: ${JSON.stringify({ class: "log", kind: "assistant", seq: 2, data: assistant })}\n\n` +
      `data: ${JSON.stringify({ class: "state", kind: "ask", data: ask })}\n\n`;

    // A response body that stays open, errors when its request's signal aborts
    // (as a real fetch body does when the reader drops a dead attempt), and can
    // also be failed on demand — the way a suspended phone's socket dies
    // without the page hearing an abort.
    const open = (
      signal: AbortSignal | null | undefined,
      chunks: string[] = [],
    ) => {
      let controller!: ReadableStreamDefaultController<Uint8Array>;
      const body = new ReadableStream<Uint8Array>({
        start(c) {
          controller = c;
          for (const chunk of chunks) c.enqueue(encoder.encode(chunk));
        },
      });
      signal?.addEventListener("abort", () => {
        try {
          controller.error(new DOMException("aborted", "AbortError"));
        } catch {
          // Already errored; there is nothing left to abort.
        }
      });
      return {
        response: new Response(body, { status: 200 }),
        drop: () => controller.error(new TypeError("network lost")),
      };
    };

    let call = 0;
    let live: ReturnType<typeof open> | undefined;
    const fetch = vi.fn((_url: string, init: RequestInit) => {
      call += 1;
      if (call === 1) return Promise.resolve(Response.json([]));
      const body = open(init.signal, call === 2 ? [] : [replay]);
      if (call === 2) live = body;
      return Promise.resolve(body.response);
    });
    const worker = new EventTarget();
    vi.stubGlobal("navigator", { serviceWorker: worker });
    vi.stubGlobal("location", { pathname: base });
    vi.stubGlobal("fetch", fetch);
    const store = new Store((flush) => flush());
    connectors.push(connect(store, undefined, base));
    const notify = (path: string) =>
      worker.dispatchEvent(
        new MessageEvent("message", {
          data: { kind: "notification-open", path },
        }),
      );

    try {
      await vi.advanceTimersByTimeAsync(0);
      expect(store.snapshot().connection).toBe("live");

      if (wake === "focus") {
        // Return without visibilitychange after the old stream has gone stale.
        page.visibilityState = "hidden";
        await vi.advanceTimersByTimeAsync(VISIBLE_STALE_MS + 1);
        page.visibilityState = "visible";
        page.dispatchEvent(new Event("focus"));
      } else if (socket === "dropped") {
        // The phone is away and the socket dies; the reader reaches its first
        // backoff. No timer advances before the tap, so the replay that follows
        // can only have come from the tap.
        page.visibilityState = "hidden";
        live?.drop();
        await vi.advanceTimersByTimeAsync(0);
        expect(store.snapshot().connection).toBe("reconnecting");
        notify(base);
      } else {
        // The old connection looks fresh. A normal focus and a message for a
        // different session must leave it alone; this notification must not.
        page.dispatchEvent(new Event("focus"));
        notify("/sessions/other");
        await vi.advanceTimersByTimeAsync(0);
        expect(fetch).toHaveBeenCalledTimes(2);
        notify(base);
      }
      await vi.advanceTimersByTimeAsync(0);
      await vi.advanceTimersByTimeAsync(0);

      const snapshot = store.snapshot();
      expect(fetch).toHaveBeenCalledTimes(3);
      expect(snapshot.connection).toBe("live");
      expect(snapshot.topics.ask).toEqual(ask);
      expect(
        buildTree(snapshot.entries).flatMap((node) =>
          node.kind === "leaf" && node.ask !== undefined
            ? [node.ask.question]
            : [],
        ),
      ).toEqual(["Ready to continue?"]);
    } finally {
      vi.useRealTimers();
    }
  },
);

it("stops at a failed start instead of reconnecting to it", async () => {
  vi.useFakeTimers();
  const frame = {
    class: "state",
    kind: "starting",
    data: {
      id: "test",
      cwd: "/work",
      since: 1,
      resume: false,
      stage: "environment",
      authorizing: null,
      failure: { reason: "env: the hook exited 7", at: 2, withdrawn: [] },
    },
  };
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(
        new TextEncoder().encode(`data: ${JSON.stringify(frame)}\n\n`),
      );
      controller.close();
    },
  });
  const starting = Response.json(
    { code: "starting", message: 'session "test" is starting' },
    { status: 409 },
  );
  const { store, fetch } = start(starting, new Response(body));
  try {
    await vi.advanceTimersByTimeAsync(0);
    expect(store.snapshot().connection).toBe("ended");
    expect(store.snapshot().topics.starting?.failure?.reason).toBe(
      "env: the hook exited 7",
    );
    await vi.advanceTimersByTimeAsync(30000);
    expect(fetch).toHaveBeenCalledTimes(2);
  } finally {
    vi.useRealTimers();
  }
});
