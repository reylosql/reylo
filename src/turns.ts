// The runs on one connection, in the order they were called.
const last = /* @__PURE__ */ new WeakMap<object, Promise<unknown>>();

/**
 * `run`, once every run called on the connection `key` before it has ended. With none under way it
 * begins at once, so that what the app calls on the connection next, its own rollback() too, follows it.
 */
export function inTurn<T>(key: object, run: () => Promise<T>): Promise<T> {
  const before = last.get(key);
  const mine = before ? before.then(run) : run();
  const ended: Promise<void> = mine.then(() => {}, () => {}).then(() => void (last.get(key) === ended && last.delete(key)));
  last.set(key, ended);
  return mine;
}
