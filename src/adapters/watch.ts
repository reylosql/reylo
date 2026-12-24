// reylo/adapters/watch: any client that keeps a query's result live (Standard Watch).
import type { StandardWatchV1 } from "../standard-watch.ts";
import { watching, type Watches } from "../watch.ts";

/** Reylo on a client that watches queries. */
export interface Reylo<W extends StandardWatchV1> extends Watches<W> {}

/**
 * Watches queries on a client with `~standard.watch`:
 *
 * ```ts
 * const live = reylo(client);
 * const user = live.watch(getUser, { id: 1 });
 * ```
 *
 * @preview A new release may change it.
 */
export const reylo = <W extends StandardWatchV1>(client: W): Reylo<W> => ({ watch: watching(client) });
