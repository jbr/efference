import { expect, it } from "vitest";
import { BEARER_DB, BEARER_KEY, BEARER_STORE } from "./api/bearer.ts";
import { workerUrl } from "./pwa.ts";
import worker from "../public/sw.js?raw";

it("matches the gate's shell routes offline, including global settings only", () => {
  const shell = new Function("self", `${worker}\nreturn isShellRoute;`)({
    location: new URL("https://host/sw.js"),
    addEventListener: () => {},
  });
  for (const path of ["/", "/settings", "/sessions/work/tree/a/"])
    expect(shell(path)).toBe(true);
  for (const path of [
    "/sessions/work/settings",
    "/settings/",
    "/gallery",
    "/probe",
  ])
    expect(shell(path)).toBe(false);
});

it("names the non-caching worker for the dev path only", () => {
  expect(workerUrl(true)).toBe("/sw.js");
  expect(workerUrl(false)).toBe("/sw.js?dev=1");
});

it("clamps notification-click targets to the worker's origin", () => {
  // The worker is served raw from public/, unbundled, so nothing imports it —
  // the pin is textual for the same reason the wire-bytes pins are: it fails
  // when the clamp is deleted, and is updated deliberately when it moves. The
  // push payload's `path` is the sender's choice; without the clamp an
  // absolute URL would carry `openWindow` off-origin.
  expect(worker).toContain("if (target.origin !== self.location.origin)");
});

it("reads the bearer where the page keeps it", () => {
  // Two spellings of one place, the page's module (api/bearer.ts) and this
  // unbundled worker, with nothing but this pin connecting them: a name that
  // drifts in either reads as no bearer stored, and the push repair fails
  // soft where nothing reports it.
  expect(worker).toContain(`const BEARER_DB = ${JSON.stringify(BEARER_DB)};`);
  expect(worker).toContain(
    `const BEARER_STORE = ${JSON.stringify(BEARER_STORE)};`,
  );
  expect(worker).toContain(`const BEARER_KEY = ${JSON.stringify(BEARER_KEY)};`);
  expect(worker).toContain("self.indexedDB.open(BEARER_DB)");
  expect(worker).toContain(".transaction(BEARER_STORE)");
  expect(worker).toContain(".get(BEARER_KEY)");
});

it("sends the bearer on each of the push repair's requests", () => {
  // `resubscribe` makes its own requests under the `/v1` gate
  // (docs/web-push.md): the key read, the new subscription, and the old
  // endpoint's removal. Each carries the stored bearer.
  const repair = worker.slice(worker.indexOf("async function resubscribe("));
  expect(repair.match(/\bfetch\(/g)).toHaveLength(3);
  expect(repair).toContain('fetch("/v1/push", { headers: credential })');
  expect(repair.match(/fetch\("\/v1\/push\/subscriptions"/g)).toHaveLength(2);
  expect(repair.match(/headers: \{ \.\.\.credential, /g)).toHaveLength(2);
  expect(repair).toContain(
    "token === null ? {} : { authorization: `Bearer ${token}` }",
  );
});

it("focuses the existing notification target and messages it, or opens a new window", async () => {
  const handlers = new Map<string, (event: unknown) => void>();
  const messages: unknown[] = [];
  const focused: string[] = [];
  const opened: string[] = [];
  const origin = "https://example.test";
  const path = "/sessions/work";
  const client = {
    url: origin + path,
    focus: () => {
      focused.push(path);
    },
    postMessage: (message: unknown) => {
      messages.push(message);
    },
  };
  let clients = [client];
  new Function("self", worker)({
    location: new URL(origin + "/sw.js?dev=1"),
    addEventListener: (name: string, handler: (event: unknown) => void) =>
      handlers.set(name, handler),
    clients: {
      matchAll: () => Promise.resolve(clients),
      openWindow: (url: string) => {
        opened.push(url);
      },
    },
  });
  let pending: Promise<unknown> | undefined;
  function tap() {
    handlers.get("notificationclick")?.({
      notification: { close() {}, data: { path } },
      waitUntil: (task: Promise<unknown>) => {
        pending = task;
      },
    });
    return pending;
  }
  await tap();
  expect(focused).toEqual([path]);
  expect(messages).toEqual([{ kind: "notification-open", path }]);
  expect(opened).toEqual([]);
  clients = [];
  await tap();
  expect(opened).toEqual([origin + path]);
  expect(messages).toHaveLength(1);
});
it("messages the window even when focusing it fails", async () => {
  // `WindowClient.focus()` can reject (iOS is the reported case) and can take
  // longer than the tap itself; either way the message is the part that makes
  // the page reconnect, so it must not sit behind a focus that never succeeds.
  const handlers = new Map<string, (event: unknown) => void>();
  const messages: unknown[] = [];
  const origin = "https://example.test";
  const path = "/sessions/work";
  const client = {
    url: origin + path,
    focus: () => Promise.reject(new Error("focus refused")),
    postMessage: (message: unknown) => {
      messages.push(message);
    },
  };
  new Function("self", worker)({
    location: new URL(origin + "/sw.js?dev=1"),
    addEventListener: (name: string, handler: (event: unknown) => void) =>
      handlers.set(name, handler),
    clients: {
      matchAll: () => Promise.resolve([client]),
      openWindow: () => Promise.resolve(null),
    },
  });
  let pending: Promise<unknown> | undefined;
  handlers.get("notificationclick")?.({
    notification: { close() {}, data: { path } },
    waitUntil: (task: Promise<unknown>) => {
      pending = task;
    },
  });
  // The delivery must still be a promise the event waits on; a refusal to
  // focus is not a reason to report the click as a failure.
  await pending;

  expect(messages).toEqual([{ kind: "notification-open", path }]);
});
