// The page's credential (docs/web-bind.md): this browser's device token, which
// the sign-in view collects once the host approves, kept in IndexedDB and sent by `apiFetch`
// (api/http.ts) as `Authorization: Bearer` on every request. IndexedDB is origin-scoped, port
// included, so no other service on the same host can read it. It is also
// readable from the service worker, where `localStorage` is not: the worker's
// push-subscription repair (`resubscribe` in public/sw.js) authenticates with
// the same value, read under the same three names, and pwa.test.ts pins that
// the two spellings agree.
//
// One in-memory copy, read from storage once at boot before the first request
// (main.tsx), so attaching the header stays synchronous. Storage that is
// missing or throws (some private modes) leaves the memory copy working: the
// page stays signed in until it reloads.
//
// The copy is observable (`subscribe`): the app shows the sign-in view whenever
// none is held (ui/App.tsx), and the attention reporter sends nothing then
// (attention.ts). `apiFetch` is what clears it, when the host refuses the
// bearer a request carried.

/** The database, object store, and key the bearer is kept under. The worker
 * spells the same three (public/sw.js). */
export const BEARER_DB = "efference-auth";
export const BEARER_STORE = "credentials";
export const BEARER_KEY = "bearer";

/** How long boot, and a refused bearer's `clear`, wait for storage before going
 * on without it. IndexedDB answers in milliseconds, but an open that never
 * answers would otherwise leave the page unrendered; past this the page is
 * signed out, which the sign-in view repairs. */
export const LOAD_WAIT_MS = 3000;

/** Where the bearer persists: IndexedDB in the page, a stand-in in tests. */
export interface BearerBackend {
  read(): Promise<string | null>;
  write(value: string): Promise<void>;
  /** Delete the stored bearer if it is `value`, and answer with a different one
   * found in its place, or `null`. The comparison and the delete are one step:
   * another tab's write lands before both or after both. */
  eraseIf(value: string): Promise<string | null>;
}

export interface BearerStore {
  /** The held bearer, or `null` — what `apiFetch` reads on every request. */
  held(): string | null;
  /** Read storage into memory. Resolves once storage answers, fails, or
   * `ms` passes, and never rejects. */
  load(ms?: number): Promise<void>;
  /** Hold `value` and persist it. */
  store(value: string): Promise<void>;
  /** Give up the held bearer, which the host refused. The tabs of one browser
   * share storage, so another may have signed in since this one read it: a
   * different bearer found there is held in its place, and storage is erased
   * only of the refused one. Until storage answers, fails, or `LOAD_WAIT_MS`
   * passes, the refused bearer stays held, so that a page about to take another
   * tab's sign-in does not show its own sign-in view first. */
  clear(): Promise<void>;
  /** Call `listener` whenever the held bearer changes — from `store`, `clear`,
   * or a `load` that finds a different one — after `held()` reads the new
   * value. Returns the function that stops listening. */
  subscribe(listener: () => void): () => void;
}

/** A store over `backend`. Writes reach the backend in call order, so a clear
 * still in flight when a fresh sign-in stores its bearer cannot land after it;
 * and a load that answers after either leaves memory alone, since memory is
 * then the newer of the two, as a clear's answer does after a sign-in. */
export function bearerStore(backend: BearerBackend): BearerStore {
  let held: string | null = null;
  let changed = false;
  let writes: Promise<void> = Promise.resolve();
  /** The refused bearer a clear is out for, and that clear. */
  let clearing: { refused: string; done: Promise<void> } | null = null;
  const listeners = new Set<() => void>();
  const persist = (write: () => Promise<void>) => {
    writes = writes.then(write).catch(() => undefined);
    return writes;
  };
  /** What `answer` resolves to; `null` if it fails or takes longer than `ms`. */
  const within = async (answer: Promise<string | null>, ms: number) => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const value = await Promise.race([
      answer.catch(() => null),
      new Promise<null>((resolve) => {
        timer = setTimeout(() => resolve(null), ms);
      }),
    ]);
    clearTimeout(timer);
    return value;
  };
  /** Move the memory copy, and tell the listeners when it moved. */
  const hold = (next: string | null) => {
    if (held === next) return;
    held = next;
    for (const listener of [...listeners]) listener();
  };
  return {
    held: () => held,
    async load(ms = LOAD_WAIT_MS) {
      const value = await within(backend.read(), ms);
      if (!changed) hold(value);
    },
    // The write is queued before the listeners run, so a listener that stores or
    // clears in turn lands after it in storage, as it does in memory.
    store(value) {
      changed = true;
      const stored = persist(() => backend.write(value));
      hold(value);
      return stored;
    },
    clear() {
      const refused = held;
      if (refused === null) return Promise.resolve();
      // Requests refused together ask once.
      if (clearing?.refused === refused) return clearing.done;
      changed = true;
      const stored = new Promise<string | null>((resolve) => {
        void persist(async () => {
          try {
            resolve(await backend.eraseIf(refused));
          } catch {
            resolve(null);
          }
        });
      });
      const done = within(stored, LOAD_WAIT_MS).then((found) => {
        if (clearing?.done === done) clearing = null;
        if (held === refused) hold(found);
      });
      clearing = { refused, done };
      return done;
    },
    subscribe(listener) {
      // Wrapped, so one function subscribed twice is two subscriptions.
      const registered = () => listener();
      listeners.add(registered);
      return () => void listeners.delete(registered);
    },
  };
}

/** The browser's IndexedDB under the names above. `factory` is read inside
 * each call, so a context where touching `indexedDB` throws fails that call
 * rather than this module's load; and opening the database per call holds no
 * connection between the page's three uses of it: boot, a sign-in, a `401`. */
export function indexedDbBackend(
  factory: () => IDBFactory | undefined = () => globalThis.indexedDB,
): BearerBackend {
  async function run<T>(
    mode: IDBTransactionMode,
    act: (store: IDBObjectStore) => IDBRequest<T>,
  ): Promise<T> {
    const idb = factory();
    if (!idb) throw new Error("IndexedDB is unavailable");
    const db = await open(idb);
    try {
      return await new Promise<T>((resolve, reject) => {
        const transaction = db.transaction(BEARER_STORE, mode);
        const request = act(transaction.objectStore(BEARER_STORE));
        // A write has landed when its transaction completes, not when its
        // request succeeds.
        transaction.oncomplete = () => resolve(request.result);
        transaction.onerror = () => reject(transaction.error);
        transaction.onabort = () => reject(transaction.error);
      });
    } finally {
      db.close();
    }
  }
  return {
    async read() {
      const value = await run("readonly", (store) => store.get(BEARER_KEY));
      return typeof value === "string" ? value : null;
    },
    async write(value) {
      await run("readwrite", (store) => store.put(value, BEARER_KEY));
    },
    async eraseIf(value) {
      const found = await run<unknown>("readwrite", (store) => {
        const request = store.get(BEARER_KEY);
        // Made while the read's success is handled, so it is part of the same
        // transaction.
        request.onsuccess = () => {
          if (request.result === value) store.delete(BEARER_KEY);
        };
        return request;
      });
      return typeof found === "string" && found !== value ? found : null;
    },
  };
}

function open(idb: IDBFactory): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const request = idb.open(BEARER_DB, 1);
    request.onupgradeneeded = () =>
      request.result.createObjectStore(BEARER_STORE);
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

/** The page's bearer. */
export const bearer = bearerStore(indexedDbBackend());
