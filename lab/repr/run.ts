import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import query from "./query.sql";
// The app sets up postgres.js to build Temporal values for timestamptz, timestamp and date (and
// their arrays, which postgres parses element by element) and a BigInt for int8. Its own queries
// get those; Reylo's gets its one representation, since it reads each value's text itself
// (`.raw()`) and never the app's parsers.
const temporal = (oid: number, from: (text: string) => unknown) => ({ to: oid, from: [oid], serialize: String, parse: from });
const sql = postgres(process.env["DATABASE_URL"] ?? "postgres://localhost:5432/postgres", {
  types: {
    bigint: postgres.BigInt,
    instant: temporal(1184, (t) => Temporal.Instant.from(t.replace(" ", "T").replace(/([+-]\d\d)$/, "$1:00"))),
    plainDateTime: temporal(1114, (t) => Temporal.PlainDateTime.from(t.replace(" ", "T"))),
    plainDate: temporal(1082, (t) => Temporal.PlainDate.from(t)),
  },
  onnotice: () => {},
});
const db = reylo(sql);
const kind = (v: unknown) => (typeof v === "object" && v !== null ? v.constructor.name : typeof v);
const kinds = (row: Record<string, unknown> | null | undefined) => row && Object.fromEntries(Object.entries(row).map(([k, v]) => [k, Array.isArray(v) ? `${kind(v[0])}[]` : kind(v)]));
const own = await db.run(query, { id: 1 });
// The app runs the same statement itself: `query.sql` is the text Reylo sends, with `$1`.
const [app] = await sql.unsafe(query.sql, [1]);
// Reylo's instant is the app's Temporal.Instant, read from its text to the microsecond.
const sameInstant = own !== null && Temporal.Instant.from(own.created_at).equals(app!.created_at as Temporal.Instant);
// A BigInt, which JSON.stringify refuses, is printed with its `n`.
console.log(JSON.stringify({ reylo: kinds(own), app: kinds(app), sameInstant, values: own }, (_, v) => (typeof v === "bigint" ? `${v}n` : v)));
await sql.end();
