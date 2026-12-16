// Streaming is an import, not a query method: an app that never calls it needs no cursor code.
import type { ParamsArg, Query } from "./index.ts";
import { checkedOut, isSignal, signalOf, type AbortSignal, type AnyClient as Client, type PgQueryClient, type QueryModule } from "./execute.ts";
import { appPackage, asText, fits, refuseBinary } from "./decode.ts";
import { errorsAt, MODULE } from "./query-internals.ts";

type PgPool = PgQueryClient & {
  readonly idleCount: number;
  connect(): Promise<{ release(destroy?: boolean): void; readonly neonConfig?: never }>;
};
type StreamOptions = { readonly signal?: AbortSignal | undefined; readonly pageSize?: number | undefined };
// An import declares NO_PARAMS (query-module.ts); defineQuery can know the list is empty
// even when P is unknown. All-optional parameters can still bind :signal or :pageSize.
type StreamArgs<P, Names> = [
  ...([Names] extends [readonly []] ? [] : [P] extends [Record<string, never>] ? [] : ParamsArg<P>),
  options?: StreamOptions,
];

type Page = { rows: (string | null)[][]; fields: { name: string; dataTypeID: number }[] | undefined };
type Cursor = {
  read(size: number, callback: (error: unknown, rows: Page["rows"], result?: Page) => void): void;
  close(): Promise<void>;
  on(event: "error", fail: (error: unknown) => void): void;
};
type CursorClass = new (text: string, values: readonly unknown[], options: { rowMode: "array"; types: typeof asText }) => Cursor;
let Cursor: CursorClass | undefined;

/** The pg Pool alone, not a Client or PoolClient whose other queries would queue behind the portal. */
function cursorPool(client: unknown): { connect(): Promise<Client> } | undefined {
  if (!client || typeof client !== "object" || !("Client" in client)) return;
  const pool = client as { Client: Client; idleCount?: number; connect(): Promise<Client> };
  const proto = pool.Client?.prototype;
  if (typeof pool.connect === "function" && typeof pool.idleCount === "number" && typeof proto?.getTypeParser === "function" && !("neonConfig" in proto)) return pool;
}

/** Aim for 4 MiB on the next fetch, using the last page's wire width. */
function nextSize(rows: Page["rows"]): number {
  const { Buffer } = globalThis as unknown as { Buffer: { byteLength(value: string): number } };
  let bytes = 0;
  for (const row of rows) for (const value of row) bytes += 4 + (value === null ? 0 : Buffer.byteLength(value));
  return Math.max(1, Math.min(8192, Math.floor(4194304 * rows.length / Math.max(bytes, 1))));
}

/** The cursor owns the checkout until it closes. close() queues behind a blocked read, so on
 * cancellation discard the checkout instead, even while the consumer is suspended at a yield. */
async function openCursor(client: Client, cursor: Cursor, signal: AbortSignal | undefined, module: QueryModule, named: (error: unknown) => unknown) {
  if (signal?.aborted) {
    client.release();
    throw signal.reason;
  }
  if (client.binary) {
    client.release();
    throw refuseBinary();
  }
  // A query_timeout timer on a custom submittable can fire after the checkout has gone back.
  if (client.pipeline || client.connectionParameters?.query_timeout || typeof client.connection?.execute !== "function") {
    client.release();
    throw new TypeError("stream() needs a pg Pool without pipeline or query_timeout.");
  }
  if (client.getTransactionStatus && client.getTransactionStatus() !== "I") {
    client.release(true);
    throw new TypeError("stream() needs an idle connection, not an open transaction.");
  }
  let released = false;
  let failure: { error: unknown } | undefined;
  let interrupt: ((error: unknown) => void) | undefined;
  function release(destroy = false) {
    if (released) return;
    released = true;
    signal?.removeEventListener("abort", abort);
    client.off("error", fail);
    client.release(destroy);
  }
  function fail(error: unknown) {
    if (released) return;
    failure = { error };
    interrupt?.(error);
    release(true);
  }
  function check() {
    if (signal?.aborted) throw signal.reason;
    if (failure) throw failure.error;
  }
  function abort() {
    fail(signal!.reason);
  }
  async function wait<T>(operation: Promise<T>) {
    try {
      const value = await new Promise<T>((resolve, reject) => {
        interrupt = reject;
        operation.then(resolve, reject);
      });
      check();
      return value;
    } catch (error) {
      release(true);
      throw error;
    } finally {
      interrupt = undefined;
    }
  }
  client.on("error", fail);
  cursor.on("error", fail);
  signal?.addEventListener("abort", abort, { once: true });
  try {
    // Check for a disconnected client even while waiting on a lock. SET LOCAL lasts only
    // until the rollback and costs no round trip on a read with no signal.
    if (signal) await wait(client.query("begin read only; set local client_connection_check_interval = '50ms'"));
    // Standard Query encodes values without a connection. Check this session's money locale
    // on the checkout itself, before the portal would block another query.
    if (module.runtime.before) await wait(module.runtime.before(client, module));
    check();
    client.query(cursor);
  } catch (error) {
    release(true);
    throw signal?.aborted && signal.reason === error ? error : named(error);
  }
  return {
    check,
    read(size: number) {
      check();
      // The promise form of read() loses the field metadata. Even the callback omits it
      // on a read past the end, where the driver returns just an empty array.
      return wait(new Promise<Page>((resolve, reject) => {
        cursor.read(size, (error, rows, result) => error ? reject(error) : resolve({ rows, fields: result?.fields }));
      }));
    },
    async close() {
      if (released) return;
      try {
        await wait(cursor.close());
        if (signal) await wait(client.query("rollback"));
      } finally {
        release();
      }
    },
  };
}

