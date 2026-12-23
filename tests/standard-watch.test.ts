import { test } from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { reylo } from "../src/adapters/watch.ts";
import { count, defineQuery, limit, orderBy, where, type Cardinality, type Query, type StandardQueryV1, type StandardWatchV1 } from "../src/index.ts";

// A query is watched on any client that implements Standard Watch (`~standard.watch`): the client
// owns its options, its live handle and which queries it refuses, and declares them as types read
// through `this`. Two clients of different shapes show that nothing about one is built in: one runs
// a SQLite query again on a timer and yields each result, and one keeps a Postgres list's rows by
// their key, reports each change, and refuses at the type check a list whose order is not total.

// --- A client that runs the query again on a timer, and yields each result.

interface PollTypes extends StandardWatchV1.Types {
  readonly options: { readonly every?: number; readonly times?: number };
  readonly result: AsyncIterable<this["output"]>;
}

/** node:sqlite's database, watched by polling. */
function pollClient(db: DatabaseSync) {
  const watch: StandardWatchV1.Watch<"sqlite", PollTypes> = {
    dialect: "sqlite",
    subscribe(query, input, options) {
      const q = query["~standard"].query;
      const { every = 1, times = Infinity } = (options ?? {}) as PollTypes["options"];
      return (async function* () {
        for (let i = 0; i < times; i++) {
          if (i > 0) await new Promise((r) => setTimeout(r, every));
          const statement = db.prepare(q.text);
          statement.setReturnArrays(true);
          yield q.decode(statement.all(...(q.encode(input) as never[])) as never);
        }
      })();
    },
  };
  return { "~standard": { version: 1, vendor: "poll", watch } } as const;
}

// --- A client that keeps a list's rows by their key and reports each change.

/** Why a list cannot be watched: its order is not total, so a row's place is not the result's. */
interface NeedsATotalOrder {
  readonly "A watched list needs a total order: end its order by with a key of its rows": true;
}

type DiffHandlers<T> = T extends readonly (infer Row)[] ? { readonly onAdded?: (row: Row, index: number) => void; readonly onRemoved?: (row: Row, index: number) => void } : { readonly onChanged?: (value: T) => void };

interface DiffTypes extends StandardWatchV1.Types {
  readonly options: DiffHandlers<this["output"]>;
  readonly result: Promise<Live<this["output"]>>;
  readonly requires: this["isList"] extends false ? unknown : this["ordered"] extends true ? unknown : NeedsATotalOrder;
}

interface Live<T> {
  readonly data: T;
  /** The test's stand-in for a commit: the statement's raw rows now. */
  push(rows: readonly (readonly string[])[]): void;
}

/** A client that watches a Postgres query and reports each row a new result adds or removes. */
function diffClient() {
  const watch: StandardWatchV1.Watch<"postgres", DiffTypes> = {
    dialect: "postgres",
    async subscribe(query, input, options) {
      const q = query["~standard"].query;
      const list = q.cardinality === "many";
      if (list && q.ordered !== true) throw new TypeError("A watched list needs a total order");
      const handlers = (options ?? {}) as { onAdded?(row: unknown, i: number): void; onRemoved?(row: unknown, i: number): void; onChanged?(value: unknown): void };
      q.encode(input);
      const keyOf = (row: unknown) => JSON.stringify(q.key!.map((k) => (row as Record<string, unknown>)[k]));
      const live = {
        data: (list ? [] : undefined) as unknown,
        push(rows: readonly (readonly string[])[]) {
          const next = q.decode(rows);
          if (list) {
            const before = new Set((live.data as unknown[]).map(keyOf));
            const after = new Set((next as unknown[]).map(keyOf));
            (live.data as unknown[]).forEach((row, i) => after.has(keyOf(row)) || handlers.onRemoved?.(row, i));
            (next as unknown[]).forEach((row, i) => before.has(keyOf(row)) || handlers.onAdded?.(row, i));
          } else handlers.onChanged?.(next);
          live.data = next;
        },
      };
      return live as never;
    },
  };
  return { "~standard": { version: 1, vendor: "diff", watch } } as const;
}

