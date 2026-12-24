import { reylo, type Client } from "reylo/adapters/node-sqlite";
import query, * as q from "./query.sql";
import type { Row, Params } from "./query.sql";

declare const client: Client;
const db = reylo(client);

/** What a query takes and what it returns, by its Standard Query types. */
type In<Q extends { readonly "~standard": { readonly types?: { readonly input: unknown } | undefined } }> = NonNullable<Q["~standard"]["types"]>["input"];
type Out<Q extends { readonly "~standard": { readonly types?: { readonly output: unknown } | undefined } }> = NonNullable<Q["~standard"]["types"]>["output"];
type ExpectedRow = {
  id: number;
  name: string;
  email: string | null;
  score: number | null;
  avatar: Uint8Array | null;
  created_at: string;
  next_id: number;
  total: number;
};
const a: ExpectedRow = null! as Row;
const b: Row = null! as ExpectedRow;
const c: { id: number; pattern: string } = null! as Params;
const d: Params = null! as { id: number; pattern: string };
const e: Row | null = db.run(query, { id: 1, pattern: "a%" });
const f: readonly ["id", "pattern"] = q.params;
// @ts-expect-error a pg pool is no SQLite database
reylo({ connect: async () => ({}), query: async () => ({ rows: [] }) });

// Inference without directives: parameter types from context, cardinality from the keys,
// nullability from the schema and the joins.
import insert from "./insert.sql";
import byEmail from "./by_email.sql";
import search from "./search.sql";
const i1: { id: number; name: string; created_at: string } = null! as Out<typeof insert>;
const i2: Out<typeof insert> = null! as { id: number; name: string; created_at: string };
// :email is written whole to a nullable column, so the caller may pass null or leave it out; :name
// fills a NOT NULL one.
const i3: { name: string; email?: string | null } = null! as In<typeof insert>;
const i4: In<typeof insert> = null! as { name: string; email?: string | null };
const b1: { id: number; name: string } | null = null! as Out<typeof byEmail>;
const b2: Out<typeof byEmail> = null! as { id: number; name: string } | null;
// `cast(:min as integer)` reads a parameter the caller cannot pass as null, so it is never NULL.
const s1: { id: number; name: string; title: string | null; min_score: number }[] = null! as Out<typeof search>;
const s2: Out<typeof search> = null! as { id: number; name: string; title: string | null; min_score: number }[];
const s3: { min: number; q: string; n: number; o: number } = null! as In<typeof search>;
const s4: In<typeof search> = null! as { min: number; q: string; n: number; o: number };
// The parameters are always an object: an array in the order of `params` is refused.
// @ts-expect-error the parameters are an object, never an array
db.run(search, [1, "a%", 10, 0]);
const cards: ["one", "maybeOne", "many"] = [insert.cardinality, byEmail.cardinality, search.cardinality];
// SQLite-only syntax parses, because the engine prepares the statement with SQLite itself:
// `limit o, n` (offset first, as SQLite reads it), `glob`, `insert or ignore`, `on conflict do nothing`.
// A statement without RETURNING is cardinality `none` and `run` resolves to void.
import page from "./page.sql";
import upsert from "./upsert.sql";
import ignore from "./ignore.sql";
const p1: { id: number; name: string }[] = null! as Out<typeof page>;
const p2: { g: string; n: number; o: number } = null! as In<typeof page>;
const p3: In<typeof page> = null! as { g: string; n: number; o: number };
const u1: { id: number } | null = null! as Out<typeof upsert>;
const u2: Out<typeof upsert> = null! as { id: number } | null;
const more: ["many", "maybeOne", "none"] = [page.cardinality, upsert.cardinality, ignore.cardinality];
const v: void = db.run(ignore, { email: "x", name: "y" });
// A positional parameter's key is its number; a bare `?` is one past the largest number before it.
import positional from "./positional.sql";
const pos1: { name: string } | null = null! as Out<typeof positional>;
const pos2: Out<typeof positional> = null! as { name: string } | null;
const pos3: { 1: number; 2: string } = null! as In<typeof positional>;
const pos4: In<typeof positional> = null! as { 1: number; 2: string };
// SQLite's own `@name` and `$name` are named placeholders too, and the key drops the prefix.
import atName from "./at_name.sql";
import dollarName from "./dollar_name.sql";
const at1: { id: number; name: string } | null = null! as Out<typeof atName>;
const at2: { email: string } = null! as In<typeof atName>;
const at3: In<typeof atName> = null! as { email: string };
const do1: { name: string } | null = null! as Out<typeof dollarName>;
const do2: { id: number } = null! as In<typeof dollarName>;
const do3: In<typeof dollarName> = null! as { id: number };
// A list of values in one parameter: `json_each` reads JSON text, so `:ids` is a string.
import inList from "./in_list.sql";
const l1: { ids: string } = null! as In<typeof inList>;
const l2: In<typeof inList> = null! as { ids: string };
const l3: { id: number; name: string }[] = null! as Out<typeof inList>;
// A keyset page: each element of a row value takes the type of the element it is compared with.
import keyset from "./keyset.sql";
const k1: { created_at: string; id: number } = null! as In<typeof keyset>;
const k2: In<typeof keyset> = null! as { created_at: string; id: number };
const k3: { id: number; name: string; created_at: string }[] = null! as Out<typeof keyset>;
const k4: Out<typeof keyset> = null! as { id: number; name: string; created_at: string }[];
