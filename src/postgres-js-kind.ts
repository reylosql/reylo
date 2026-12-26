// What reylo/adapters/postgres and reylo/adapters/kybersql share: a transaction on a client with
// postgres.js's API.
import { holding, type Around, type Kind } from "./adapter.ts";
import { going } from "./cancel.ts";
import { postgresJs as driver } from "./drivers-postgres.ts";
import { beginOrNest, postgres } from "./postgres-kind.ts";

/** Its own transaction, or its savepoint inside one. A reserved connection has neither. */
const around: Around = (c, f, gone, trying) => {
  const own = c.savepoint ?? c.begin;
  return own ? own.call(c, f) : beginOrNest((sql) => going(c.unsafe(sql)), () => f(c), gone, trying);
};

/** A transaction's client has savepoint(), and a reserved connection's release(). */
export const postgresJsKind = (): Kind => ({ ...postgres, driver, pipelines: true, lent: holding, within: (c) => typeof c.savepoint === "function", pool: (c) => typeof c.savepoint !== "function" && typeof c.release !== "function", begin: around, nest: around });
