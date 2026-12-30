import type { Json } from "reylo";
import { reylo, type Client } from "reylo/adapters/mysql2";
import query, * as q from "./query.sql";
import type { Row, Params } from "./query.sql";
import count, { type Row as CountRow, type Params as CountParams } from "./count.sql";
import insert, { type Params as InsertParams } from "./insert.sql";
import nested, { type Row as NestedRow } from "./nested.sql";

declare const client: Client;
const db = reylo(client);

/** What a query takes and what it returns, by its Standard Query types. */
type In<Q extends { readonly "~standard": { readonly types?: { readonly input: unknown } | undefined } }> = NonNullable<Q["~standard"]["types"]>["input"];
type Out<Q extends { readonly "~standard": { readonly types?: { readonly output: unknown } | undefined } }> = NonNullable<Q["~standard"]["types"]>["output"];
type ExpectedRow = {
  id: number;
  name: string;
  email: string | null;
  big: bigint;
  n: string;
  at: string;
  j: Json;
  // A TINYINT(1), which BOOLEAN creates, read straight from its table: 0 or 1, or an error.
  flag: boolean;
  raw: Uint8Array | null;
  next_id: bigint;
};
const a: ExpectedRow = null! as Row;
const b: Row = null! as ExpectedRow;
const c: { id: number; skip: string } = null! as Params;
const d: Params = null! as { id: number; skip: string };
// The primary key is equated, so the engine proves at most one row: no `-- @returns` needed.
const e: Row | null = await db.run(query, { id: 1, skip: "" });
const f: readonly ["id", "skip"] = q.params;
// @ts-expect-error a pg pool is no mysql2 client
reylo({ connect: async () => ({}), query: async () => ({ rows: [] }) });
// An ungrouped aggregate is exactly one row; `count(*)` is a BIGINT, a BigInt on every driver, and
// a DATETIME its text (src/values.ts); `max` of a NOT NULL column is nullable because the server says so
// (no rows, no maximum).
const g: { n: bigint; latest: string | null } = null! as CountRow;
const h: CountRow = null! as { n: bigint; latest: string | null };
const i: { pattern: string } = null! as CountParams;
const j: { n: bigint; latest: string | null } = await db.run(count, { pattern: "a%" });
// MySQL has no RETURNING, so a data-modifying statement returns nothing; the `?` in a VALUES
// list is typed by the column it fills, and :email, written whole to a nullable column, may be null
// or left out.
const k: { name: string; email?: string | null } = null! as InsertParams;
const k2: InsertParams = null! as { name: string; email?: string | null };
const l: void = await db.run(insert, { name: "eve", email: "eve@example.com" });
const l2: void = await db.run(insert, { name: "eve", email: null });
// JSON constructors are typed from their arguments: the engine prepares `select p.id, p.title, p.tag
// from posts p` and `select u.email, u.flag from users u` and reads the server's types and NOT NULL
// flags back into the shape. The `coalesce(json_arrayagg(...), json_array())` under an ungrouped
// aggregate subquery is never null; `json_object` never is; `tag` is nullable in the table.
// The server flags `u.id` nullable next to a correlated aggregate subquery; the engine prepares
// the statement without the subqueries and takes NOT NULL from there. `count(*)` in an ungrouped
// subquery is one row and never null; `max` is null over no rows, and an INT a temporary table may
// widen to a BIGINT, a BigInt either way. Inside a document the TINYINT(1) is the boolean its column is.
type ExpectedNested = { id: number; posts: { id: number; title: string; tag: string | null }[]; meta: { email: string | null; flag: boolean }; n_posts: bigint; last_post: bigint | null };
const m: ExpectedNested = null! as NestedRow;
const n: NestedRow = null! as ExpectedNested;
const o: ExpectedNested | null = await db.run(nested, { id: 1 });
// A positional parameter's key is its number: MySQL's `?, ?` are 1 and 2.
import positional from "./positional.sql";
const pos1: { name: string } | null = null! as Out<typeof positional>;
const pos2: Out<typeof positional> = null! as { name: string } | null;
const pos3: { 1: number; 2: string } = null! as In<typeof positional>;
const pos4: In<typeof positional> = null! as { 1: number; 2: string };
// @ts-expect-error positional placeholders take an object keyed by number, never an array
await db.run(positional, [1, "ada"]);
// A backslash escapes the quote after it and `#` starts a comment, so `:not` and `:nobody` are text.
import escaped, * as esc from "./escaped.sql";
const esc1: { id: number; said: string; path: string } | null = await db.run(escaped, { id: 1 });
const esc2: readonly ["id"] = esc.params;
