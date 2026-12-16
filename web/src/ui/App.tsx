import { useState } from "react";
import {
  createRootRoute,
  createRoute,
  createRouter,
  lazyRouteComponent,
  Outlet,
  RouterProvider,
  useLocation,
} from "@tanstack/react-router";
import { deriveBase } from "../api/base.ts";
import { useEntry } from "../session/entry.ts";
import { APP_TITLE, useDocumentTitle } from "./documentTitle.ts";
import { AppSettings } from "./AppSettings.tsx";
import { Login } from "./Login.tsx";
import { appHistory } from "./route.ts";
import { SessionList } from "./SessionList.tsx";
import { SessionView } from "./SessionView.tsx";

// The layout owns the live page so a settings visit doesn't tear down a
// session, its scroll position, or the listing stream (docs/web-client.md).
function Shell() {
  const base = useLocation({
    select: ({ pathname, state }) =>
      deriveBase(
        pathname === "/settings"
          ? (state.settingsFrom?.pathname ?? "/")
          : pathname,
      ),
  });
  const entry = useEntry(base);
  useDocumentTitle(entry?.kind === "session" ? null : APP_TITLE);
  if (entry === null) return null;
  if (entry.kind === "unauthenticated") return <Login />;
  return (
    <>
      {entry.kind === "list" ? (
        <SessionList sessions={entry.sessions} />
      ) : (
        <SessionView key={base} />
      )}
      <Outlet />
    </>
  );
}

const root = createRootRoute();
const shell = createRoute({
  getParentRoute: () => root,
  id: "shell",
  component: Shell,
});
const getParentRoute = () => shell;
const pages = shell.addChildren([
  createRoute({ getParentRoute, path: "/" }),
  createRoute({ getParentRoute, path: "/tree/$" }),
  createRoute({ getParentRoute, path: "/sessions/$id" }),
  createRoute({ getParentRoute, path: "/sessions/$id/tree/$" }),
  createRoute({ getParentRoute, path: "/settings", component: AppSettings }),
]);
const routeTree = root.addChildren([
  pages,
  ...(import.meta.env.DEV
    ? [
        createRoute({
          getParentRoute: () => root,
          path: "/gallery",
          component: lazyRouteComponent(
            () => import("../gallery/Gallery.tsx"),
            "Gallery",
          ),
        }),
      ]
    : []),
]);

function makeRouter() {
  return createRouter({
    routeTree,
    history: appHistory(),
    trailingSlash: "preserve",
    caseSensitive: true,
    // Only page changes reset scroll (route.ts), not dialog or query moves.
    scrollRestoration: () => false,
  });
}

declare module "@tanstack/react-router" {
  interface Register {
    router: ReturnType<typeof makeRouter>;
  }
  interface HistoryState {
    settingsFrom?: Pick<Location, "pathname" | "search">;
  }
}

export function App() {
  const [router] = useState(makeRouter);
  return <RouterProvider router={router} />;
}
