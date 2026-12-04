// @vitest-environment jsdom
// The anchor behaviour every markdown render carries (docs/web-client.md): a
// link the caller follows opens in place on a plain click, and the anchor
// carries the URL the caller names, so a modified click, a middle click,
// copy-link and the context menu use it; a link left to the browser opens in
// a new tab when it is cross-origin, and in the viewer whenever it is not
// followed. The transcript's own link behaviour — resolveLink against the
// working directory, the tree route as the href — is what the tests follow
// (ui/fileLinks.ts), not a stand-in.

import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, test, vi } from "vitest";
import { workspaceFollowLink, type LineTarget } from "./fileLinks.ts";
import { InlineMarkdown, Markdown } from "./Markdown.tsx";

vi.hoisted(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
});

const mounted: (() => void)[] = [];
afterEach(() => {
  for (const unmount of mounted.splice(0)) unmount();
});

function mount() {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  mounted.push(() => act(() => root.unmount()));
  return {
    host,
    render: (node: ReactNode) =>
      act(async () => {
        root.render(node);
      }),
  };
}

function anchorOf(host: HTMLElement): HTMLAnchorElement {
  const anchor = host.querySelector("a");
  if (anchor === null) throw new Error("no anchor rendered");
  return anchor;
}

/** The transcript's opener as the session view installs it, recording what
 * it is asked to open. */
function opener() {
  const opened: [string, boolean][] = [];
  return {
    opened,
    followLink: workspaceFollowLink((path, directory) => {
      opened.push([path, directory]);
    }),
  };
}

/** A click as a person makes it: a primary button with whatever modifiers. */
function click(anchor: HTMLAnchorElement, init: MouseEventInit = {}) {
  const event = new MouseEvent("click", {
    bubbles: true,
    cancelable: true,
    button: 0,
    ...init,
  });
  anchor.dispatchEvent(event);
  return event;
}

test("a relative link opens in place through the workspace's opener", async () => {
  const { followLink, opened } = opener();
  const { host, render } = mount();
  await render(<Markdown followLink={followLink}>[a](docs/x.md)</Markdown>);
  const anchor = anchorOf(host);
  expect(anchor.getAttribute("href")).toBe("/tree/docs/x.md");
  const event = click(anchor);
  expect(event.defaultPrevented).toBe(true);
  expect(opened).toEqual([["docs/x.md", false]]);
});

test("a directory link opens the tree", async () => {
  const { followLink, opened } = opener();
  const { host, render } = mount();
  await render(<Markdown followLink={followLink}>[a](inbox/)</Markdown>);
  const anchor = anchorOf(host);
  expect(anchor.getAttribute("href")).toBe("/tree/inbox/");
  click(anchor);
  expect(opened).toEqual([["inbox", true]]);
});

test("a link to the directory itself opens the tree, not a file named empty", async () => {
  const { followLink, opened } = opener();
  const { host, render } = mount();
  await render(
    <Markdown followLink={followLink}>[dot](.) [dot-slash](./)</Markdown>,
  );
  const [dot, dotSlash] = [...host.querySelectorAll("a")];
  expect(dot.getAttribute("href")).toBe("/tree/");
  expect(dotSlash.getAttribute("href")).toBe("/tree/");
  click(dot);
  click(dotSlash);
  expect(opened).toEqual([
    ["", true],
    ["", true],
  ]);
});

test("a link's hover text says where it goes, under an authored title", async () => {
  const { followLink } = opener();
  const { host, render } = mount();
  await render(
    <Markdown followLink={followLink}>
      {
        '[a](docs/x.md "the file") [b](docs/y.md) [c](docs/) [d](https://example.com/p)'
      }
    </Markdown>,
  );
  const [titled, plain, directory, external] = [...host.querySelectorAll("a")];
  expect(titled.getAttribute("title")).toBe("the file\ndocs/x.md");
  expect(titled.getAttribute("href")).toBe("/tree/docs/x.md");
  expect(plain.getAttribute("title")).toBe("docs/y.md");
  expect(directory.getAttribute("title")).toBe("docs/");
  expect(external.getAttribute("title")).toBe("https://example.com/p");
});

test("a modified click uses the URL and the browser keeps it", async () => {
  const { followLink, opened } = opener();
  const { host, render } = mount();
  await render(<Markdown followLink={followLink}>[a](docs/x.md)</Markdown>);
  const event = click(anchorOf(host), { metaKey: true });
  expect(event.defaultPrevented).toBe(false);
  expect(opened).toEqual([]);
});

