// reylo/adapters/clickhouse: @clickhouse/client and @clickhouse/client-web.
import { adapt, type Kind } from "../adapter.ts";
import type { Runner } from "../adapter-types.ts";
import { clickhouse as driver } from "../drivers-clickhouse.ts";
import { readClickhouseError as readError } from "../query-error.ts";

/** A client of `@clickhouse/client` or `@clickhouse/client-web`. */
export type Client = { exec(params: any): PromiseLike<unknown>; query(params: any): PromiseLike<unknown>; insert(params: any): PromiseLike<unknown>; command(params: any): PromiseLike<unknown> };

const kind: Kind = { driver, readError };

/** Reylo on a ClickHouse client. */
export interface Reylo extends Runner<"clickhouse"> {}

/**
 * Runs queries on a ClickHouse client:
 *
 * ```ts
 * const db = reylo(createClient({ url: process.env.CLICKHOUSE_URL }));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client): Reylo => adapt(kind, client as never);
