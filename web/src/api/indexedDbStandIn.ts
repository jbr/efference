// A stand-in for the browser's IndexedDB in tests, which run without one: the
// part api/bearer.ts uses, over one object store kept in memory. Requests answer
// asynchronously and a transaction completes once its requests have, so a
// request made from another's `onsuccess` belongs to the same transaction.
// Transactions run one at a time in the order they were opened, which is what the
// engine guarantees between readwrite ones over the same store.

/** A database holding `values`, which the test can read and change as another
 * tab would. */
export function indexedDbStandIn(values: Map<string, unknown>): IDBFactory {
  let turn: Promise<void> = Promise.resolve();

  function transaction() {
    const queue: (() => void)[] = [];
    const request = <T>(answer: () => T) => {
      const made = {
        result: undefined as T | undefined,
        onsuccess: null as (() => void) | null,
      };
      queue.push(() => {
        made.result = answer();
        made.onsuccess?.();
      });
      return made;
    };
    const store = {
      get: (key: string) => request(() => values.get(key)),
      put: (value: unknown, key: string) =>
        request(() => void values.set(key, value)),
      delete: (key: string) => request(() => void values.delete(key)),
    };
    const opened = {
      objectStore: () => store,
      oncomplete: null as (() => void) | null,
    };
    turn = turn.then(async () => {
      for (let next = queue.shift(); next; next = queue.shift()) {
        next();
        await Promise.resolve();
      }
      opened.oncomplete?.();
    });
    return opened;
  }

  const factory = {
    open() {
      const opening = {
        result: { transaction, close() {} },
        onsuccess: null as (() => void) | null,
      };
      queueMicrotask(() => opening.onsuccess?.());
      return opening;
    },
  };
  return factory as unknown as IDBFactory;
}
