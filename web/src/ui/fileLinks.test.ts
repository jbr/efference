// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { deriveRoute } from "../api/base.ts";
import {
  parseLineFragment,
  resolveLink,
  treeHref,
  workspaceFollowLink,
  type LineTarget,
} from "./fileLinks.ts";
import { treeRoute } from "./route.ts";

afterEach(() => {
  history.pushState(null, "", "/");
});

/** The session prefix a page would sit under, so the round trip covers both
 * bindings: `treeRoute` reads the route with any base removed, as the page
 * itself is read (ui/route.ts). */
const routeAt = (
  href: string,
): { path: string | null; directory: string | null } => {
  history.pushState(null, "", href);
  return treeRoute(deriveRoute(location.pathname))!;
};

describe("resolveLink", () => {
  it("resolves against the linking file's directory", () => {
    expect(resolveLink("backlog/INDEX.md", "README.md")).toEqual({
      path: "backlog/README.md",
      dir: false,
      line: null,
    });
    expect(resolveLink("CLAUDE.md", "docs/README.md")).toEqual({
      path: "docs/README.md",
      dir: false,
      line: null,
    });
  });

  it("climbs with .. but not past the root", () => {
    expect(resolveLink("backlog/inbox/a.md", "../../docs/x.md")).toEqual({
      path: "docs/x.md",
      dir: false,
      line: null,
    });
    expect(resolveLink("backlog/INDEX.md", "../../etc/passwd")).toBeNull();
  });

  it("keeps a trailing slash as a directory", () => {
    expect(resolveLink("backlog/INDEX.md", "inbox/")).toEqual({
      path: "backlog/inbox",
      dir: true,
      line: null,
    });
  });

  it("drops a query, decodes, and reads a line fragment", () => {
    expect(resolveLink("docs/a.md", "b%20c.md?x=1")).toEqual({
      path: "docs/b c.md",
      dir: false,
      line: null,
    });
    expect(resolveLink("docs/a.md", "b%20c.md#L42")).toEqual({
      path: "docs/b c.md",
      dir: false,
      line: { start: 42, end: 42 },
    });
    expect(resolveLink("docs/a.md", "b%20c.md#L42-L48")).toEqual({
      path: "docs/b c.md",
      dir: false,
      line: { start: 42, end: 48 },
    });
  });

  it("leaves a non-line fragment without a target, keeping heading anchors as they were", () => {
    expect(resolveLink("docs/a.md", "b%20c.md#section")).toEqual({
      path: "docs/b c.md",
      dir: false,
      line: null,
    });
  });

  it("leaves URLs, absolute paths, and bare fragments to the browser", () => {
    expect(resolveLink("a.md", "https://example.com/x.md")).toBeNull();
    expect(resolveLink("a.md", "mailto:hi@example.com")).toBeNull();
    expect(resolveLink("a.md", "//example.com/x")).toBeNull();
    expect(resolveLink("a.md", "/abs.md")).toBeNull();
    expect(resolveLink("a.md", "#heading")).toBeNull();
  });
});

describe("parseLineFragment", () => {
  it("reads a single line and an inclusive range", () => {
    expect(parseLineFragment("#L42")).toEqual({ start: 42, end: 42 });
    expect(parseLineFragment("#L42-L48")).toEqual({ start: 42, end: 48 });
  });

  it("refuses unrecognized, reversed, zero, and lowercase spellings", () => {
    expect(parseLineFragment("")).toBeNull();
    expect(parseLineFragment("#section")).toBeNull();
    expect(parseLineFragment("#L48-L42")).toBeNull();
    expect(parseLineFragment("#L0")).toBeNull();
    expect(parseLineFragment("#L42-48")).toBeNull();
    expect(parseLineFragment("#l42")).toBeNull();
  });

  it("puts no line on a directory link", () => {
    expect(resolveLink("docs/a.md", "inbox/#L3")!.line).toBeNull();
  });
});

describe("treeHref", () => {
  it("joins the tree route onto the base", () => {
    expect(treeHref("", "docs/x.md", false)).toBe("/tree/docs/x.md");
    expect(treeHref("/sessions/a-b", "docs/x.md", false)).toBe(
      "/sessions/a-b/tree/docs/x.md",
    );
  });

  it("encodes each segment, like the files path", () => {
    expect(treeHref("", "a b/c#d.md", false)).toBe("/tree/a%20b/c%23d.md");
  });

  it("names a directory with a trailing slash", () => {
    expect(treeHref("", "inbox", true)).toBe("/tree/inbox/");
    expect(treeHref("", "inbox", false)).toBe("/tree/inbox");
  });

  it("appends a single line or inclusive range to a file's URL", () => {
    expect(treeHref("", "docs/x.md", false, { start: 42, end: 42 })).toBe(
      "/tree/docs/x.md#L42",
    );
    expect(treeHref("", "docs/x.md", false, { start: 42, end: 48 })).toBe(
      "/tree/docs/x.md#L42-L48",
    );
    expect(
      treeHref("/sessions/a-b", "docs/x.md", false, { start: 2, end: 5 }),
    ).toBe("/sessions/a-b/tree/docs/x.md#L2-L5");
  });

  it("does not put a line fragment on a directory", () => {
    expect(treeHref("", "inbox", true, { start: 2, end: 5 })).toBe(
      "/tree/inbox/",
    );
  });
});

