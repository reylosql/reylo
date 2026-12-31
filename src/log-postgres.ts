// The `log` option on postgres.js (src/postgres.ts). Its own tracing channel names no client and no
// value but where a debug function is set, which puts the values in each error too, so a query is
// followed itself: each one, a transaction's `begin` and `commit` as well, passes through run().
import type { AnyClient } from "./definition.ts";
import type { Logger } from "./log.ts";

/** Where a query class of postgres.js's keeps each client's logger, by the options every query of the client's holds: a registered symbol, so that a copy of this module a dev server has loaded again finds it. */
const LOGGERS = /* @__PURE__ */ Symbol.for("reylo.log");

/** Hands `log` each statement of `c`'s once it has settled. Gives what stops it. */
export function logQueries(c: AnyClient, log: Logger): () => void {
  const queries = Object.getPrototypeOf((c as unknown as (strings: TemplateStringsArray) => object)`select 1`);
  let loggers: WeakMap<object, Logger> = queries[LOGGERS];
  if (!loggers) {
    Object.defineProperty(queries, LOGGERS, { value: (loggers = new WeakMap()) });
    const { run } = queries, own = loggers;
    queries.run = function (this: AnyClient) {
      const log = own.get(this["handler"]?.options);
      if (log) follow(this, log);
      return run.call(this);
    };
  }
  loggers.set(c["options"], log);
  return () => void loggers.delete(c["options"]);
}

function follow(q: AnyClient, log: Logger): void {
  const from = performance.now(), { resolve, reject } = q, one = (q: AnyClient) => ({ sql: q["built"]?.text ?? q["strings"].join("?"), values: q["built"]?.values ?? [] });
  const settled = (outcome: { rows?: number | undefined; error?: unknown }) => {
    const parts: AnyClient[] | undefined = q["parts"], all = (parts ?? [q]).map(one);
    log({ sql: all.map(({ sql }) => sql).join("; "), values: all.flatMap(({ values }) => values), ms: performance.now() - from, ...outcome });
  };
  q["resolve"] = (result: any) => (settled({ rows: result?.count ?? undefined }), resolve.call(q, result));
  q["reject"] = (error: unknown) => (settled({ error }), reject.call(q, error));
}
