// stream() of Reylo's own Postgres driver (src/postgres.ts): of a statement written in place, and on
// a transaction or a connection the app holds, where src/stream-postgres.ts takes one of the pool's.
import { named, statementOf } from "./adapter.ts";
import { fromTexts, jsFields, jsTexts, postgresJs } from "./drivers-postgres.ts";
import type { AnyClient } from "./definition.ts";
import { textOf } from "./postgres-values.ts";
import { either } from "./cancel.ts";
import { cuttable, lendTurn, type Call, type Scope } from "./scope.ts";
import { encode, sent } from "./statement.ts";
import { pageOf, streams } from "./stream.ts";
import { outOfTurn, signalOf } from "./turn-postgres.ts";

const keepText = (x: string) => x;
let cursors = 0;
/**
 * `stream()` on one connection, a transaction's or a reserved one's. In a transaction other
 * statements run between two pages: postgres.js gives a cursor a portal of its own there, but on a
 * reserved connection, where a transaction is Reylo's, and so is the cursor. Outside one, a reserved
 * connection's cursor has the connection until it ends.
 */
export const streamWithin = (c: AnyClient, call: Call, scope: Scope, nested: boolean) => (query: any, params?: any, options: { pageSize?: number; signal?: any } = {}): AsyncGenerator<any, void, undefined> => {
  const piece = typeof query?.cursor === "function", { pageSize: asked, signal: by } = (piece ? params : options) ?? {}, signal = piece ? either(by, signalOf(query)) : by, pageSize = pageOf(asked) ?? 128;
  const own = typeof c.savepoint !== "function";
  /** A page of a cursor of Reylo's, its rows as the statement asked for them. */
  const asRows = (page: AnyClient) => (query.isRaw === "values" ? page["values"]() : query.isRaw ? page["raw"]() : page);
  type Source = { readonly query: AnyClient; page(raw: any, from: AnyClient, load: (text: string) => Promise<any>): Promise<Iterable<unknown>> | Iterable<unknown> };
  async function* pages({ query, page }: Source, end: () => Promise<unknown>): AsyncGenerator<any, void, undefined> {
    // Of the connection itself: this stream has the turn it runs in.
    const load = async (text: string) => await jsTexts(c.unsafe(text)), signalled = (q: AnyClient) => (signal ? q.signal(signal) : q);
    if (own && nested) {
      const name = `reylo_${++cursors}`, free = scope.take({ end });
      let declared = false, over: Promise<unknown> | undefined;
      const finish = () => (over ??= (free(), declared ? call(async () => await c.unsafe(`close ${name}`)).catch(() => {}) : Promise.resolve()));
      // The loop may be between two rows, and never ask for the next.
      const abort = () => void finish();
      signal?.addEventListener("abort", abort, { once: true });
      try {
        await call(async () => await signalled(c`declare ${c.unsafe(name)} no scroll cursor for ${query}`), false, signal);
        declared = true;
        for (;;) {
          const fetched = c.unsafe(`fetch ${pageSize} from ${name}`), raw = await call(async () => await signalled(piece ? asRows(fetched) : fetched.values().parsers(() => keepText).transform(false)), false, signal);
          for (const row of await page(raw, fetched, (text) => call(() => load(text)))) {
            if (signal?.aborted) throw signal.reason;
            yield row;
          }
          if (raw.length < pageSize) return;
        }
      } finally {
        signal?.removeEventListener("abort", abort);
        await finish();
      }
    }
    const lent = own ? await lendTurn(call, scope)(signal, end) : undefined, free = lent ? () => {} : scope.take({ end });
    let failed: unknown, over: unknown;
    const finish = () => (over ??= (free(), lent?.give(true, failed)));
    try {
      yield* paged(signalled(query).cursor(pageSize), signal, (next) => (lent ? next() : call(next, false, signal)), (raw) => page(raw, query, (text) => (lent ? load(text) : call(() => load(text)))), (reason) => ((failed = reason), finish()));
    } catch (error) {
      throw (failed = error);
    } finally {
      await finish();
    }
  }
  return cuttable(async function* (end) {
    if (signal?.aborted) throw signal.reason;
    try {
      if (piece) {
        // It runs here whichever client wrote it: on another's connection it would be no part of the transaction.
        if (query.strings.length) query.handler = c.unsafe("").handler;
        return yield* pages({ query: outOfTurn(query), page: (raw) => raw }, end);
      }
      const q = statementOf(query, postgresJs) as any;
      streams(q);
      // A cursor there lets nothing else run, the catalog's queries neither.
      if (own && !nested && q.live) throw new TypeError(`${q.source ?? "This query"}: a type of this query's is looked up in the catalog, which a stream on a reserved connection leaves no room for. Stream it on the client, or in a transaction.`);
      try {
        const bound = encode(q, params), statement = c.unsafe(sent(q, bound.text), bound.values.map((v) => c.typed(textOf(v), 705)), { prepare: true });
        yield* pages({
          query: own && nested ? statement : statement.values().parsers(() => keepText).transform(false),
          page(raw, from, load) {
            const { fields, renamed } = jsFields(c, q, from, raw);
            return fromTexts(q, Array.from(raw), fields, c, load, bound, renamed);
          },
        }, end);
      } catch (error) {
        throw named(q, error);
      }
    } catch (error) {
      throw signal?.aborted ? signal.reason : error;
    }
  });
};

/** A cursor of postgres.js's own, a page at a time. An abort ends it at once, though the loop may be between two rows and never ask for the next. */
async function* paged(pages: any, signal: any, ask: (next: () => Promise<any>) => Promise<any>, page: (raw: any) => Promise<Iterable<unknown>> | Iterable<unknown>, ended: (reason: unknown) => unknown = () => {}): AsyncGenerator<any, void, undefined> {
  const cursor = pages[Symbol.asyncIterator]();
  const abort = () => void (cursor.return(), ended(signal.reason));
  signal?.addEventListener("abort", abort, { once: true });
  try {
    for (;;) {
      const { done, value } = await ask(async () => await cursor.next());
      if (done) return;
      for (const row of await page(value)) {
        if (signal?.aborted) throw signal.reason;
        yield row;
      }
      if (signal?.aborted) throw signal.reason;
    }
  } finally {
    signal?.removeEventListener("abort", abort);
    cursor.return();
  }
}

/** The rows of a statement written in place. */
export async function* rows(statement: any, { pageSize = 128, signal }: { pageSize?: number; signal?: any } = {}): AsyncGenerator<any, void, undefined> {
  pageOf(pageSize);
  signal = either(signal, signalOf(statement));
  if (signal?.aborted) throw signal.reason;
  try {
    yield* paged((signal ? statement.signal(signal) : statement).cursor(pageSize), signal, (next) => next(), (raw) => raw);
  } catch (error) {
    throw signal?.aborted ? signal.reason : error;
  }
}