describe("workspaceFollowLink", () => {
  it("resolves from the working directory and opens the file", () => {
    const opened: [string, boolean, LineTarget | null][] = [];
    const follow = workspaceFollowLink((path, directory, line) =>
      opened.push([path, directory, line ?? null]),
    );
    const followed = follow!("docs/x.md")!;
    expect(followed.href).toBe("/tree/docs/x.md");
    followed.follow();
    expect(opened).toEqual([["docs/x.md", false, null]]);
  });

  it("opens a directory as the tree, with the trailing slash", () => {
    const opened: [string, boolean, LineTarget | null][] = [];
    const follow = workspaceFollowLink((path, directory, line) =>
      opened.push([path, directory, line ?? null]),
    );
    const followed = follow!("inbox/")!;
    expect(followed.href).toBe("/tree/inbox/");
    followed.follow();
    expect(opened).toEqual([["inbox", true, null]]);
  });

  it("is absent without an opener", () => {
    expect(workspaceFollowLink(undefined)).toBeUndefined();
  });

  it("leaves what is not a relative path to the browser", () => {
    const follow = workspaceFollowLink(() => {})!;
    expect(follow("https://example.com/x.md")).toBeNull();
    expect(follow("/abs.md")).toBeNull();
    expect(follow("#frag")).toBeNull();
    expect(follow("../out.md")).toBeNull();
  });

  it("carries a line fragment into the href and the in-place open", () => {
    const opened: [string, boolean, LineTarget | null][] = [];
    const follow = workspaceFollowLink((path, directory, line) =>
      opened.push([path, directory, line ?? null]),
    );
    const followed = follow!("docs/x.md#L3-L5")!;
    expect(followed.href).toBe("/tree/docs/x.md#L3-L5");
    followed.follow();
    expect(opened).toEqual([["docs/x.md", false, { start: 3, end: 5 }]]);
  });

  it("keeps a heading anchor targetless, as before", () => {
    const followed = workspaceFollowLink(() => {})!("docs/x.md#section")!;
    expect(followed.href).toBe("/tree/docs/x.md");
  });

  it("follows from a host page under its session prefix", () => {
    history.pushState(null, "", "/sessions/a-b/");
    const opened: [string, boolean, LineTarget | null][] = [];
    const follow = workspaceFollowLink((path, directory, line) =>
      opened.push([path, directory, line ?? null]),
    );
    const followed = follow!("docs/x.md")!;
    expect(followed.href).toBe("/sessions/a-b/tree/docs/x.md");
    followed.follow();
    expect(opened).toEqual([["docs/x.md", false, null]]);
  });
});

describe("a link to the directory itself", () => {
  it("[x](.) names the directory the link sits in, never a file with an empty name", () => {
    expect(resolveLink("", ".")).toEqual({ path: "", dir: true, line: null });
    expect(resolveLink("docs/x.md", ".")).toEqual({
      path: "docs",
      dir: true,
      line: null,
    });
  });

  it("[x](./) spells the same directory with the trailing slash", () => {
    expect(resolveLink("", "./")).toEqual({ path: "", dir: true, line: null });
    expect(resolveLink("docs/x.md", "./")).toEqual({
      path: "docs",
      dir: true,
      line: null,
    });
  });

  it("opens the tree, not a file whose name is empty", () => {
    const opened: [string, boolean][] = [];
    const follow = workspaceFollowLink((path, directory) =>
      opened.push([path, directory]),
    )!;
    for (const href of [".", "./"]) {
      const followed = follow(href)!;
      expect(followed.href).toBe("/tree/");
      followed.follow();
    }
    expect(opened).toEqual([
      ["", true],
      ["", true],
    ]);
  });
});

describe("the treeHref and treeRoute round trip", () => {
  it("survives the names that make URLs hard", () => {
    for (const [path, dir] of [
      ["a b.md", false],
      ["100%.md", false],
      ["c#d.md", false],
      ["e?f.md", false],
      ["héllo/日本語.md", false],
      ["notes", true],
      ["a b/100%/日本語", true],
    ] as const) {
      // The URL is the subject here: a file whose name carries one of these
      // characters arrives in markdown percent-encoded, and only the
      // treeHref→treeRoute pair has to undo that exactly (resolveLink's
      // own fragment and query rules are tested above).
      expect(routeAt(treeHref("", path, dir))).toEqual(
        dir
          ? { path: null, directory: path.replace(/\/$/, "") }
          : { path, directory: null },
      );
      expect(routeAt(treeHref("/sessions/a-b", path, dir))).toEqual(
        dir
          ? { path: null, directory: path.replace(/\/$/, "") }
          : { path, directory: null },
      );
    }
  });

  it("keeps a line fragment on an encoded file URL", () => {
    const href = treeHref("", "a b/日本語.md", false, { start: 3, end: 7 });
    history.pushState(null, "", href);
    expect(treeRoute(deriveRoute(location.pathname))).toEqual({
      path: "a b/日本語.md",
      directory: null,
    });
    expect(parseLineFragment(location.hash)).toEqual({ start: 3, end: 7 });
  });
});
