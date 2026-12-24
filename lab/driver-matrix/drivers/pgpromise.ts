// pg-promise against the shared local Postgres: the db object, a task, a tx, and a nested tx
// (pg-promise runs a tx inside a tx as a savepoint), and a task inside BEGIN/COMMIT by hand, through
// reylo/adapters/pg-promise.
import { args, callbackTx, manualTx, notRun, requireFrom, runJob } from "../lib/harness.ts";

const a = args();
const meta = { pkg: "pg-promise", version: a.version!, target: "Postgres 14 (local)" };
const url = process.env.DM_PG_URL ?? "postgres://localhost:5432/postgres";

let pgPromise: any;
try {
  pgPromise = requireFrom(a.pkg!);
} catch (e) {
  notRun(meta, `cannot load ${a.pkg}: ${(e as Error).message}`);
  process.exit(0);
}

await runJob(meta, async () => {
  const pgp = pgPromise();
  const db = pgp({ connectionString: url, max: 10 });
  const begin = (fn: (t: any) => Promise<unknown>) => db.tx(fn);
  return {
    ...meta,
    dialect: "postgres",
    adapter: "pg-promise",
    count: async (tag) => (await db.one("select count(*)::int as n from driver_matrix.scratch where tag = $1", [tag])).n,
    shapes: [
      { name: "db", kind: "async", scope: (fn) => fn(db) },
      { name: "db.task(t)", kind: "async", scope: (fn) => db.task((t: any) => fn(t)) },
      {
        name: "db.tx(t)",
        kind: "async",
        inTransaction: true,
        scope: (fn) => begin((t) => fn(t)),
        tx: callbackTx(begin, (t, fn) => t.tx(fn)),
      },
      {
        name: "t.tx(t2) (savepoint)",
        kind: "async",
        inTransaction: true,
        scope: (fn) => begin((t) => t.tx((t2: any) => fn(t2))),
        tx: callbackTx(
          (fn) => begin((t) => t.tx(fn)),
          (t2, fn) => t2.tx(fn),
        ),
      },
      {
        name: "db.task(t) in BEGIN/COMMIT",
        kind: "async",
        tx: manualTx({
          // A task, held open until its release.
          open: () =>
            new Promise((resolve, reject) => {
              const task = db.task((t: any) => new Promise<void>((done) => resolve({ client: t, release: () => (done(), task) })));
              task.catch(reject);
            }),
          begin: (t) => t.none("BEGIN"),
          commit: (t) => t.none("COMMIT"),
          rollback: (t) => t.none("ROLLBACK"),
          exec: (t, sql) => t.none(sql),
        }),
      },
    ],
    close: () => pgp.end(),
  };
});
