// reylo/kybersql: kybersql, whose clients have postgres.js's API and watch queries.
import { adapt, type Kind } from "../adapter.ts";
import type { AsyncTransaction } from "../adapter-types.ts";
import { postgresJs as driver } from "../drivers-postgres.ts";
import { postgres } from "../postgres-kind.ts";
import type { StandardWatchV1 } from "../standard-watch.ts";
import type { Streams } from "../stream.ts";
import { streamPostgresJs } from "../stream-postgres.ts";
import { watching, type Watches } from "../watch.ts";

/** The client kybersql returns, or a transaction's. */
export type Client = { unsafe(text: string, params?: any[]): PromiseLike<unknown[]>; typed: unknown };

const kind: Kind = { ...postgres, driver, pool: (c) => typeof c.savepoint !== "function", begin: (c, f) => (c.savepoint ?? c.begin).call(c, f), nest: (c, f) => c.savepoint(f) };

/** Reylo on a kybersql client. */
export interface Reylo<W extends StandardWatchV1<"postgres">> extends AsyncTransaction<"postgres">, Streams, Watches<W> {}
export type Transaction = AsyncTransaction<"postgres">;

/**
 * Runs, streams and watches queries on a kybersql client:
 *
 * ```ts
 * const db = reylo(kybersql());
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = <W extends Client & StandardWatchV1<"postgres">>(client: W): Reylo<W> => ({ ...adapt(kind, client as never), stream: streamPostgresJs(client as never), watch: watching(client) });
