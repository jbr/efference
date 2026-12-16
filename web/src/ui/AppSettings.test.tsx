// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, test, vi } from "vitest";
import { App } from "./App.tsx";
import { apiBase } from "../api/base.ts";
vi.mock("../session/entry.ts", () => ({
  useEntry: () => ({ kind: "session" }),
}));
vi.mock("./SessionView.tsx", () => ({
  SessionView: () => <div id="session" />,
}));
import { navigate } from "./route.ts";
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

test.each([
  "/sessions/settings-test/?other=1",
  "/sessions/settings-test/tree",
  "/sessions/settings-test/tree/inbox/",
  "/sessions/settings-test/tree/file%20one.md",
  "/settings",
])(
  "settings from %s keeps the background mounted and closes to the right page",
  async (path) => {
    history.replaceState(null, "", path);
    const values = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => values.set(key, value),
      removeItem: (key: string) => values.delete(key),
    });
    const show = vi.fn();
    const close = vi.fn();
    Object.defineProperty(HTMLDialogElement.prototype, "showModal", {
      configurable: true,
      value: show,
    });
    Object.defineProperty(HTMLDialogElement.prototype, "close", {
      configurable: true,
      value: close,
    });
    const scroll = vi.spyOn(window, "scrollTo").mockImplementation(() => {});
    const host = document.createElement("div");
    const root = createRoot(host);
    try {
      await act(async () => root.render(<App />));
      const background = host.querySelector("#session");
      expect(background).not.toBeNull();
      if (path !== "/settings") {
        expect(host.querySelector("dialog")).toBeNull();
        await act(async () => navigate("/settings"));
        expect(apiBase()).toBe("/sessions/settings-test");
        expect(host.querySelector("#session")).toBe(background);
      }
      expect(location.pathname + location.search).toBe("/settings");
      expect(show).toHaveBeenCalledOnce();
      expect(host.querySelector("h1")?.textContent).toBe("App settings");
      const licenses = host.querySelector<HTMLAnchorElement>(
        'a[href="/licenses"]',
      );
      expect(licenses?.target).toBe("_blank");
      expect(scroll).not.toHaveBeenCalled();
      await act(async () => {
        const back =
          path === "/settings"
            ? null
            : new Promise((resolve) =>
                window.addEventListener("popstate", resolve, { once: true }),
              );
        host.querySelector<HTMLButtonElement>("dialog button")!.click();
        await back;
      });
      expect(location.pathname + location.search).toBe(
        path === "/settings" ? "/" : path,
      );
      expect(host.querySelector("#session")).toBe(background);
      expect(host.querySelector("dialog")).toBeNull();
      expect(close).toHaveBeenCalledOnce();
    } finally {
      act(() => root.unmount());
      delete (HTMLDialogElement.prototype as unknown as { showModal?: unknown })
        .showModal;
      delete (HTMLDialogElement.prototype as unknown as { close?: unknown })
        .close;
    }
  },
);