// --- The queries, typed as a `.sql` file's module declares them: a total order as `ordered: true`.

type Ordered = { readonly "~standard": { readonly query: { readonly ordered: true } } };

const todos = defineQuery<{ owner: string }, { id: number; title: string }, "many", "postgres">({
  dialect: "postgres",
  sql: "select id, title from todos where owner = :owner order by id",
  params: ["owner"],
  text: "select id, title from todos where owner = $1 order by id",
  order: ["owner"],
  inputs: { owner: { type: { kind: "string", label: "text" }, nullable: false } },
  columns: [
    ["id", "int"],
    ["title", "text"],
  ],
  key: ["id"],
  ordered: true,
  outer: { order: true },
  readOnly: true,
  cardinality: "many",
}) as ReturnType<typeof defineQuery<{ owner: string }, { id: number; title: string }, "many", "postgres">> & Ordered;

const unordered = defineQuery<{ owner?: string | null }, { id: number; title: string }, "many", "postgres">({
  dialect: "postgres",
  sql: "select id, title from todos where owner = coalesce(:owner, owner)",
  params: ["owner"],
  text: "select id, title from todos where owner = coalesce($1, owner)",
  order: ["owner"],
  inputs: { owner: { type: { kind: "string", label: "text" }, nullable: true } },
  columns: [
    ["id", "int"],
    ["title", "text"],
  ],
  key: ["id"],
  outer: {},
  readOnly: true,
  cardinality: "many",
});

const openCount = defineQuery<{}, { open: number }, "one", "postgres">({
  dialect: "postgres",
  sql: "select count(*)::int as open from todos where not done",
  params: [],
  text: "select count(*)::int as open from todos where not done",
  order: [],
  columns: [["open", "int"]],
  readOnly: true,
  cardinality: "one",
});

const squares = defineQuery<{ below?: number | null }, { n: number }, "many", "sqlite">({
  dialect: "sqlite",
  sql: "select value * value as n from generate_series(1, coalesce(:below, 3))",
  params: ["below"],
  text: "with recursive s(value) as (select 1 union all select value + 1 from s where value < coalesce(?, 3)) select value * value as n from s",
  order: ["below"],
  inputs: { below: { type: { kind: "integer", bits: 64, label: "INTEGER" }, nullable: true } },
  columns: [["n", "int"]],
  outer: {},
  readOnly: true,
  cardinality: "many",
});

const collect = async <T>(results: AsyncIterable<T>): Promise<T[]> => {
  const all: T[] = [];
  for await (const r of results) all.push(r);
  return all;
};

test("a polling client watches a query: the client's options in, its own result out", async () => {
  const poll = reylo(pollClient(new DatabaseSync(":memory:")));
  assert.deepEqual(await collect(poll.watch(squares, { below: 2 }, { times: 2 })), [[{ n: 1 }, { n: 4 }], [{ n: 1 }, { n: 4 }]]);
  // The parameters may be left out where the statement takes none, and the options where the client's can be.
  const forever = poll.watch(squares)[Symbol.asyncIterator]();
  assert.deepEqual((await forever.next()).value, [{ n: 1 }, { n: 4 }, { n: 9 }]);
  await forever.return?.();
});

