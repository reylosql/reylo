// reylo/adapters/mariadb-hyperdrive: the mariadb package where the server takes no prepared
// statement, as Cloudflare Hyperdrive takes none, and mariadb 2, which prepares none. Reylo writes
// each value into the statement itself (src/mysql-text.ts).
import { adapt } from "../adapter.ts";
import { mariadbKind } from "../mysql-kind.ts";
import { mariadbText } from "../mysql-text.ts";
import type { Client, Reylo, Transaction } from "./mariadb.ts";
export type { Client, Reylo, Transaction };

/**
 * Runs queries on a `mariadb` connection through Cloudflare Hyperdrive, or another server that
 * takes no prepared statement:
 *
 * ```ts
 * const db = reylo(await createConnection(hyperdrive));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client): Reylo => adapt(mariadbKind(mariadbText), client as never);
