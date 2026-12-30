// What Reylo's own drivers add to an adapter's methods: another tool's Standard Query, a transaction
// that is the driver's own client too, and one the app ends itself. It is apart from src/adapter.ts
// so that an app on an adapter sends none of it.
import { fail, inTurn, OPEN, opened, outside, refuseWaiting, savepoint, syncMethods, TransactionError, undoneWhole, type Start, type SyncLevel, type SyncTools, type Tools } from "./adapter.ts";
import type { AnyClient } from "./definition.ts";
import { MODULE } from "./query-internals.ts";
import { noted, Scope, scoped, type Call } from "./scope.ts";
import type { StandardQueryV1 } from "./standard-query.ts";
import type { Driver } from "./statement.ts";

/** A Standard Query's statement and its mappings (src/standard-query.ts). */
type Foreign = StandardQueryV1.Query<any>;
/** The statement of a Standard Query that another tool made, which carries none of Reylo's, for the database `d`'s client runs. */
function foreign(query: any, d: Driver): Foreign | undefined {
  const standard: Foreign | undefined = query?.[MODULE] ? undefined : query?.["~standard"]?.query;
  if (standard && standard.dialect !== d.dialect) throw new TypeError(`This query is written for ${standard.dialect}, and this is ${d.label}.`);
  return standard;
}

type Own = {
  /** Runs another tool's Standard Query: its statement with `encode`'s values, and `decode` of the rows read raw. */
  readonly standard: (c: AnyClient, query: Foreign, input: unknown) => Promise<unknown>;
  /** What the app is given of a transaction, or of a connection it holds, from the connection and the methods on it. */
  readonly dress: (connection: AnyClient, methods: any, call: Call, scope: Scope, nested: boolean) => any;
};

export const ownMethods =
  ({ standard, dress }: Own) =>
  ({ kind, level, methods, kept }: Tools): any => {
    const scope = new Scope(!!level.queue), nested = !!level.parent;
    scope.last = (f) => outside(() => inTurn(level, true, () => f(level.client)));
    scope.busy = level.busy;
    const call: Call = async (f, alone = nested && !kind.pipelines, signal) => {
      scope.free(alone);
      return noted(
        kept(
          inTurn(level, alone, async () => {
            try {
              return await f(level.client);
            } catch (error) {
              // A refusal of Reylo's own, before anything was sent, ends nothing.
              if (error instanceof TypeError || error instanceof TransactionError || error === signal?.reason) throw error;
              await (nested ? fail(kind, level, error) : refuseWaiting(kind, level, error, false));
              throw error;
            }
          }, signal),
        ),
      );
    };
    const own = {
      ...methods,
      async run(query: unknown, ...rest: unknown[]): Promise<any> {
        const other = foreign(query, kind.driver);
        if (other) return call((c) => standard(c, other, rest[0]));
        scope.free();
        return noted(methods.run(query, ...rest));
      },
      async try(query: unknown, ...rest: unknown[]) {
        // On Postgres it runs in a transaction inside this one.
        scope.free(!!kind.aborts);
        if (!foreign(query, kind.driver)) return noted(methods.try(query, ...rest));
        try {
          // As an adapter's try() runs a statement whose failure would end the transaction.
          return { value: await (kind.aborts && level.queue ? methods.transaction((tx: any) => tx.run(query, ...rest)) : own.run(query, ...rest)) };
        } catch (error) {
          const read = kind.readError(error);
          if (!read) throw error;
          return { error: read };
        }
      },
      async transaction(...args: unknown[]) {
        scope.free(true);
        return methods.transaction(...args);
      },
    };
    return level.queue ? scoped(dress(level.client, own, call, scope, nested), scope) : own;
  };

/** What a held transaction of a database that answers at once needs to know of the ones inside it. */
type Nested = SyncLevel & { inner?: Nested | undefined };
const levels = /* @__PURE__ */ new WeakMap<object, Nested>();
const NOT_ENDED = "A transaction opened inside this one has not ended.";

type SyncOwn = {
  readonly standard: (c: AnyClient, query: Foreign, input: unknown) => unknown;
  /** What the app is given, from its connection and its methods. `call` runs a statement of the app's own, and refuses one made beside an open transaction, or after its own has ended. */
  readonly dress: (c: AnyClient, methods: any, call: <T>(f: () => T) => T, nested: boolean) => any;
};

export const ownSyncMethods =
  ({ standard, dress }: SyncOwn) =>
  ({ kind, client, level, methods, ready }: SyncTools): any => {
    const say = (sql: string) => kind.say!(client, sql);
    const call = <T>(f: () => T): T => {
      ready();
      try {
        return f();
      } catch (error) {
        undoneWhole(kind, client, level, error);
        throw error;
      }
    };
    const other = (query: unknown, params: unknown): (() => unknown) | undefined => {
      const q = foreign(query, kind.driver);
      return q && (() => call(() => standard(client, q, params)));
    };
    const run = (query: unknown, params?: unknown) => (other(query, params) ?? (() => methods.run(query, params)))();
    const attempt = (query: unknown, params?: unknown) => {
      const send = other(query, params);
      if (!send) return methods.try(query, params);
      try {
        return { value: send() };
      } catch (error) {
        const read = kind.readError(error);
        if (!read) throw error;
        return { error: read };
      }
    };
    /** The ones inside it go with it. */
    const finish = (around: Nested) => {
      for (let one = around.inner; one; one = one.inner) one.ended = true;
    };
    const transaction = (f: (tx: any) => unknown, start?: Start) =>
      methods.transaction((tx: any) => {
        const mine = levels.get(tx)!;
        try {
          const result = f(tx);
          // Its work would be committed with this one's, though nobody has.
          if (mine.open) throw new TransactionError(NOT_ENDED);
          return result;
        } finally {
          finish(mine);
        }
      }, start);
    /** A transaction the app ends itself, by one of the two calls it is given beside it. */
    const hold = (start?: Start) => {
      ready();
      const held: Nested = { parent: level }, around = level as Nested;
      const outermost = !level.parent && opened(say, start?.readOnly);
      const [first, keep, ...undo] = outermost ? OPEN : savepoint();
      if (first) say(first);
      level.open = true;
      around.inner = held;
      const over = () => {
        if (held.ended) throw new TransactionError("This transaction has ended.");
      };
      const ended = () => {
        held.ended = true;
        level.open = false;
        around.inner = undefined;
      };
      const back = () => undo.forEach((sql) => say(sql!));
      return {
        tx: syncMethods(kind, client, held),
        ended: () => !!held.ended,
        rollback() {
          over();
          finish(held);
          ended();
          if (!held.dead?.gone) back();
        },
        commit() {
          over();
          if (held.open) throw new TransactionError(NOT_ENDED);
          ended();
          if (held.dead?.gone) throw new TransactionError("This transaction was rolled back: a statement in it failed.", { cause: held.dead.error });
          try {
            say(keep!);
          } catch (error) {
            back();
            throw error;
          }
        },
      };
    };
    const dressed = dress(client, { ...methods, run, try: attempt, transaction, hold }, call, !!level.parent);
    levels.set(dressed, level);
    return dressed;
  };
