// reylo/adapters/mssql: the mssql package over tedious, for SQL Server.
// @ts-ignore -- the app's own package, an optional peer, which a checkout doesn't install
import sql from "mssql";
import { adapt, between, OPEN, type Kind } from "../adapter.ts";
import type { AsyncTransaction } from "../adapter-types.ts";
import { mssql as driver } from "../drivers-sqlserver.ts";
import type { AnyClient } from "../definition.ts";
import { readSqlserverError as readError } from "../query-error.ts";

/** An `mssql` ConnectionPool or Transaction. */
export type Client = { request(): unknown } & ({ connect(...args: any[]): unknown } | { begin(...args: any[]): unknown });

let savepoints = 0;
const say = (c: AnyClient) => (text: string) => c.request().batch(text);
const kind: Kind = {
  // Before version 8, which brought valueHandler, its tedious writes a varchar as the low byte of each character.
  driver: driver((sql as { TYPES: never }).TYPES, !(sql as { valueHandler?: unknown }).valueHandler),
  readError,
  serial: () => true,
  pool: (c) => typeof c.transaction === "function",
  async begin(c, f, gone) {
    if (typeof c.transaction !== "function") return kind.nest!(c, f, gone);
    const tx = c.transaction();
    await tx.begin();
    return between((sql) => tx[sql](), OPEN, () => f(tx), gone, () => {});
  },
  // A savepoint of SQL Server's has no release: it ends with the transaction.
  nest(c, f, gone) {
    const name = `reylo_${++savepoints}`;
    return between(say(c), [`save transaction ${name}`, undefined, `rollback transaction ${name}`], () => f(c), gone);
  },
  // Some errors undo the whole transaction, which the package marks on it.
  lost: (c) => (c._aborted ? 2 : 0),
};

/** Reylo on an `mssql` pool. */
export interface Reylo extends AsyncTransaction<"sqlserver"> {}
export type Transaction = AsyncTransaction<"sqlserver">;

/**
 * Runs queries on an `mssql` pool:
 *
 * ```ts
 * const db = reylo(await sql.connect(process.env.DATABASE_URL));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client): Reylo => adapt(kind, client as never);