test("a line range rides the href and opens in place with its target", async () => {
  const opened: [string, boolean, LineTarget | null][] = [];
  const followLink = workspaceFollowLink((path, directory, line) =>
    opened.push([path, directory, line ?? null]),
  );
  const { host, render } = mount();
  await render(
    <Markdown followLink={followLink}>[a](docs/x.md#L3-L5)</Markdown>,
  );
  const anchor = anchorOf(host);
  expect(anchor.getAttribute("href")).toBe("/tree/docs/x.md#L3-L5");
  const event = click(anchor);
  expect(event.defaultPrevented).toBe(true);
  expect(opened).toEqual([["docs/x.md", false, { start: 3, end: 5 }]]);
});

test("a modified click on a line link keeps the fragment URL", async () => {
  const opened: [string, boolean, LineTarget | null][] = [];
  const followLink = workspaceFollowLink((path, directory, line) =>
    opened.push([path, directory, line ?? null]),
  );
  const { host, render } = mount();
  await render(<Markdown followLink={followLink}>[a](docs/x.md#L7)</Markdown>);
  const anchor = anchorOf(host);
  expect(anchor.getAttribute("href")).toBe("/tree/docs/x.md#L7");
  const event = click(anchor, { ctrlKey: true });
  expect(event.defaultPrevented).toBe(false);
  expect(opened).toEqual([]);
});

test("a middle click is not intercepted either", async () => {
  const { followLink, opened } = opener();
  const { host, render } = mount();
  await render(<Markdown followLink={followLink}>[a](docs/x.md)</Markdown>);
  const event = click(anchorOf(host), { button: 1 });
  expect(event.defaultPrevented).toBe(false);
  expect(opened).toEqual([]);
});

test("the links the transcript leaves to the browser are not intercepted", async () => {
  const { followLink, opened } = opener();
  const { host, render } = mount();
  // A `..`-escape is an ordinary relative link; a root-absolute `/auth/…`
  // and a cross-origin URL are the browser's own; the attachment kind is
  // pinned in SentDocument.test.tsx, where a `download` anchor can exist.
  await render(
    <Markdown followLink={followLink}>
      [up](../out.md) [sign in](/auth/sign-in)
      [elsewhere](https://example.com/x)
    </Markdown>,
  );
  const [up, signIn, elsewhere] = [...host.querySelectorAll("a")];
  for (const anchor of [up, signIn, elsewhere]) click(anchor);
  expect(opened).toEqual([]);
  expect(up.getAttribute("target")).toBeNull();
  expect(signIn.getAttribute("href")).toBe("/auth/sign-in");
  expect(elsewhere.getAttribute("target")).toBe("_blank");
  expect(elsewhere.getAttribute("rel")).toBe("noopener noreferrer");
});

test("in the viewer an unfollowed link opens in a new tab", async () => {
  const { host, render } = mount();
  await render(
    <Markdown followLink={() => null} unfollowedBlank>
      [x](notes.md) [y](https://example.com/x)
    </Markdown>,
  );
  for (const anchor of [...host.querySelectorAll("a")]) {
    expect(anchor.getAttribute("target")).toBe("_blank");
    expect(anchor.getAttribute("rel")).toBe("noopener noreferrer");
  }
});

test("a mailto link keeps its own spelling", async () => {
  const { host, render } = mount();
  await render(<Markdown>[me](mailto:hi@example.com)</Markdown>);
  const anchor = anchorOf(host);
  expect(anchor.getAttribute("href")).toBe("mailto:hi@example.com");
  expect(anchor.getAttribute("target")).toBeNull();
});

test("InlineMarkdown follows the workspace links an intent names", async () => {
  const { followLink, opened } = opener();
  const { host, render } = mount();
  await render(
    <InlineMarkdown followLink={followLink}>
      {"see [notes](notes.md)"}
    </InlineMarkdown>,
  );
  const anchor = anchorOf(host);
  expect(anchor.getAttribute("href")).toBe("/tree/notes.md");
  click(anchor);
  expect(opened).toEqual([["notes.md", false]]);
});

test("InlineMarkdown carries the cross-origin rule", async () => {
  const { host, render } = mount();
  await render(
    <InlineMarkdown>{"see [x](https://example.com/x)"}</InlineMarkdown>,
  );
  const anchor = anchorOf(host);
  expect(anchor.getAttribute("target")).toBe("_blank");
  expect(anchor.getAttribute("rel")).toBe("noopener noreferrer");
});
