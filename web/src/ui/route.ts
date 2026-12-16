// Plain anchors and imperative actions share TanStack Router's history. Keep
// registration lazy: individual screens also render outside a browser.
import { createBrowserHistory } from "@tanstack/react-router";
import { useSyncExternalStore } from "react";
import { clientRoute, deriveRoute, pageLocation } from "../api/base.ts";
import { launchPage } from "./newSessionRoutes.ts";

let browser: ReturnType<typeof createBrowserHistory> | undefined;
export function appHistory() {
  if (!browser) {
    browser = createBrowserHistory();
    // The API and attention tracking read location synchronously. Commit
    // queued writes before subscribers observe a change of session.
    browser.subscribe(() => browser?.flush());
  }
  return browser;
}

export function subscribe(listener: () => void): () => void {
  return appHistory().subscribe(listener);
}

const readSearch = () => pageLocation().search;

export function useSearch(): string {
  return useSyncExternalStore(subscribe, readSearch, readSearch);
}

/** Whether the client renders the page at `pathname` itself: the list, or a
 * session's own view (not a route inside one — `/tree` is the session view's
 * to read). */
export function isClientPath(pathname: string): boolean {
  if (pathname === "/" || pathname === "/settings") return true;
  if (import.meta.env.DEV && pathname === "/gallery") return true;
  return pathname.startsWith("/sessions/") && deriveRoute(pathname) === "/";
}
/** The tree route a page was loaded at, with any base already removed:
 * `/tree` opens the viewer with nothing chosen, `/tree/<path>` opens it on
 * that file, and a trailing slash names a directory — the address bar's
 * spelling of a link to a file under the working directory
 * (docs/web-client.md). `null` on the list and session routes. A path whose
 * escapes do not decode, or `/tree/` with nothing after it, falls back to
 * the bare tree rather than refusing: the route is an entry point, not a
 * named resource. */
export function treeRoute(
  route: string = clientRoute(),
): { path: string | null; directory: string | null } | null {
  if (route !== "/tree" && !route.startsWith("/tree/")) return null;
  const raw = route.slice("/tree/".length);
  if (raw === "") return { path: null, directory: null };
  let decoded: string;
  try {
    decoded = decodeURIComponent(raw);
  } catch {
    return { path: null, directory: null };
  }
  return decoded.endsWith("/")
    ? { path: null, directory: decoded.slice(0, -1) }
    : { path: decoded, directory: null };
}

const isClientRoute = (url: URL): boolean =>
  url.origin === location.origin && isClientPath(url.pathname);

/**
 * Go to `href` without loading the page when it is a client route, and by an
 * ordinary navigation when it is not. A same-URL move is not a history entry.
 */
export function navigate(href: string, mode: "push" | "replace" = "push") {
  const url = new URL(href, location.href);
  if (!isClientRoute(url)) {
    if (mode === "replace") location.replace(url);
    else location.assign(url);
    return;
  }
  if (url.pathname === location.pathname && url.search === location.search) {
    return;
  }
  const changedPage = url.pathname !== location.pathname;
  const target = url.pathname + url.search;
  // Launch entries own only the history created inside this client. A direct
  // URL has no depth, even after visiting further launch stages.
  let state;
  if (url.pathname === "/settings" && mode === "push") {
    state = {
      settingsFrom: { pathname: location.pathname, search: location.search },
    };
  }
  if (url.pathname === "/" && launchPage(url.search) !== null) {
    const from = location.pathname === "/" ? launchPage(location.search) : null;
    const depth = history.state?.launchDepth;
    state = {
      launchDepth:
        from === null
          ? 1
          : typeof depth === "number"
            ? depth + (mode === "push" ? 1 : 0)
            : undefined,
      launchFrom: mode === "replace" ? history.state?.launchFrom : from,
    };
  }
  appHistory()[mode](target, state);
  if (changedPage && url.pathname !== "/settings") window.scrollTo(0, 0);
}

/** The `<a>` a click landed in, when the click is the plain primary-button
 * kind a browser would follow in this tab. */
function followedAnchor(event: MouseEvent): HTMLAnchorElement | null {
  if (event.defaultPrevented || event.button !== 0) return null;
  if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) {
    return null;
  }
  const anchor = (event.target as Element | null)?.closest("a");
  if (!anchor || !anchor.hasAttribute("href")) return null;
  if (anchor.hasAttribute("download")) return null;
  const target = anchor.getAttribute("target");
  return target === null || target === "" || target === "_self" ? anchor : null;
}

/** Route plain clicks on links to client routes through `navigate`, so the
 * links stay real anchors (new tab, copy address, no script) and every one of
 * them — tab, card, menu row, header link — behaves the same. */
export function installLinkNavigation(): () => void {
  const onClick = (event: MouseEvent) => {
    const anchor = followedAnchor(event);
    if (anchor === null) return;
    const url = new URL(anchor.href, location.href);
    if (!isClientRoute(url)) return;
    // A link to the page already shown, differing only by fragment, is the
    // browser's own same-document navigation: it scrolls to the named part and
    // records the fragment in the address bar, neither of which a `pushState`
    // does. `navigate` would drop the fragment and, the path and query being
    // unchanged, return early — so leave the click to the browser.
    if (
      url.pathname === location.pathname &&
      url.search === location.search &&
      url.hash !== ""
    ) {
      return;
    }
    event.preventDefault();
    navigate(url.pathname + url.search);
  };
  document.addEventListener("click", onClick);
  return () => document.removeEventListener("click", onClick);
}
