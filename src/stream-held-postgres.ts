// stream() of Reylo's own Postgres driver (src/postgres.ts): of a statement written in place, and on
// a transaction or a connection the app holds, where src/stream-postgres.ts takes one of the pool's.
import { named, statementOf } from "./adapter.ts";
import { fromTexts, jsFields, jsTexts, postgresJs } from "./drivers-postgres.ts";
import type { AnyClient } from "./definition.ts";
import { textOf } from "./postgres-values.ts";
import { cuttable, lendTurn, type Call, type Scope } from "./scope.ts";
import { encode, sent } from "./statement.ts";
import { pageOf, streams } from "./stream.ts";
import { outOfTurn } from "./turn-postgres.ts";

const keepText = (x: string) => x;
let cursors = 0;
/**
 * `stream()` on one connection, a transaction's or a reserved one's. In a transaction other
 * statements run between two pages: postgres.js gives a cursor a portal of its own there, but on a
 * reserved connection, where a transaction is Reylo's, and so is the cursor. Outside one, a reserved
 * connection's cursor has the connection until it ends.
 */
export const streamWithin = (c: AnyClient, call: Call, scope: Scope, nested: boolean) => (query: any, params?: any, options: { pageSize?: number; signal?: any } = {}): AsyncGenerator<any, void, undefined> => {
  const piece = typeof query?.cursor === "function", { pageSize: asked, signal } = (piece ? params : options) ?? {}, pageSize = pageOf(asked) ?? 128;
  const own = typeof c.savepoint !== "function";
  type Source = { readonly query: AnyClient; page(raw: any, from: AnyClient, load: (text: string) => Promise<any>): Promise<Iterable<unknown>> | Iterable<unknown> };
  async function* pages({ query, page }: Source, end: () => Promise<unknown>): AsyncGenerator<any, void, undefined> {
    // Of the connection itself: this stream has the turn it runs in.
    const load = async (text: string) => await jsTexts(c.unsafe(text)), signalled = (q: AnyClient) => (signal ? q.signal(signal) : q);
    if (own && nested) {
      const name = `reylo_${++cursors}`, free = scope.take({ end });
      let declared = false;
      try {
        await call(async () => await signalled(c`declare ${c.unsafe(name)} no scroll cursor for ${query}`), false, signal);
        declared = true;
        for (;;) {
          const fetched = c.unsafe(`fetch ${pageSize} from ${name}`), raw = await call(async () => await signalled(piece ? fetched : fetched.values().parsers(() => keepText).transform(false)), false, signal);
          yield* await page(raw, fetched, (text) => call(() => load(text)));
          if (raw.length < pageSize) return;
        }
      } finally {
        free();
        if (declared) await call(async () => await c.unsafe(`close ${name}`)).catch(() => {});
      }
    }
    const lent = own ? await lendTurn(call, scope)(signal, end) : undefined, free = lent ? () => {} : scope.take({ end });
    let failed: unknown;
    try {
      const cursor = signalled(query).cursor(pageSize)[Symbol.asyncIterator]();
      try {
        for (;;) {
          const next = async () => await cursor.next(), { done, value } = await (lent ? next() : call(next, false, signal));
          if (done) return;
          yield* await page(value, query, (text) => (lent ? load(text) : call(() => load(text))));
        }
      } finally {
        cursor.return();
      }
    } catch (error) {
      throw (failed = error);
    } finally {
      free();
      await lent?.give(true, failed);
    }
  }
  return cuttable(async function* (end) {
    if (signal?.aborted) throw signal.reason;
    try {
      if (piece) return yield* pages({ query: outOfTurn(query), page: (raw) => raw }, end);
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

/** The rows of a statement written in place. */
export async function* rows(statement: any, { pageSize = 128, signal }: { pageSize?: number; signal?: any } = {}): AsyncGenerator<any, void, undefined> {
  pageOf(pageSize);
  if (signal?.aborted) throw signal.reason;
  try {
    for await (const page of (signal ? statement.signal(signal) : statement).cursor(pageSize)) yield* page;
  } catch (error) {
    throw signal?.aborted ? signal.reason : error;
  }
}
