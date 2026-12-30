// What Reylo's own drivers do about a connection that is gone, which happens most to one that stood
// idle: a server restarts, a serverless database goes to sleep, a cloud function wakes from a pause.
import type { AnyClient } from "./definition.ts";

/** No connection, one lost, and a server that is starting, stopping or full, by the code of each. */
const UNREACHABLE = /^(CONNECT|ECONN|ENOTFOUND|EPIPE|ETIMEDOUT|EHOSTUNREACH|ENETUNREACH|PROTOCOL_CONNECTION_LOST|POOL_CLOSED|57P0[1-5]|08\w{3}|53300|ER_CON_COUNT_ERROR|ER_TOO_MANY_USER_CONNECTIONS|ER_CLIENT_INTERACTION_TIMEOUT|ER_SERVER_SHUTDOWN)/;
/** Those of a connection that had been made. */
const LOST = /^(CONNECTION_CLOSED|ECONNRESET|EPIPE|PROTOCOL_CONNECTION_LOST|57P0[125]|08006|ER_CLIENT_INTERACTION_TIMEOUT|ER_SERVER_SHUTDOWN)/;
/** What mysql2 says, with no code, of a statement for a connection that has closed. */
const CLOSED = /^Can't add new command when connection is in closed state/;

export const codeOf = (error: any): string => String(error?.code ?? error?.cause?.code ?? "");
/** Whether an error says something of the server or the way to it, and nothing of the statement. */
export const unreachable = (error: any): boolean => UNREACHABLE.test(codeOf(error)) || CLOSED.test(error?.message);
/** Whether an error says that the connection a statement was sent on is gone. */
export const lost = (error: any): boolean => LOST.test(codeOf(error)) || CLOSED.test(error?.message);

/** Between a half and one, so that two callers that failed together don't try again together. Off the clock, since Next.js refuses Math.random() and Date.now() in a page it prerenders. */
export const jitter = (): number => 0.5 + ((performance.now() * 1000) % 1) / 2;

/** A connection that was already gone says so at once. One that closes under a read that has run for longer may have been closed to stop it. */
const AT_ONCE_MS = 1000;

/** `methods`, whose run() and try() send a query once more where its connection turned out to be gone. Only one that Reylo knows to read alone, since nothing tells whether a write got through. */
export function steady<M extends { run: any; try: any }>(methods: M): M {
  const again = (method: "run" | "try") => (query: any, ...rest: unknown[]) => {
    const send = () => methods[method](query, ...rest);
    if (query?.readOnly !== true) return send();
    const from = performance.now(), retry = (error: unknown) => lost(error) && performance.now() - from <= AT_ONCE_MS;
    // try() hands some errors back, and throws the rest.
    return send().then(
      (result: any) => (method === "try" && retry(result.error) ? send() : result),
      (error: unknown) => {
        if (!retry(error)) throw error;
        return send();
      },
    );
  };
  return { ...methods, run: again("run"), try: again("try") };
}

/** As the module loads: a test that puts its own clock in place later stops no connection. */
export const later = setTimeout;
/** Has a pool of mysql2's wait for a server that is full, as postgres.js does, for as long as it waits for one to answer. mysql2 fails the statement at once. Gives those still waiting for a connection, which closing the pool has to wait for: mysql2 has not heard of them. */
export function patient(pool: AnyClient): Set<Promise<unknown>> {
  const core = pool["pool"], ask = core.getConnection.bind(core), limit = core.config.connectionConfig.connectTimeout;
  const asking = new Set<Promise<unknown>>();
  core.getConnection = (answered: (error: any, connection?: unknown) => void) => {
    const { promise, resolve } = Promise.withResolvers<void>();
    asking.add(promise);
    const done = (error: any, connection?: unknown) => {
      try {
        answered(error, connection);
      } finally {
        asking.delete(promise);
        resolve();
      }
    };
    const from = performance.now();
    const attempt = (n: number): void =>
      ask((error: any, connection: unknown) => {
        const wait = 20 * 2 ** Math.min(n, 5) * jitter();
        if (error && /^(ER_CON_COUNT_ERROR|ER_TOO_MANY_USER_CONNECTIONS)$/.test(error.code) && performance.now() - from + wait < limit) setTimeout(attempt, wait, n + 1);
        else done(error, connection);
      });
    // mysql2 reads Date.now() as it makes a connection, which Next.js refuses in a page it prerenders: one is made after this tick, when that is over.
    core._freeConnections?.length ? attempt(0) : later(attempt, 0, 0);
  };
  return asking;
}