test("a keyed client watches an ordered list, and reports each row a change adds or removes", async () => {
  const diff = reylo(diffClient());
  const added: [string, number][] = [];
  const removed: [string, number][] = [];
  const live = await diff.watch(todos, { owner: "ada" }, { onAdded: (row, i) => added.push([row.title, i]), onRemoved: (row, i) => removed.push([row.title, i]) });
  live.push([
    ["1", "a"],
    ["2", "b"],
  ]);
  live.push([
    ["2", "b"],
    ["3", "c"],
  ]);
  assert.deepEqual(added, [
    ["a", 0],
    ["b", 1],
    ["c", 1],
  ]);
  assert.deepEqual(removed, [["a", 0]]);
  assert.deepEqual(live.data, [
    { id: 2, title: "b" },
    { id: 3, title: "c" },
  ]);
  // One row is live as a value, with the client's handler for a value.
  let open: number | undefined;
  const count = await diff.watch(openCount, undefined, { onChanged: (v) => (open = v.open) });
  count.push([["4"]]);
  assert.equal(open, 4);
  assert.deepEqual(count.data, { open: 4 });
});

test("the client gets the query itself, its input as given, and its options as given", () => {
  const calls: unknown[][] = [];
  const spy = reylo({ "~standard": { version: 1, vendor: "spy", watch: { dialect: "postgres", subscribe: (...args: unknown[]) => (calls.push(args), "handle") } } } as const);
  assert.equal(spy.watch(openCount), "handle");
  assert.equal(spy.watch(todos, { owner: "ada" }, { x: 1 }), "handle");
  assert.equal(calls[0]![0], openCount);
  assert.deepEqual(calls.map(([, input, options]) => [input, options]), [
    [undefined, undefined],
    [{ owner: "ada" }, { x: 1 }],
  ]);
});

test(".extend() watches the statement with its clauses: their parameters, cardinality and order", async () => {
  const poll = reylo(pollClient(new DatabaseSync(":memory:")));
  assert.deepEqual(await collect(poll.watch(squares.extend(limit(2)), { below: 4 }, { times: 1 })), [[{ n: 1 }, { n: 4 }]]);
  const counted = count(squares.extend(orderBy`n`));
  assert.deepEqual(await collect(poll.watch(counted, { below: 5 }, { times: 1 })), [5]);
  const q = counted["~standard"].query;
  assert.equal(q.cardinality, "one");
  assert.equal(q.key, undefined);
  // A list with clauses is no longer in a total order the client can rely on, as its query says.
  const some = unordered.extend(limit(1));
  assert.equal(some["~standard"].query.ordered, undefined);
  await assert.rejects(async () => (reylo(diffClient()) as any).watch(some, { owner: "ada" }), /needs a total order/);
});

test("a poller cannot replay a filter or sort", () => {
  const poll = reylo(pollClient(new DatabaseSync(":memory:")));
  const evens = squares.extend(where`${squares.$n} % 2 = ${0}`);
  assert.throws(() => poll.watch(evens), /only reads/);
  assert.throws(() => poll.watch(count(evens)), /only reads/);
  assert.throws(() => poll.watch(squares.extend(orderBy`random()`)), /only reads/);
});

test("Kyber's own watch can enforce read-only execution of a filter on a read-only base", () => {
  const subscribe = (query: StandardQueryV1<unknown, unknown, "postgres">) => query;
  const client = { watch: subscribe, "~standard": { version: 1, vendor: "kybersql", watch: { dialect: "postgres", subscribe } } } as const;
  const filtered = count(unordered.extend(where`${unordered.$id} > ${1}`));
  assert.equal(filtered.readOnly, false);
  assert.equal(reylo(client).watch(filtered), filtered);
  assert.throws(() => reylo({ ...client, watch: () => {} }).watch(filtered), /only reads/);
  assert.throws(() => reylo({ ...client, "~standard": { ...client["~standard"], vendor: "poll" } }).watch(filtered), /only reads/);
  const unsafe = defineQuery<{}, { id: number }, "many", "postgres">({ dialect: "postgres", sql: "select nextval('seq') as id", params: [], columns: [["id", "int"]], cardinality: "many", outer: {} });
  assert.throws(() => reylo(client).watch(unsafe.extend(where`id > 0`)), /only reads/);
});

