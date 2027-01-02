// reylo/adapters/mariadb: the mariadb package, from its promise and its callback API.
import { adapt, type Kind } from "../adapter.ts";
import type { AsyncTransaction } from "../adapter-types.ts";
import type { AnyClient } from "../definition.ts";
import { mariadb, mariadbText } from "../drivers-mysql.ts";
import { mariadbKind } from "../mysql-kind.ts";
import type { Driver } from "../statement.ts";

/** A `mariadb` pool or connection, from `mariadb` or `mariadb/callback`. */
export type Client = { query(...args: any[]): unknown; batch(...args: any[]): unknown; escapeId(id: string): string };

/** The statements each connection has run, up to the 256 mariadb keeps prepared, by its `info`: a pool lends one connection as a new object each time. */
const ran = /* @__PURE__ */ new WeakMap<object, Set<string>>();
const held = (c: AnyClient): object => c.info ?? c;
const driver: Driver<"mysql"> = {
  ...mariadb,
  async run(c, q, bound) {
    try {
      return await mariadb.run!(c, q, bound);
    } finally {
      // One that failed as it ran is prepared too.
      const key = held(c);
      let texts = ran.get(key);
      if (!texts || texts.size > 255) ran.set(key, (texts = new Set()));
      texts.add(mariadbText(q, bound));
    }
  },
};
/** mariadb sends a statement it holds prepared at once, and any other's EXECUTE only when its PREPARE answers, so that a later one could overtake it. */
const kind: Kind = { ...mariadbKind(driver), serial: (c, q, bound) => !ran.get(held(c))?.has(mariadbText(q, bound)) };

/** Reylo on a `mariadb` pool or connection. */
export interface Reylo extends AsyncTransaction<"mysql"> {}
export type Transaction = AsyncTransaction<"mysql">;

/**
 * Runs queries on a `mariadb` pool or connection:
 *
 * ```ts
 * const db = reylo(createPool(process.env.DATABASE_URL));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client): Reylo => adapt(kind, client as never);
