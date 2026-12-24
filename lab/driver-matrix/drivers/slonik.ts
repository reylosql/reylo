// Slonik against the shared local Postgres, with its own type parsers left on: the pool, a
// connection from pool.connect(), a transaction, a transaction inside it (a savepoint), and a
// connection inside BEGIN/COMMIT by hand, through reylo/adapters/slonik.
import { args, callbackTx, manualTx, notRun, requireFrom, runJob } from "../lib/harness.ts";

const a = args();
const meta = { pkg: "slonik", version: a.version!, target: "Postgres 14 (local)" };
const url = process.env.DM_PG_URL ?? "postgres://localhost:5432/postgres";

let slonik: any;
try {
  slonik = await import(requireFrom.resolve(a.pkg!));
} catch (e) {
  notRun(meta, `cannot load ${a.pkg}: ${(e as Error).message}`);
  process.exit(0);
}

await runJob(meta, async () => {
  const { createPool, sql } = slonik;
  const pool = await createPool(url, { maximumPoolSize: 10 });
  // A statement of the app's own, which Slonik takes only from its tag.
  const say = (c: any, text: string) => c.query(sql.unsafe(Object.freeze(Object.assign([text], { raw: Object.freeze([text]) }))));
  const begin = (fn: (t: any) => Promise<unknown>) => pool.transaction(fn);
  return {
    ...meta,
    dialect: "postgres",
    adapter: "slonik",
    count: async (tag) => pool.oneFirst(sql.unsafe`select count(*)::int as n from driver_matrix.scratch where tag = ${tag}`),
    shapes: [
      { name: "pool", kind: "async", scope: (fn) => fn(pool) },
      { name: "pool.connect(c)", kind: "async", scope: (fn) => pool.connect((c: any) => fn(c)) },
      {
        name: "pool.transaction(tx)",
        kind: "async",
        inTransaction: true,
        scope: (fn) => begin((t) => fn(t)),
        tx: callbackTx(begin, (t, fn) => t.transaction(fn)),
      },
      {
        name: "tx.transaction(sp) (savepoint)",
        kind: "async",
        inTransaction: true,
        scope: (fn) => begin((t) => t.transaction((sp: any) => fn(sp))),
        tx: callbackTx(
          (fn) => begin((t) => t.transaction(fn)),
          (sp, fn) => sp.transaction(fn),
        ),
      },
      {
        name: "pool.connect(c) in BEGIN/COMMIT",
        kind: "async",
        tx: manualTx({
          // A connection, held until its release.
          open: () =>
            new Promise((resolve, reject) => {
              const held = pool.connect((c: any) => new Promise<void>((done) => resolve({ client: c, release: () => (done(), held) })));
              held.catch(reject);
            }),
          begin: (c) => say(c, "BEGIN"),
          commit: (c) => say(c, "COMMIT"),
          rollback: (c) => say(c, "ROLLBACK"),
          exec: say,
        }),
      },
    ],
    close: () => pool.end(),
  };
});
