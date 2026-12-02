// Relative file links in rendered markdown (docs/web-client.md). A relative
// link names a path under the working directory, so the client follows it to
// the Files viewer rather than letting the browser resolve it against the
// page URL, which names no file at all.

import { apiBase } from "../api/base.ts";
import type { FollowLink } from "./Markdown.tsx";
import type { OpenReference } from "./SentDocument.tsx";

/** Where a link in the file at `from` points: a path under the working
 * directory, and whether the target is a directory. A trailing slash says
 * directory, and so does a link made of dot segments alone — `.` and `./`
 * name the directory the link sits in, `..` the one above it — so none of
 * them resolves to a file with an empty name. `null` for anything that is
 * not a relative path — a scheme, a protocol-relative or root-absolute URL,
 * a bare fragment — or that climbs out of the root. */
export function resolveLink(
  from: string,
  href: string,
): { path: string; dir: boolean } | null {
  if (/^[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith("/")) return null;
  const bare = href.replace(/[?#].*$/, "");
  if (bare === "") return null;
  let decoded: string;
  try {
    decoded = decodeURIComponent(bare);
  } catch {
    return null;
  }
  const segments = from.split("/").slice(0, -1);
  let named = false;
  for (const segment of decoded.split("/")) {
    if (segment === "" || segment === ".") continue;
    if (segment === "..") {
      if (segments.length === 0) return null;
      segments.pop();
    } else {
      segments.push(segment);
      named = true;
    }
  }
  return { path: segments.join("/"), dir: !named || decoded.endsWith("/") };
}

/** The URL that names `path` under the working directory: the shell route the
 * viewer boots from (ui/route.ts), and the `href` a followed link carries so
 * the browser's own affordances — a modified click, a middle click, copy-link,
 * the context menu — name the file rather than the page it is written on.
 * `base` is the session's path prefix: `""` at a session bind,
 * `/sessions/<id>` at a host (api/base.ts). A directory's URL ends in a
 * slash, the spelling `treeRoute` reads as a directory. */
export function treeHref(base: string, path: string, dir: boolean): string {
  // The working directory itself (a `.` link) is the bare tree, not an
  // empty segment the route would read as a stray slash.
  if (path === "") return `${base}/tree/`;
  const encoded = path.split("/").map(encodeURIComponent).join("/");
  return `${base}/tree/${encoded}${dir ? "/" : ""}`;
}

/** The transcript's link behaviour (docs/web-client.md): a relative link
 * resolves from the session's working directory and opens in the Files
 * viewer — a file as a file, a directory as the tree — and the anchor
 * carries the tree route as its `href`. `undefined` where the caller has no
 * opener, which the renderer leaves to the browser. */
/** A resolved link's target as a reader would write it: the path from the
 * working directory, a directory with its trailing slash, the root as `./`. */
export function linkName(path: string, dir: boolean): string {
  if (!dir) return path;
  return path === "" ? "./" : `${path}/`;
}

export function workspaceFollowLink(
  open: OpenReference | undefined,
): FollowLink | undefined {
  if (open === undefined) return undefined;
  return (href) => {
    const link = resolveLink("", href);
    if (link === null) return null;
    return {
      href: treeHref(apiBase(), link.path, link.dir),
      names: linkName(link.path, link.dir),
      follow: () => open(link.path, link.dir),
    };
  };
}
