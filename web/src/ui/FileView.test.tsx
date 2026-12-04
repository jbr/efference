// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, test, vi } from "vitest";
import { FileView } from "./FileView.tsx";
import {
  fetchFile,
  fileStream,
  type ChangeStream,
  type ChangeStreamCallbacks,
} from "../api/files.ts";
vi.mock("../api/files.ts", () => ({ fetchFile: vi.fn(), fileStream: vi.fn() }));
vi.mock("../session/useFileTree.ts", () => ({ useFileTree: () => ({}) }));
vi.mock("./FileTree.tsx", () => ({ FileTreePane: () => null }));
vi.mock("./Markdown.tsx", () => ({
  Markdown: ({ children }: { children: string }) => <pre>{children}</pre>,
}));
vi.mock("./Code.tsx", () => ({
  NumberedCode: ({
    lines,
    lineClass,
  }: {
    lines: [number, string][];
    lineClass?: (n: number) => string | undefined;
  }) => (
    <pre>
      {lines.map(([n, text]) => (
        <div key={n} data-line={n} className={lineClass?.(n)}>
          {text}
        </div>
      ))}
    </pre>
  ),
}));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
afterEach(() => {
  vi.resetAllMocks();
  vi.unstubAllGlobals();
  // jsdom's `hidden` is a getter on the prototype; drop a test's override.
  Reflect.deleteProperty(document, "hidden");
});

/** Stand in for the change stream: each `fileStream` call makes a stream the
 * test can drive through the callbacks the view handed over. */
function streams() {
  const opened: {
    path: string;
    callbacks: ChangeStreamCallbacks;
    stream: ChangeStream;
  }[] = [];
  vi.mocked(fileStream).mockImplementation((path, callbacks) => {
    const stream = { close: vi.fn() };
    opened.push({ path, callbacks, stream });
    return stream;
  });
  return opened;
}

/** Whether the tab is visible, as `document.hidden` reports it. */
function setHidden(hidden: boolean) {
  Object.defineProperty(document, "hidden", {
    configurable: true,
    get: () => hidden,
  });
  document.dispatchEvent(new Event("visibilitychange"));
}

const viewProps = {
  root: "project",
  path: "a.rs",
  openKey: 0,
  openLine: null,
  openAnchor: null,
  lastEdit: null,
  activity: new Map(),
  closing: false,
  onSlideOut: () => {},
  onClose: () => {},
};

/** The source/rendered toggle's label names the mode it switches to: "source"
 * while rendered, "rendered" while source. */
function toggleButton(host: HTMLElement): HTMLButtonElement | undefined {
  return [...host.querySelectorAll<HTMLButtonElement>("button")].find(
    (button) =>
      button.textContent === "source" || button.textContent === "rendered",
  );
}

test("historical file target stays put through a later edit and keeps selected anchor through refresh", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  const opened = streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "old\nselected\ntail",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  const base = {
    root: "project",
    path: "a.rs",
    openKey: 0,
    openLine: null,
    openAnchor: { added: ["selected"], before: ["old"], after: ["tail"] },
    activity: new Map(),
    closing: false,
    onSlideOut: () => {},
    onClose: () => {},
  };
  try {
    await act(async () => root.render(<FileView {...base} lastEdit={null} />));
    const shownPath = () =>
      host.querySelector('.file-path [aria-current="page"]')?.textContent;
    expect(shownPath()).toBe("a.rs");
    expect(host.querySelector(".changed")?.textContent).toBe("selected");
    vi.mocked(fetchFile).mockResolvedValue({
      kind: "ok",
      text: "prefix\nold\nselected\ntail",
      etag: "2",
    });
    await act(async () => opened[0].callbacks.onChange("a.rs"));
    expect(host.querySelector(".changed")?.getAttribute("data-line")).toBe("3");
    const latest = { seq: 10, path: "b.rs", anchor: null };
    await act(async () =>
      root.render(<FileView {...base} lastEdit={latest} />),
    );
    expect(shownPath()).toBe("a.rs");
  } finally {
    act(() => root.unmount());
  }
});

test("a single line or inclusive range from a link is highlighted", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one\ntwo\nthree\nfour",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  const lineClass = (n: number) =>
    host.querySelector(`[data-line="${n}"]`)?.className ?? "";
  try {
    await act(async () =>
      root.render(<FileView {...viewProps} openLine={{ start: 2, end: 3 }} />),
    );
    expect(lineClass(1)).not.toContain("target");
    expect(lineClass(2)).toContain("target");
    expect(lineClass(3)).toContain("target");
    expect(lineClass(4)).not.toContain("target");
  } finally {
    act(() => root.unmount());
  }
});