/**
 * Reads a many-row, read-only Postgres query through a cursor on a pg Pool. The app installs
 * pg-cursor alongside pg. Pass `{ pageSize, signal }` after the parameters, or directly after
 * the query if it takes none. A break or throw closes the cursor.
 */
export async function* stream<P, Row, Names extends readonly string[] = readonly string[]>(
  pool: PgPool,
  statement: Pick<Query<P, Row, "many", "postgres">, "dialect" | "cardinality" | "~reylo" | "~standard"> & { readonly params: Names },
  ...args: StreamArgs<NoInfer<P>, NoInfer<Names>>
): AsyncIterable<Row> {
  const module = (statement as { [MODULE]?: QueryModule & { named?: ReturnType<typeof errorsAt> } })?.[MODULE];
  if (!module) throw new TypeError("stream() takes a Reylo query.");
  const query = statement["~standard"].query;
  const where = module.source ? `${module.source}: ` : "";
  const named = module.named ?? errorsAt(where);
  const columns = module.columns;
  if (module.readOnly !== true || query.dialect !== "postgres" || query.cardinality !== "many" || !columns) throw new TypeError(`${where}stream() takes a read-only, many-row Postgres query with known columns.`);
  const pg = cursorPool(pool);
  if (!pg) throw new TypeError(`${where}stream() takes a pg Pool.`);
  const hasParams = module.params.length > 0;
  if (!hasParams && args.length > 1) throw new TypeError(`${where}For a query without parameters, pass options directly after the query.`);
  const params = hasParams ? args[0] : undefined;
  const options = (hasParams ? args[1] : args[0]) as StreamOptions | undefined;
  if (isSignal(params)) throw new TypeError(`${where}Pass { signal } after the parameters, not an AbortSignal in their place.`);
  if (params !== null && typeof params === "object") {
    for (const key of ["signal", "pageSize"]) {
      if (Object.hasOwn(params, key) && !module.params.includes(key)) throw new TypeError(`${where}Pass ${key} in the options after the parameters, not among them.`);
    }
  }
  if (options !== undefined && (!options || typeof options !== "object" || isSignal(options) || Object.keys(options).some((key) => key !== "signal" && key !== "pageSize"))) {
    throw new TypeError(`${where}The options for stream() are { pageSize, signal }.`);
  }
  const signal = signalOf({ signal: options?.signal });
  if (signal?.aborted) throw signal.reason;
  const pageSize = options?.pageSize;
  // A zero row count in the Postgres protocol means *all* rows.
  if (pageSize !== undefined && (!Number.isInteger(pageSize) || pageSize < 1 || pageSize > 8192)) throw new RangeError(`${where}pageSize must be an integer from 1 to 8192.`);
  let values;
  try {
    values = query.encode(params);
  } catch (error) {
    throw named(error);
  }
  Cursor ??= appPackage<CursorClass>("pg-cursor", "Reylo streams on a pg Pool with the app's own pg-cursor package");
  const cursor = new Cursor(query.text, values, { rowMode: "array", types: asText });
  if (signal?.aborted) throw signal.reason;
  const client = await checkedOut(pg.connect(), signal, (c) => c.release());
  const connection = await openCursor(client, cursor, signal, module, named);
  try {
    let size = pageSize ?? 128;
    let first = true;
    for (;;) {
      const { rows, fields } = await connection.read(size);
      // A short page arrives after ReadyForQuery. End the transaction before the consumer can pause.
      const done = rows.length < size;
      if (done) await connection.close();
      if (first) {
        // No catalog query can run on this checkout while the portal is open. Refuse a
        // type its oid cannot verify, rather than decode a changed column by its old type.
        if (!fields || fields.length !== columns.length || fields.some(({ name, dataTypeID: oid }, i) => name !== columns[i]![0] || !fits({ name, oid }, columns[i]!, true))) {
          throw new TypeError(`${where}stream() needs unchanged columns of built-in Postgres types.`);
        }
        first = false;
      }
      if (!rows.length) return;
      let decoded;
      try {
        decoded = query.decode(rows);
      } catch (error) {
        throw named(error);
      }
      for (const row of decoded) {
        connection.check();
        yield row;
      }
      connection.check();
      if (done) return;
      size = pageSize ?? nextSize(rows);
    }
  } finally {
    await connection.close();
  }
}
