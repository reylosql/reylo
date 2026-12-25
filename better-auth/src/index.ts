// @reylosql/better-auth: Better Auth on the app's Reylo handle. Better Auth writes its own
// statements, through Kysely; this sends them through `db`, on whichever driver that is, and keeps
// the tables they need in schema.sql.
import { readFile } from "node:fs/promises";
import { kyselyAdapter } from "@better-auth/kysely-adapter";
import type { BetterAuthOptions } from "better-auth";
import { Kysely } from "kysely";
import { dialectOf, dialects, type Handle } from "./dialect.ts";
import { fieldsOf } from "./fields.ts";
import { section, tables } from "./schema.ts";

export type { Handle } from "./dialect.ts";

export type Options = {
  /** Where `npx auth generate` keeps the tables, unless it is given `--output`. `reylo/schema.sql` by default. */
  readonly schema?: string;
  /** Names each table in the plural. */
  readonly usePlural?: boolean;
  readonly debugLogs?: NonNullable<Parameters<typeof kyselyAdapter>[1]>["debugLogs"];
};

/**
 * Better Auth's database, on a Reylo handle:
 *
 * ```ts
 * export const auth = betterAuth({ database: reyloAdapter(db) });
 * ```
 */
export function reyloAdapter(db: Handle, { schema = "reylo/schema.sql", ...options }: Options = {}) {
  const dialect = dialectOf(db), { type } = dialects[dialect];
  return (auth: BetterAuthOptions) => {
    const kysely = new Kysely<any>({ dialect: dialects[dialect].over(db, fieldsOf(auth, options.usePlural)) });
    // Better Auth looks an adapter up by the object itself, so it is added to and never copied.
    return Object.assign(kyselyAdapter(kysely, { ...options, type, transaction: !!db.transaction })(auth), {
      id: "reylo",
      async createSchema(auth: BetterAuthOptions, file = schema) {
        const before = await readFile(file, "utf8").catch(() => "");
        const after = section(before, await tables(auth, dialect, options.usePlural));
        return { path: file, code: after === before ? "" : after, overwrite: before !== "" };
      },
    });
  };
}