test("an out-of-range target opens the file with no highlight", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one\ntwo",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(<FileView {...viewProps} openLine={{ start: 5, end: 6 }} />),
    );
    expect(host.querySelector(".target")).toBeNull();
  } finally {
    act(() => root.unmount());
  }
});

test("a target past the trailing newline is outside the file", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one\ntwo\n",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(<FileView {...viewProps} openLine={{ start: 3, end: 3 }} />),
    );
    expect(host.querySelector(".target")).toBeNull();
  } finally {
    act(() => root.unmount());
  }
});

test("a new target applies to the file already open", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one\ntwo\nthree",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  const lineClass = () =>
    host.querySelector('[data-line="2"]')?.className ?? "";
  try {
    await act(async () => root.render(<FileView {...viewProps} />));
    expect(lineClass()).not.toContain("target");
    // The same path again, with a target: the bump re-runs it in place.
    await act(async () =>
      root.render(
        <FileView {...viewProps} openKey={1} openLine={{ start: 2, end: 2 }} />,
      ),
    );
    expect(lineClass()).toContain("target");
  } finally {
    act(() => root.unmount());
  }
});

test("a valid target opens a markdown file in source mode", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "---\ntitle: x\n---\n\nbody",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        <FileView
          {...viewProps}
          path="doc.md"
          openLine={{ start: 2, end: 2 }}
        />,
      ),
    );
    // The numbered frontmatter line is rendered and tinted, and the toggle
    // offers the other mode — the file opened in source, not rendered.
    expect(host.querySelector('[data-line="2"]')?.className).toContain(
      "target",
    );
    expect(toggleButton(host)?.textContent).toBe("rendered");
  } finally {
    act(() => root.unmount());
  }
});

test("a target outside a markdown file keeps the rendered view", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one\ntwo",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        <FileView
          {...viewProps}
          path="doc.md"
          openLine={{ start: 5, end: 6 }}
        />,
      ),
    );
    expect(host.querySelector("[data-line]")).toBeNull();
    expect(toggleButton(host)?.textContent).toBe("source");
  } finally {
    act(() => root.unmount());
  }
});

test("an ordinary markdown open stays rendered", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one\ntwo",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(<FileView {...viewProps} path="doc.md" />),
    );
    expect(host.querySelector("[data-line]")).toBeNull();
    expect(toggleButton(host)?.textContent).toBe("source");
  } finally {
    act(() => root.unmount());
  }
});

test("reopening a markdown file with a valid target reapplies source", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one\ntwo\nthree",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        <FileView
          {...viewProps}
          path="doc.md"
          openLine={{ start: 2, end: 2 }}
        />,
      ),
    );
    expect(host.querySelector('[data-line="2"]')?.className).toContain(
      "target",
    );
    // The reader returns to the rendered view; the same link again reopens
    // source, because the target was valid.
    const toggle = toggleButton(host);
    expect(toggle?.textContent).toBe("rendered");
    act(() => toggle?.click());
    expect(host.querySelector("[data-line]")).toBeNull();
    await act(async () =>
      root.render(
        <FileView
          {...viewProps}
          path="doc.md"
          openKey={1}
          openLine={{ start: 2, end: 2 }}
        />,
      ),
    );
    expect(host.querySelector('[data-line="2"]')?.className).toContain(
      "target",
    );
  } finally {
    act(() => root.unmount());
  }
});

test("a stream open answered before the initial fetch still settles the target", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  const opened = streams();
  type Result = Awaited<ReturnType<typeof fetchFile>>;
  const pending: { resolve: (result: Result) => void }[] = [];
  vi.mocked(fetchFile).mockImplementation(
    () =>
      new Promise<Result>((resolve) => {
        pending.push({ resolve });
      }),
  );
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        <FileView
          {...viewProps}
          path="doc.md"
          openLine={{ start: 2, end: 2 }}
        />,
      ),
    );
    // The request's own unconditional fetch is still in flight.
    expect(pending).toHaveLength(1);

    // The stream's open answers first, conditionally: no validator is set yet,
    // so it fetches the same bytes for the same open request.
    await act(async () => opened[0].callbacks.onOpen());
    expect(pending).toHaveLength(2);

    // The answer that arrives first is still the request's bytes, so it opens
    // source at the target line rather than rendering Markdown untargeted.
    await act(async () => {
      pending[1].resolve({ kind: "ok", text: "one\ntwo\nthree", etag: "2" });
    });
    expect(host.querySelector('[data-line="2"]')?.className).toContain(
      "target",
    );
    expect(toggleButton(host)?.textContent).toBe("rendered");

    // The slow initial fetch landing afterwards is superseded, not applied.
    await act(async () => {
      pending[0].resolve({ kind: "ok", text: "one\ntwo\nthree", etag: "1" });
    });
    expect(host.querySelector('[data-line="2"]')?.className).toContain(
      "target",
    );
    expect(toggleButton(host)?.textContent).toBe("rendered");
  } finally {
    act(() => root.unmount());
  }
});

