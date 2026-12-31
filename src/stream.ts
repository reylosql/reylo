// `db.stream()`: a query's rows a page at a time, through a cursor on a connection of its own. The
// cursor is SQL's (`declare`, then a `fetch` for each page) in a read-only transaction, so it asks
// nothing of a driver but a connection to itself.
import { named, placed, statementOf, type Options } from "./adapter.ts";
import type { RunOptions } from "./adapter-types.ts";
import { whileRunning } from "./cancel.ts";
import { fromTexts } from "./drivers-postgres.ts";
import type { AbortSignal, AnyClient } from "./definition.ts";
import type { Load } from "./postgres-live.ts";
import type { Given, Query } from "./query.ts";
import { encode, sent, type Driver, type Statement } from "./statement.ts";

/** What `db.stream()` takes after the parameters. */
export type StreamOptions = RunOptions & {
  /** How many rows each fetch asks for: by default 128, then as many as come to about 4 MB. */
  readonly pageSize?: number | undefined;
};

/** An adapter that streams a query's rows. */
export interface Streams {
  /**
   * The rows of a query that only reads and returns a list of them, a page at a time through a
   * cursor, on a connection taken from the pool until the last row, a `break` or an error.
   *
   * ```ts
   * for await (const user of db.stream(listUsers)) console.log(user.email);
   * ```
   */
  stream<Params, Row>(query: Query<Params, Row, "many", "postgres", any>, ...args: {} extends Params ? [params?: Given<Params>, options?: StreamOptions] : [params: Given<Params>, options?: StreamOptions]): AsyncIterable<Row>;
}

type Page = { rows: (string | null)[][]; fields: { name: string; dataTypeID: number }[]; /** Whether the client may name a column otherwise than the server does. */ renamed?: boolean };
/** A connection of the stream's own: a statement on it, each value the server's text, the cancel of the one it runs, and what gives it back. */
export type Lease = { ask(text: string, values?: unknown[]): Promise<Page>; cancel(): unknown; release(broken: boolean): unknown };

/** The rows the next fetch asks for, by the width of the last page's. */
const nextSize = (rows: Page["rows"]): number => {
  let width = 0;
  for (const row of rows) for (const value of row) width += 4 + (value?.length ?? 0);
  return Math.max(1, Math.min(8192, Math.floor((4194304 * rows.length) / width)));
};

/** A page's size, which goes into the text of a `fetch`: a whole number, in the 32 bits Postgres counts rows in. */
export function pageOf(pageSize: number | undefined): number | undefined {
  if (pageSize !== undefined && !(Number.isInteger(pageSize) && pageSize > 0 && pageSize < 2 ** 31)) throw new RangeError(`pageSize is a whole number of rows, 1 or more; got ${String(pageSize)}.`);
  return pageSize;
}

/** Refuses a query whose rows can't come a few at a time. */
export function streams(q: Statement): void {
  if (!q.readOnly || q.count !== undefined) throw new TypeError(`${q.source ?? "This query"}: stream() takes a query that only reads and returns a list of rows.`);
}

/** `stream()` on the connections `lend` takes from `client`, and `load`, which reads the catalog on another once the stream has given its own back. */
export const streaming = (driver: Driver, client: AnyClient, lend: (q: Statement<"postgres">, signal?: AbortSignal) => Promise<Lease>, load: Load) =>
  async function* stream(query: unknown, params?: unknown, options: Options & StreamOptions = {}): AsyncGenerator<any, void, undefined> {
    const q = statementOf(query, driver), { signal, pageSize } = options;
    streams(q);
    placed(q, params, options, "pageSize");
    pageOf(pageSize);
    const going = () => {
      if (signal?.aborted) throw signal.reason;
    };
    going();
    let on: Lease | undefined, asking = false, closing: Promise<void> | undefined;
    const ask = async (text: string, values?: unknown[]): Promise<Page> => {
      going();
      asking = true;
      try {
        return await whileRunning(on!.ask(text, values), signal, on!.cancel);
      } finally {
        asking = false;
      }
    };
    const close = () =>
      (closing ??= (async () => {
        // A cancel may land on the statement after the one it was meant for, this one.
        const undone = await on!.ask("rollback").catch(() => on!.ask("rollback")).catch(() => undefined);
        await on!.release(!undone);
      })());
    // An abort gives the connection back at once, though the loop's own code may be anywhere.
    const abort = () => void (on && !asking && close());
    try {
      const bound = encode(q, params);
      on = await lend(q, signal);
      signal?.addEventListener("abort", abort, { once: true });
      await q.before?.(async (text) => (await ask(text)).rows[0]![0], client, bound);
      await ask("begin read only");
      await ask(`declare reylo no scroll cursor for ${sent(q, bound.text)}`, bound.values);
      for (let size = pageSize ?? 128; ; ) {
        const { rows, fields, renamed } = await ask(`fetch ${size} from reylo`);
        const last = rows.length < size;
        // The connection goes back before the last page is read, which may take the app any time.
        if (last) await close();
        else if (!pageSize) size = nextSize(rows);
        for (const row of await fromTexts(q, rows, fields, client, async (text) => (closing ? load(text) : (await ask(text)).rows), bound, renamed)) {
          going();
          yield row;
        }
        if (last) return;
      }
    } catch (error) {
      throw signal?.aborted ? signal.reason : named(q, error);
    } finally {
      signal?.removeEventListener("abort", abort);
      if (on) await close();
    }
  };
