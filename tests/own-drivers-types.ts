import { Database as P, type Transaction as PT } from "../src/postgres.ts"; import { Database as M, type Transaction as MT } from "../src/mysql.ts"; import { DatabaseSync as S, type Transaction as ST } from "../src/sqlite.ts"; import type { Query } from "../src/index.ts";
declare const p: P, m: M, s: S, q: Query<{ id: number }, { id: number; name: string }, "maybeOne", any, any>;
async function pg(tx: PT) { const r: { id: number; name: string } | null = await tx.run(q as Query<{ id: number }, { id: number; name: string }, "maybeOne", "postgres", any>, { id: 1 }); const [x] = await tx<{ n: number }[]>`select 1 as n ${tx`where true`} ${tx("name")}`; const n: number | undefined = x?.n; return [r, n]; }
async function my(tx: MT) { const [x] = await tx<{ n: number }[]>`select 1 as n where id in ${tx([1])}`; const n: number | undefined = x?.n; return n; }
function lite(tx: ST) { const n: number = tx`delete from t`.count; return n; }
export async function f() {
  await pg(p); await p.transaction(pg); await p.transaction({ isolationLevel: "serializable", deferrable: true, retries: 3 }, pg); { await using tx = await p.transaction({ readOnly: true }); await pg(tx); await tx.commit(); await tx.savepoint(pg); }
  await my(m); await m.transaction(my); { await using tx = await m.transaction(); await my(tx); await tx.commit(); } { using c = await m.reserve(); await my(c); await c.query("select 1"); }
  lite(s); s.transaction(lite); { using tx = s.transaction({ readOnly: true }); lite(tx); tx.commit(); tx.prepare("select 1"); }
  // @ts-expect-error a level that is none
  await p.transaction({ isolationLevel: "snapshot" }, pg);
  // @ts-expect-error Postgres alone defers one
  await m.transaction({ deferrable: true }, my);
  // @ts-expect-error a transaction handed over can't run again
  await p.transaction({ retries: 3 });
  // @ts-expect-error SQLite answers at once
  s.transaction(async () => {});
  // @ts-expect-error of the parameter alone, and of no other signature: TS2322
  await p.run(q as Query<{ id: number }, { id: number }, "one", "postgres", any>, { id: "1" });
}