test("a client without ~standard.watch is refused when it is wrapped, and a query for another database, or one that may write, when it is watched", () => {
  const db = new DatabaseSync(":memory:");
  for (const client of [db, undefined, null, {}, { "~standard": {} }]) assert.throws(() => reylo(client as never), (e) => e instanceof TypeError && /takes a client that watches queries, one with ~standard\.watch/.test(e.message));
  const poll = reylo(pollClient(db)) as any;
  assert.throws(() => poll.watch(todos, { owner: "ada" }), (e) => e instanceof TypeError && /written for postgres, and this client watches sqlite queries/.test(e.message));
  assert.throws(() => poll.watch("select 1"), (e) => e instanceof TypeError && /takes a query, imported from its \.sql file/.test(e.message));
  // A client runs the statement again as the data changes, so a statement that may write is refused.
  const insert = defineQuery<{}, never, "none", "sqlite">({ dialect: "sqlite", sql: "insert into t default values", params: [], text: "insert into t default values", order: [], cardinality: "none" });
  assert.throws(() => poll.watch(insert), (e) => e instanceof TypeError && /takes a query that only reads/.test(e.message));
});

// The types: each client's own options and result, for each query, and its refusals.
async function types(db: DatabaseSync) {
  const poll = reylo(pollClient(db));
  const diff = reylo(diffClient());
  // The polling client watches a list whose order is not total, since it compares nothing by position.
  const rows: AsyncIterable<{ n: number }[]> = poll.watch(squares, { below: 2 }, { every: 10 });
  const live: Live<{ id: number; title: string }[]> = await diff.watch(todos, { owner: "ada" }, { onAdded: (row) => row.title.length });
  const one: Live<{ open: number }> = await diff.watch(openCount, {}, { onChanged: (v) => v.open });
  await diff.watch(openCount);
  // @ts-expect-error a list's handlers are not a value's
  await diff.watch(openCount, {}, { onAdded: () => {} });
  // @ts-expect-error a parameter left out
  await diff.watch(todos, {});
  // @ts-expect-error the client's options, not another's
  poll.watch(squares, {}, { onAdded: () => {} });
  // @ts-expect-error a list whose order is not total: the keyed client refuses it
  await diff.watch(unordered, { owner: "ada" });
  // @ts-expect-error a client for another database
  diff.watch(squares);
  // @ts-expect-error a client that watches nothing
  reylo(db);
  // A count is one row, which the keyed client watches as a value.
  const counted: Live<number> = await diff.watch(count(unordered), { owner: "ada" }, { onChanged: (n) => n.toFixed() });
  // A query that may return a list or one row is a list to a client that refuses an unordered one.
  const either = null! as Query<{}, { id: number }, Cardinality, "postgres">;
  // @ts-expect-error its cardinality is not known, so it may be an unordered list
  await diff.watch(either);
  // A Standard Query with no cardinality whose output may be a list is a list to it too.
  type Diff = ReturnType<typeof diffClient>;
  const isList: StandardWatchV1.Infer<Diff, StandardQueryV1<{}, { id: number } | { id: number }[], "postgres">>["isList"] = Math.random() > 0.5;
  const unknownIsList: StandardWatchV1.Infer<Diff, StandardQueryV1<{}, unknown, "postgres">>["isList"] = Math.random() > 0.5;
  // A client may write its types as undefined, which is no types.
  const untyped = null! as { readonly "~standard": { readonly version: 1; readonly vendor: "u"; readonly watch: { readonly dialect: "postgres"; subscribe(): number; readonly types: undefined } } };
  const unknownResult: unknown = reylo(untyped).watch(openCount);
  // A client is typed against any Standard Query, a library's or a driver's own.
  const generic: StandardWatchV1.InferResult<Diff, StandardQueryV1<{ a: number }, { b: string }[], "postgres"> & Ordered> = Promise.resolve({} as Live<{ b: string }[]>);
  return [rows, live, one, counted, generic, isList, unknownIsList, unknownResult];
}
void types;
