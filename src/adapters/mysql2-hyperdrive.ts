// reylo/adapters/mysql2-hyperdrive: mysql2 where the server takes no prepared statement, as
// Cloudflare Hyperdrive takes none. Reylo writes each value into the statement itself
// (src/mysql-text.ts).
import { adapt, under } from "../adapter.ts";
import type { Drizzle } from "../adapter-types.ts";
import { mysql2Kind } from "../mysql-kind.ts";
import { mysql2Text } from "../mysql-text.ts";
import type { Client, Reylo, Transaction } from "./mysql2.ts";
export type { Client, Reylo, Transaction };

/**
 * Runs queries on a `mysql2` connection through Cloudflare Hyperdrive, or another server that takes
 * no prepared statement:
 *
 * ```ts
 * const db = reylo(await createConnection({ ...hyperdrive, disableEval: true }));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client | Drizzle<Client, "mysql">): Reylo => adapt(mysql2Kind(mysql2Text), under(client));