test("a forced source mode does not follow a later ordinary open", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one\ntwo\nthree",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        <FileView
          {...viewProps}
          path="doc.md"
          openLine={{ start: 2, end: 2 }}
        />,
      ),
    );
    expect(toggleButton(host)?.textContent).toBe("rendered");

    // The same file, reopened with no target, is rendered: the last link's
    // forced source belongs to that request, not to the file.
    await act(async () =>
      root.render(<FileView {...viewProps} path="doc.md" openKey={1} />),
    );
    expect(host.querySelector("[data-line]")).toBeNull();
    expect(toggleButton(host)?.textContent).toBe("source");
  } finally {
    act(() => root.unmount());
  }
});

test("a refresh after the reader toggles to rendered does not re-force source", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  const opened = streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one\ntwo\nthree",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        <FileView
          {...viewProps}
          path="doc.md"
          openLine={{ start: 2, end: 2 }}
        />,
      ),
    );
    // The target forced source; the reader replaces that with rendered.
    act(() => toggleButton(host)?.click());
    expect(host.querySelector("[data-line]")).toBeNull();
    expect(toggleButton(host)?.textContent).toBe("source");

    // A conditional refresh of the same request leaves that choice alone.
    await act(async () => opened[0].callbacks.onChange("doc.md"));
    expect(host.querySelector("[data-line]")).toBeNull();
    expect(toggleButton(host)?.textContent).toBe("source");
  } finally {
    act(() => root.unmount());
  }
});

test("the reader's source choice persists across an ordinary open", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one\ntwo\nthree",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(<FileView {...viewProps} path="doc.md" />),
    );
    expect(toggleButton(host)?.textContent).toBe("source");
    // The reader chooses source; the next ordinary open keeps it.
    act(() => toggleButton(host)?.click());
    await act(async () =>
      root.render(<FileView {...viewProps} path="doc.md" openKey={1} />),
    );
    expect(host.querySelector('[data-line="1"]')).not.toBeNull();
    expect(toggleButton(host)?.textContent).toBe("rendered");
  } finally {
    act(() => root.unmount());
  }
});

test("network failure is visible rather than an unhandled rejection", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  streams();
  vi.mocked(fetchFile).mockRejectedValue(new Error("offline"));
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () => root.render(<FileView {...viewProps} />));
    expect(host.textContent).toContain("offline");
  } finally {
    act(() => root.unmount());
  }
});

test("the stream's open and each poke are answered with the conditional GET", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  const opened = streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () => root.render(<FileView {...viewProps} />));
    expect(opened.map((o) => o.path)).toEqual(["a.rs"]);
    // The view's own load is unconditional; it carries no validator yet.
    expect(vi.mocked(fetchFile).mock.calls).toEqual([["a.rs", null]]);

    await act(async () => opened[0].callbacks.onOpen());
    await act(async () => opened[0].callbacks.onChange("a.rs"));
    expect(vi.mocked(fetchFile).mock.calls).toEqual([
      ["a.rs", null],
      ["a.rs", "1"],
      ["a.rs", "1"],
    ]);
  } finally {
    act(() => root.unmount());
  }
});

test("the stream is held while the tab is visible and closed while it is hidden", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  const opened = streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one",
    etag: "1",
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () => root.render(<FileView {...viewProps} />));
    expect(opened).toHaveLength(1);

    act(() => setHidden(true));
    expect(opened[0].stream.close).toHaveBeenCalledTimes(1);
    expect(opened).toHaveLength(1);

    // Visible again: a fresh stream, whose open covers what the hidden
    // interval missed.
    act(() => setHidden(false));
    expect(opened).toHaveLength(2);
    expect(opened[1].stream.close).not.toHaveBeenCalled();
    await act(async () => opened[1].callbacks.onOpen());
    expect(vi.mocked(fetchFile)).toHaveBeenLastCalledWith("a.rs", "1");
  } finally {
    act(() => root.unmount());
  }
  // Leaving closes whichever stream is held.
  expect(opened[1].stream.close).toHaveBeenCalledTimes(1);
});

test("a view opened in a hidden tab streams nothing until it is shown", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
  const opened = streams();
  vi.mocked(fetchFile).mockResolvedValue({
    kind: "ok",
    text: "one",
    etag: "1",
  });
  Object.defineProperty(document, "hidden", {
    configurable: true,
    get: () => true,
  });
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () => root.render(<FileView {...viewProps} />));
    expect(opened).toHaveLength(0);
    act(() => setHidden(false));
    expect(opened).toHaveLength(1);
  } finally {
    act(() => root.unmount());
  }
});
