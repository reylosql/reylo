// The ready-made `sql` of Reylo's own drivers: the database `DATABASE_URL` names, the one the type
// check reads unless the project file names another, opened by the first statement that runs on it.
// And what those drivers share of opening and closing.

/** `open()`, called the first time anything is asked of it. */
export function lazy<T extends object>(open: () => T): T {
  let opened: T | undefined;
  const it = (): any => (opened ??= open());
  return new Proxy((() => {}) as unknown as T, {
    apply: (_, __, args) => it()(...args),
    get: (_, key) => Reflect.get(it(), key),
    set: (_, key, value) => Reflect.set(it(), key, value),
    has: (_, key) => Reflect.has(it(), key),
    getPrototypeOf: () => Reflect.getPrototypeOf(it()),
  });
}

/** How long a connection stays open with nothing to run. A pool that is dropped without being closed, as a dev server's reload drops one, is empty that soon. */
export const IDLE_SECONDS = 30;

/** Cloudflare Workers, where a connection belongs to the request that opened it and no other may use it. */
const workers = (): boolean => (globalThis as { navigator?: { userAgent?: string } }).navigator?.userAgent === "Cloudflare-Workers";

/** `DATABASE_URL`, or the error that says it is unset. A `file` is a database with no connection. */
export function databaseUrl(subpath: string, file = false): string {
  if (!file && workers()) throw new TypeError(`On Cloudflare Workers a connection belongs to the request that opened it, so requests can't share the sql that ${subpath} exports. Make a client in the handler: new Database(env.HYPERDRIVE.connectionString).`);
  const url = (globalThis as { process?: { env?: Record<string, string | undefined> } }).process?.env?.["DATABASE_URL"];
  if (!url) throw new TypeError(`DATABASE_URL is not set, and the sql that ${subpath} exports connects to the database it names. Set it, or name another with new Database(url).`);
  return url;
}

/** What a client is opened with, a URL and options or options alone. A URL that is unset is refused, since a driver would read it as its own defaults (postgres.js as localhost). */
export function openedWith(args: readonly any[]): [url: string | undefined, options: any] {
  const [first, second] = args;
  if (typeof first === "object" && first !== null) return first instanceof URL ? [first.href, second] : [undefined, first];
  if (args.length && !first) throw new TypeError("new Database(url) was given no URL. Is its environment variable set?");
  return [first, second];
}

/** The error for a URL no part of which is repeated, since its password may be in any. */
export const unreadable = (): TypeError => new TypeError("The URL given to new Database() can't be read. In a password, #, /, ? and @ are written as %23, %2F, %3F and %40.");

/** Refuses another database's URL, a replica's too. */
export function checkUrl(url: unknown, schemes: RegExp, subpath: string): void {
  const scheme = typeof url === "string" ? /^([a-z][a-z0-9+]*):/i.exec(url)?.[1]?.toLowerCase() : undefined;
  if (scheme && scheme.length > 1 && !schemes.test(scheme)) throw new TypeError(`${subpath} takes no ${scheme}: URL. Import the class from the subpath of that database.`);
}

/** Every piece of `work`, holding a script open until all of them end: the connections they close hold none, and Node ends a script that still awaits with an error. */
export function held(work: () => Promise<unknown>[]): Promise<void> {
  const hold = setInterval(() => {}, 1 << 30);
  return Promise.all(work()).then(() => {}).finally(() => clearInterval(hold));
}
