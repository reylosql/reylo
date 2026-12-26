// @reylosql/better-auth: Better Auth on the app's Reylo handle. Better Auth's own Kysely adapter
// writes its statements; this runs them through `db`, on whichever driver that is, and adds the
// tables they need to schema.sql.
import { kyselyAdapter } from "@better-auth/kysely-adapter";
import type { BetterAuthOptions, DBAdapter } from "better-auth";
import { Kysely } from "kysely";
import { dialectOn, targetOf, type Handle } from "./dialect.ts";
import { fieldsOf } from "./fields.ts";

export type { Handle } from "./dialect.ts";

export type Options = {
  /** The file `npx auth generate` adds the tables to, unless it is given `--output`: `reylo/schema.sql` by default. */
  readonly schema?: string | undefined;
  /** Logs what Better Auth asks of the adapter. */
  readonly debugLogs?: NonNullable<Parameters<typeof kyselyAdapter>[1]>["debugLogs"];
};

/**
 * Better Auth's database, on a Reylo handle:
 *
 * ```ts
 * export const auth = betterAuth({ database: reyloAdapter(db) });
 * ```
 */
export function reyloAdapter(db: Handle, { schema = "reylo/schema.sql", debugLogs }: Options = {}): (auth: BetterAuthOptions) => DBAdapter<BetterAuthOptions> {
  const target = targetOf(db), { type, transacts } = target;
  return (auth) => {
    const fields = fieldsOf(auth);
    const on = (db: Handle, held: boolean) => kyselyAdapter(new Kysely<any>({ dialect: dialectOn(target, db, fields, held) }), { debugLogs, type, transaction: transacts && !held })(auth);
    // Better Auth looks an adapter up by the object itself, so it is added to and never copied.
    const adapter = Object.assign(on(db, false), {
      id: "reylo",
      // Loaded where it is asked for, so that an app's bundle holds none of it.
      async createSchema(auth: BetterAuthOptions, file = schema) {
        return (await import("./schema.ts")).schemaFile(file, auth, target, db);
      },
    });
    // Better Auth's work runs inside Reylo's own callback, so that a query a hook makes on `db`,
    // where that is the one connection the transaction holds, is refused rather than left waiting.
    if (transacts && !target.say) adapter.transaction = (work) => db.transaction!((tx) => work(on(tx, true)));
    return adapter;
  };
}
