// Every kind of ClickHouse value, in every place a statement can hold one, read and written through the Rust that
// Reylo generates for the clickhouse crate, on a live server, and compared with the text the server gives for it.
//
//   node rust/matrix/clickhouse.ts [--chrono | --time | --text] [--bless]
//
// With --text, each decimal, date and time is a `String`, with no library of them on.
//
// REYLO_TEST_CLICKHOUSE names the server, on which it makes a database `rust_matrix`, and REYLO_ENGINE_PATH the reylo
// binary, else target/debug/reylo. Each value is read from one table and written to another, and is exact where the
// two hold the same text. A value read on its own is held to the server's text by itself too. Each value in each
// place is exact, refused with a reason, or wrong, as one that didn't run is, which fails the run. results/ holds
// each run's counts and every value that isn't exact, and a run that differs from it fails; --bless writes it.
//
// The process and the values are in time zones of their own.
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { datesOf, hasText, project } from "./texts.ts";

/** A type, its values as SQL, and how a Rust value `v` of it is compared with the server's `text`. */
type Case = { type: string; values: string[]; own: string; kind?: "float" | "geometry" };

const root = path.resolve(import.meta.dirname, "../..");
const flags = process.argv.slice(2);
const dates = datesOf(flags), asText = dates === "text", bless = flags.includes("--bless");
const name = `clickhouse-${dates}`;

const display = "v.to_string() == text";
const float = (type: string) => `{ let text: ${type} = text.parse().unwrap(); v.to_bits() == text.to_bits() || v.is_nan() && text.is_nan() }`;
const decimal = asText ? display : `v == text.parse::<reylo::clickhouse::types::${dates === "chrono" ? "BigDecimal" : "Decimal"}>().unwrap()`;
const instant = {
  text: `v == format!("{}Z", text.replace(' ', "T"))`,
  jiff: `v == format!("{}Z", text.replace(' ', "T")).parse().unwrap()`,
  chrono: `v.naive_utc() == chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f").unwrap()`,
  time: `v == time::OffsetDateTime::parse(&format!("{}Z", text.replace(' ', "T")), &time::format_description::well_known::Rfc3339).unwrap()`,
}[dates];
const label = "v.label() == text";
const all: Record<string, Case> = {
  int8: { type: "Int8", values: ["-128", "127", "0"], own: display },
  int16: { type: "Int16", values: ["-32768", "32767"], own: display },
  int32: { type: "Int32", values: ["-2147483648", "2147483647"], own: display },
  int64: { type: "Int64", values: ["'-9223372036854775808'", "'9223372036854775807'"], own: display },
  int128: { type: "Int128", values: ["'-170141183460469231731687303715884105728'", "'170141183460469231731687303715884105727'", "'-1'"], own: display },
  int256: { type: "Int256", values: ["'-57896044618658097711785492504343953926634992332820282019728792003956564819968'", "'57896044618658097711785492504343953926634992332820282019728792003956564819967'", "'0'"], own: display },
  uint8: { type: "UInt8", values: ["0", "255"], own: display },
  uint16: { type: "UInt16", values: ["65535"], own: display },
  uint32: { type: "UInt32", values: ["4294967295"], own: display },
  uint64: { type: "UInt64", values: ["18446744073709551615", "0"], own: display },
  uint128: { type: "UInt128", values: ["'340282366920938463463374607431768211455'", "'0'"], own: display },
  uint256: { type: "UInt256", values: ["'115792089237316195423570985008687907853269984665640564039457584007913129639935'", "'18446744073709551616'"], own: display },
  float32: { type: "Float32", kind: "float", values: ["0.1", "3.4028235e38", "'-0'", "1e-45", "nan", "-inf"], own: float("f32") },
  float64: { type: "Float64", kind: "float", values: ["0.1", "1.7976931348623157e308", "'-0'", "5e-324", "nan", "inf", "0.9073038322028689"], own: float("f64") },
  bfloat16: { type: "BFloat16", kind: "float", values: ["0.1", "'-0'", "3e38", "nan"], own: float("f32") },
  decimal32: { type: "Decimal(9, 2)", values: ["'0'", "'-9999999.99'", "'1.5'"], own: decimal },
  decimal64: { type: "Decimal(18, 18)", values: ["'0.000000000000000001'", "'-0.999999999999999999'"], own: decimal },
  decimal128: { type: "Decimal(38, 10)", values: ["'9999999999999999999999999999.9999999999'", "'-1.5'"], own: decimal },
  decimal256: { type: "Decimal(76, 0)", values: ["'-9999999999999999999999999999999999999999999999999999999999999999999999999999'", "'100'"], own: decimal },
  bools: { type: "Bool", values: ["true", "false"], own: display },
  strings: { type: "String", values: [`'it\\'s "\\\\N", \\\\ \\t\\n\\r\\0\\b\\f\\x01\\x7f{a}[b](c)'`, "''", "'NULL'", "'日本\u00a0😀'", `'\\xff\\xfe\\x80'`, "' '"], own: display },
  fixed: { type: "FixedString(4)", values: ["'ab'", `'\\'\\\\\\0\\xff'`, "''"], own: `v.iter().map(|b| format!("{b:02X}")).collect::<String>() == text` },
  uuids: { type: "UUID", values: ["'6f9619ff-8b86-d011-b42d-00c04fc964ff'", "'00000000-0000-0000-0000-000000000000'"], own: display },
  ipv4: { type: "IPv4", values: ["'203.0.113.7'", "'0.0.0.0'", "'255.255.255.255'"], own: display },
  ipv6: { type: "IPv6", values: ["'2001:db8::1'", "'::ffff:1.2.3.4'", "'::'", "'::1.2.3.4'"], own: "v == text.parse::<std::net::Ipv6Addr>().unwrap()" },
  dates: { type: "Date", values: ["'2026-03-08'", "'1970-01-01'", "'2149-06-06'"], own: display },
  date32: { type: "Date32", values: ["'2026-11-01'", "'1900-01-01'", "'2299-12-31'", "'0001-01-01'", "'9999-12-31'", "'1969-12-31'", "'1883-11-18'"], own: display },
  datetime: { type: "DateTime('UTC')", values: ["0", "4294967295", "1793511000"], own: instant },
  newyork: { type: "DateTime('America/New_York')", values: ["1793511000", "1793514600", "1"], own: instant },
  session: { type: "DateTime", values: ["1793511000", "99"], own: instant },
  datetime64_0: { type: "DateTime64(0, 'UTC')", values: ["'2026-02-03 04:05:06'", "'1969-12-31 23:59:59'", "'1900-01-01 00:00:00'", "'2299-12-31 23:59:59'", "'9999-12-31 23:59:59'"], own: instant },
  datetime64_1: { type: "DateTime64(1, 'UTC')", values: ["'1970-01-01 00:33:44.5'", "'1970-01-01 00:00:00.1'"], own: instant },
  datetime64_3: { type: "DateTime64(3, 'UTC')", values: ["'2026-02-03 04:05:06.123'", "'1969-12-31 23:59:59.001'", "'1969-12-31 23:59:58.999'", "'1900-01-01 00:00:00.000'", "'2299-12-31 23:59:59.999'", "'0001-01-01 00:00:00.001'", "'9999-12-31 23:59:59.999'", "'1677-09-21 00:12:43.144'"], own: instant },
  datetime64_6: { type: "DateTime64(6, 'America/New_York')", values: ["'2026-02-03 04:05:06.123456'", "'1969-12-31 18:59:59.500000'", "'2299-12-31 18:59:59.999999'"], own: instant },
  datetime64_7: { type: "DateTime64(7, 'UTC')", values: ["'2026-02-03 04:05:06.1234567'", "'1900-01-01 00:00:00.0000001'", "'2299-12-31 23:59:59.9999999'"], own: instant },
  datetime64_8: { type: "DateTime64(8, 'UTC')", values: ["'2026-02-03 04:05:06.12345678'", "'2299-12-31 23:59:59.99999999'", "'1969-07-20 20:17:40.00000001'"], own: instant },
  datetime64_9: { type: "DateTime64(9, 'UTC')", values: ["'2026-02-03 04:05:06.123456789'", "'1969-12-31 23:59:59.999999999'", "'2262-04-11 23:47:16.854775807'", "'1900-01-01 00:00:00.000000001'"], own: instant },
  enum8: { type: `Enum8('it\\'s "a", \\\\b' = -128, 'NULL' = 0, 'c' = 1, 'é' = 127)`, values: [`'it\\'s "a", \\\\b'`, "'NULL'", "'c'", "'é'"], own: label },
  enum16: { type: "Enum16('a' = -32768, '1' = 32767)", values: ["'a'", "'1'"], own: label },
  point: { type: "Point", kind: "geometry", values: ["(0.1, -1e300)", "(-0., 0)"], own: "true" },
  ring: { type: "Ring", kind: "geometry", values: ["[(1, 2), (3, 4)]", "[]"], own: "true" },
  polygon: { type: "Polygon", kind: "geometry", values: ["[[(1, 2), (3, 4)], [(5, 6)]]", "[]"], own: "true" },
  polygons: { type: "MultiPolygon", kind: "geometry", values: ["[[[(1, 2), (3, 4)]], [], [[]]]", "[]"], own: "true" },
};
const cases = asText ? Object.fromEntries(Object.entries(all).filter(([, c]) => hasText(c.type))) : all;
const enumerated = (c: Case) => c.type.startsWith("Enum");
/** The server's own text of `v` as a case compares it: a time in UTC, and bytes in hexadecimal. */
const textOf = (c: Case, v: string) => (c.type.startsWith("DateTime") ? `toString(toTimeZone(${v}, 'UTC'))` : c.type.startsWith("Fixed") ? `hex(${v})` : `toString(${v})`);

/**
 * A column of a case's tables: its type, what a row holds in it, of the row's own value x and of the first row's, f,
 * how a parameter `{v:…}` is given to it where that isn't as its own type, and the value the parameter takes, made of
 * the `v` the column gives. Two statements' structs and enums are different types, so each is made again.
 */
type Place = { column: string; type: string; holds: string; given?: string; takes: (to: Made) => string; without?: boolean };
/** The names of a write's own struct with a field, and of its enum. */
type Made = { leaf: (v: string) => string; struct: (field: string) => string; read: string; variant: string };
const places = (c: Case): Record<string, Place> => {
  const t = c.type, geometry = c.kind === "geometry";
  // No Nullable holds a geometry.
  const nullable = geometry ? t : `Nullable(${t})`, none = geometry ? "f" : "null";
  const each = (v: string, f: (v: string) => string) => (f("v") === "v" ? v : `${v}.into_iter().map(|v| ${f("v")}).collect::<Vec<_>>()`);
  const maybe = ({ leaf }: Made) => (v: string) => (geometry || leaf("v") === "v" ? leaf(v) : `${v}.map(|v| ${leaf("v")})`);
  const scalar = !geometry, low = scalar && !/^(Decimal|DateTime64|Enum)/.test(t), other = t === "UUID" ? "String" : "UUID";
  const string = t === "String" || asText;
  return {
    column: { column: "v", type: t, holds: "x", takes: (m) => (string ? "&v" : m.leaf("v")) },
    nullable: { column: "w", type: nullable, holds: `if(i = 1, ${none}, x)`, takes: (m) => (string ? "v.as_deref()" : maybe(m)("v")) },
    array: { column: "a", type: `Array(${t})`, holds: "[x, f]", takes: (m) => each("v", m.leaf) },
    nulls: { column: "an", type: `Array(${nullable})`, holds: `[x, ${none}, f]`, takes: (m) => each("v", maybe(m)) },
    dimensions: { column: "d", type: `Array(Array(${t}))`, holds: "[[x, f], [], [f]]", takes: (m) => each("v", (v) => each(v, m.leaf)) },
    tuple: { column: "t", type: `Tuple(x ${t}, n ${nullable}, \`y z\` Array(${nullable}))`, holds: `(x, ${none}, [x, ${none}])`, takes: (m) => `${m.struct("n")} { x: ${m.leaf("v.x")}, n: ${maybe(m)("v.n")}, y_z: ${each("v.y_z", maybe(m))} }` },
    tuples: {
      column: "ta", type: `Array(Tuple(x ${t}, y Array(${t}), z Tuple(q ${nullable})))`, holds: `[(x, [f, x], tuple(x)), (f, [], tuple(${none}))]`,
      takes: (m) => `v.into_iter().map(|v| ${m.struct("y")} { x: ${m.leaf("v.x")}, y: ${each("v.y", m.leaf)}, z: ${m.struct("q")} { q: ${maybe(m)("v.z.q")} } }).collect::<Vec<_>>()`,
    },
    unnamed: { column: "u", type: `Tuple(${t}, ${nullable}, Array(${t}))`, holds: "(x, x, [f, x])", takes: (m) => `(${m.leaf("v.0")}, ${maybe(m)("v.1")}, ${each("v.2", m.leaf)})` },
    map: { column: "m", type: `Map(String, ${t})`, holds: "map('k', x, '', f)", takes: (m) => each("v", (v) => (m.leaf("v") === "v" ? v : `(v.0, ${m.leaf("v.1")})`)) },
    maps: { column: "ma", type: `Map(UInt8, Array(${nullable}))`, holds: `map(1, [x, ${none}], 0, [])`, takes: (m) => each("v", (v) => (m.leaf("v") === "v" ? v : `(v.0, ${each("v.1", maybe(m))})`)) },
    ...(scalar && {
      key: { column: "k", type: `Map(${t}, UInt8)`, holds: "map(x, 1)", takes: (m) => each("v", (v) => (m.leaf("v") === "v" ? v : `(${m.leaf("v.0")}, v.1)`)) },
      variant: {
        column: "vr", type: `Variant(${t}, ${other})`, holds: `x::Variant(${t})`, given: `{v:${t}}::Variant(${t})::Variant(${t}, ${other})`,
        takes: (m) => { const v = `(match v { Some(${m.read}::${m.variant}(v)) => v, other => panic!("{other:?}") })`; return string ? `&${v}` : m.leaf(v); },
      },
      simple: { column: "sa", type: `SimpleAggregateFunction(any, ${t})`, holds: "x", given: `{v:${t}}`, takes: (m) => (string ? "&v" : m.leaf("v")) },
    } satisfies Record<string, Place>),
    ...(low && {
      low: { column: "l", type: `LowCardinality(${t})`, holds: "x", given: `{v:${t}}`, takes: (m) => (string ? "&v" : m.leaf("v")) },
      lows: { column: "la", type: `Array(LowCardinality(${nullable}))`, holds: "[x, null, f]", given: `{v:Array(${nullable})}`, takes: (m) => each("v", maybe(m)) },
    } satisfies Record<string, Place>),
  };
};

const server = new URL(process.env.REYLO_TEST_CLICKHOUSE!);
const [user, password] = [decodeURIComponent(server.username), decodeURIComponent(server.password)];
async function run(database: string, sql: string): Promise<void> {
  const answer = await fetch(`${server.origin}/?database=${database}`, { method: "POST", body: sql, headers: { "X-ClickHouse-User": user, "X-ClickHouse-Key": password } });
  if (!answer.ok) throw new Error(`${sql}\n${await answer.text()}`);
}
await run("default", "drop database if exists rust_matrix");
await run("default", "create database rust_matrix");
const settings = "settings allow_suspicious_low_cardinality_types = 1, allow_suspicious_variant_types = 1";
await Promise.all(
  Object.entries(cases).map(async ([k, c]) => {
    const columns = Object.values(places(c));
    for (const table of ["in", "out"]) await run("rust_matrix", `create table ${table}_${k} (id UInt32, ${columns.map((p) => `${p.column} ${p.type}`).join(", ")}) engine = Memory ${settings}`);
    for (const [i, value] of c.values.entries()) await run("rust_matrix", `insert into in_${k} with cast(${value} as ${c.type}) as x, cast(${c.values[0]} as ${c.type}) as f, ${i} as i select ${i + 1}, ${columns.map((p) => `cast(${p.holds} as ${p.type})`).join(", ")} ${settings}`);
  }),
);

// A statement that reads each place and one that writes it, each a file of its own.
const app = path.join(root, "target", "rust-matrix", name);
const reylo = process.env.REYLO_ENGINE_PATH ?? path.join(root, "target/debug/reylo");
rmSync(path.join(app, "sql"), { recursive: true, force: true });
for (const dir of ["sql", "src"]) mkdirSync(path.join(app, dir), { recursive: true });
if (asText) writeFileSync(path.join(app, ".reylo.yaml"), project());
const statements = new Map<string, string>();
for (const [k, c] of Object.entries(cases)) {
  for (const [place, p] of Object.entries(places(c))) {
    statements.set(`${k}_${place}_read`, `select ${p.column} as v from in_${k} where id = {id:UInt32} limit 1`);
    const given = p.given ?? `{v:${p.type}}`;
    // One of a row of values, and the rest of a select.
    statements.set(`${k}_${place}_write`, place === "column" ? `insert into out_${k} (id, v) values ({id:UInt32}, ${given})` : `insert into out_${k} (id, ${p.column}) select {id:UInt32}, ${given}`);
  }
}
for (const [k, c] of Object.entries(cases)) {
  statements.set(`${k}_list_read`, `select id, v from in_${k}`);
  statements.set(`${k}_where_read`, `select id from in_${k} where v = {v:${c.type}}`);
}
const fileOf = (statement: string) => path.join(app, "sql", `${statement}.sql`);
for (const [statement, sql] of statements) writeFileSync(fileOf(statement), `${sql}\n`);

// The crate, whose features pick the Rust types.
writeFileSync(path.join(app, "src/main.rs"), "fn main() {}\n");
const features = ["clickhouse_0_15", "macros", "uuid", ...(asText ? [] : dates === "chrono" ? ["chrono", "bigdecimal"] : [dates, "rust_decimal"])];
writeFileSync(
  path.join(app, "Cargo.toml"),
  `[package]
name = "rust-matrix"
version = "0.0.0"
edition = "2021"

[workspace]

[dependencies]
reylo = { path = ${JSON.stringify(path.join(root, "rust/reylo"))}, default-features = false, features = ${JSON.stringify(features)} }
${{ chrono: 'chrono = "0.4"\n', time: 'time = { version = "0.3", features = ["parsing"] }\n', jiff: "", text: "" }[dates]}serde_json = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
`,
);
writeFileSync(path.join(app, "Cargo.lock"), readFileSync(path.join(root, "Cargo.lock")));

// The modules, without the statements Reylo refuses, each kept with its reason.
type Outcome = { type: string; value: string; place: string; result: "exact" | "refused" | "wrong" | "unheld"; why: string; times: number };
const outcomes: Outcome[] = [];
for (;;) {
  const generated = spawnSync(reylo, ["generate:rust-clickhouse", "sql", "--out", "src/queries.rs"], { cwd: app, encoding: "utf8", maxBuffer: 1 << 28, env: { ...process.env, DATABASE_URL: `clickhouse+http://${server.username}:${server.password}@${server.host}/rust_matrix` } });
  if (generated.status === 0) break;
  const said = `${generated.stdout}${generated.stderr}`;
  const refused = [...said.matchAll(/sql\/(\w+)\.sql(?::\d+:\d+)?(?: - error)?: (.*)/g)].filter(([, file]) => statements.delete(file!));
  if (/enable reylo's/.test(said) || !refused.length) throw new Error(`reylo generate failed:\n${said.slice(0, 6000)}`);
  for (const [, file, why] of refused) {
    const type = Object.keys(cases).filter((k) => file!.startsWith(`${k}_`)).sort((a, b) => b.length - a.length)[0]!;
    outcomes.push({ type, value: "every value", place: file!.slice(type.length + 1).replace("_", " "), result: "refused", why: why!, times: cases[type]!.values.length });
    rmSync(fileOf(file!));
  }
}

// Each module's text, whose own structs and enums a value is made of again.
const modules = new Map(readFileSync(path.join(app, "src/queries.rs"), "utf8").split(/^pub mod /m).slice(1).map((text) => [/^\w+/.exec(text)![0], text] as const));
const literal = (text: string) => JSON.stringify(text);
const shown = (value: string) => (value.length > 60 ? `${value.slice(0, 57)}…` : value);
// A row read through a filter is the row, and a value a filter takes is the one a statement does.
const filters = Object.entries(cases).filter(([k]) => statements.has(`${k}_column_read`)).map(([k, c]) => {
  const ids = "map(|rows| rows.iter().map(|r| r.id).collect::<std::collections::BTreeSet<_>>()).map_err(|e| e.to_string())";
  const given = c.type === "String" || asText ? "&v" : "v", plain = enumerated(c) ? "reylo::Enum::cast(v)" : given;
  const takes = statements.has(`${k}_where_read`);
  return `async fn ${k}_filtered(db: &Client, id: u32, value: &str) {
    let say = |place: &str, result: Result<(), String>| say(${literal(k)}, value, place, result);
    let Ok(row) = (queries::${k}_column_read::Query { id }).run(db).await else { say("list read", Err("unheld: ".into())); ${takes ? `say("where read", Err("unheld: ".into()));` : ""} return };
    let v = row.unwrap().v;
    let list = queries::${k}_list_read::query!();
    say("list read", match queries::${k}_list_read::filter!(list, "id = {id:UInt32}", id = id).run(db).await { Ok(rows) if rows.iter().map(|r| format!("{:?}", r.v)).eq([format!("{v:?}")]) => Ok(()), Ok(rows) => Err(format!("wrong: {v:?} was read as {:?}", rows.iter().map(|r| &r.v).collect::<Vec<_>>())), Err(e) => Err(e.to_string()) });
    ${takes ? `let plain = { let v = v.clone(); (queries::${k}_where_read::Query { v: ${plain} }).run(db).await.${ids} };
    let found = queries::${k}_list_read::filter!(list, ${literal(`v = {v:${c.type}}`)}, v = ${given}).run(db).await.${ids};
    say("where read", if plain == found { plain.map(|_| ()) } else { Err(format!("wrong: a statement finds {plain:?}, and a filter {found:?}")) });` : ""}
}`;
});
const functions = Object.entries(cases).flatMap(([k, c]) =>
  Object.entries(places(c)).flatMap(([place, p], nth) => {
    const [read, write] = [`${k}_${place}_read`, `${k}_${place}_write`];
    if (!statements.has(read)) return [];
    const found = (module: string, pattern: RegExp) => { const at = pattern.exec(modules.get(module) ?? ""); if (!at) throw new Error(`${module} holds no ${pattern}`); return at[1]!; };
    const made: Made = {
      leaf: (v) => (enumerated(c) ? `reylo::Enum::cast(${v})` : v),
      struct: (field) => `queries::${write}::${found(write, new RegExp(`pub struct (?!Params|Row)(\\w+)[^{]*\\{[^}]*\\bpub ${field}:`))}`,
      get read() { return `queries::${read}::${found(read, /pub enum (\w+)\s*\{[^}]*\b(?:UUID|String)\(/)}`; },
      variant: /^\w+/.exec(c.type)![0],
    };
    // A text of any bytes, in hexadecimal.
    const text = /String/.test(c.type) ? `hex(toString(tuple(${p.column})))` : `toString(tuple(${p.column}))`;
    const stored = statements.has(write)
      ? `match (queries::${write}::Query { id: id + ${1000 * nth}, v: ${p.takes(made)} }).run(db).await {
                Ok(()) => same(one(db, &format!(${literal(`select ${text} from in_${k} where id = {id}`)})).await, one(db, &format!(${literal(`select ${text} from out_${k} where id = {id} + ${1000 * nth}`)})).await),
                Err(e) => Err(e.to_string()),
            }`
      : "Ok(())";
    const own = place === "column" ? `{ let text = one(db, &format!(${literal(`select ${textOf(c, "v")} from in_${k} where id = {id}`)})).await; let text = text.as_str(); let v = v.clone(); if !(${c.own}) { return say("column read", Err(format!("wrong: {v:?} was read for {text}"))) } say("column read", Ok(())); }` : `say(${literal(`${place} read`)}, Ok(()));`;
    return [`async fn ${k}_${place}(db: &Client, id: u32, value: &str) {
    let say = |place: &str, result: Result<(), String>| say(${literal(k)}, value, place, result);
    match (queries::${read}::Query { id }).run(db).await {
        Ok(row) => {
            let v = row.unwrap().v;
            ${own}
            ${statements.has(write) ? `let result = ${stored};
            say(${literal(`${place} write`)}, result);` : ""}
        }
        Err(e) => { say(${literal(`${place} read`)}, Err(e.to_string())); ${statements.has(write) ? `say(${literal(`${place} write`)}, Err("unheld: ".into()));` : ""} }
    }
}`];
  }),
);
writeFileSync(
  path.join(app, "src/main.rs"),
  `// Written by rust/matrix/clickhouse.ts.
#![allow(unused, clippy::all)]
mod queries;
use reylo::clickhouse::Client;
async fn one(db: &Client, sql: &str) -> String {
    db.query_raw(sql).fetch_one::<String>().await.unwrap_or_else(|e| panic!("{sql}: {e}"))
}
fn same(want: String, got: String) -> Result<(), String> {
    if got == want { Ok(()) } else { Err(format!("wrong: {want} was stored as {got}")) }
}
fn say(kind: &str, value: &str, place: &str, result: Result<(), String>) {
    let (result, why) = match result { Ok(()) => ("exact", String::new()), Err(why) if why.starts_with("wrong: ") => ("wrong", why[7..].to_string()), Err(why) if why.starts_with("unheld: ") => ("unheld", String::new()), Err(why) => ("refused", why) };
    println!("{}", serde_json::json!({ "type": kind, "value": value, "place": place, "result": result, "why": why }));
}
${[...functions, ...filters].join("\n")}
#[tokio::main]
async fn main() {
    let of = |name: &str| std::env::var(name).unwrap();
    let db = &Client::default().with_url(of("MATRIX_SERVER")).with_user(of("MATRIX_USER")).with_password(of("MATRIX_PASSWORD")).with_database("rust_matrix");
${Object.entries(cases).flatMap(([k, c]) => Object.keys(places(c)).filter((place) => statements.has(`${k}_${place}_read`)).flatMap((place) => c.values.map((value, i) => `    ${k}_${place}(db, ${i + 1}, ${literal(shown(value))}).await;`))).join("\n")}
${Object.entries(cases).filter(([k]) => statements.has(`${k}_column_read`)).flatMap(([k, c]) => c.values.map((value, i) => `    ${k}_filtered(db, ${i + 1}, ${literal(shown(value))}).await;`)).join("\n")}
}
`,
);
const ran = spawnSync("cargo", ["run", "-q"], { cwd: app, encoding: "utf8", maxBuffer: 1 << 28, env: { ...process.env, DATABASE_URL: `clickhouse+http://${server.username}:${server.password}@${server.host}/rust_matrix`, TZ: "Pacific/Apia", MATRIX_SERVER: server.origin, MATRIX_USER: user, MATRIX_PASSWORD: password, CARGO_TARGET_DIR: path.join(root, "target", "rust-matrix", "target-clickhouse") } });
for (const line of ran.stdout.split("\n").filter(Boolean)) outcomes.push({ ...JSON.parse(line), times: 1 });
if (ran.status !== 0) throw new Error(`the program failed:\n${ran.stderr.slice(0, 3000)}\n…\n${ran.stderr.slice(-3000)}`);

// A value a statement takes and the program never sent there is wrong.
const sent = new Set(outcomes.map((o) => `${o.type} ${o.place} ${o.value}`));
for (const [k, c] of Object.entries(cases)) {
  for (const place of Object.keys(places(c)).flatMap((place) => [`${place} read`, `${place} write`]).concat("list read", "where read")) {
    if (!statements.has(`${k}_${place.replace(" ", "_")}`)) continue;
    for (const value of c.values) if (!sent.has(`${k} ${place} ${shown(value)}`)) outcomes.push({ type: k, value, place, result: "wrong", why: "it didn't run", times: 1 });
  }
}

// Each outcome that isn't exact, beside the counts.
const count = (result: Outcome["result"]) => outcomes.filter((o) => o.result === result).reduce((sum, o) => sum + o.times, 0);
const lines = new Map<string, string[]>();
for (const o of outcomes) {
  if (o.result === "exact" || o.result === "unheld") continue;
  // Without where in the parameter the value stands, which its place says.
  const why = o.why.replace(/^(the parameter v: )(?:(?:element \d+|its key|its value|[xnyzq]|y z): )+/, "$1");
  const key = `${o.result} | ${cases[o.type]!.type} | ${o.value} | ${why}`;
  lines.set(key, [...(lines.get(key) ?? []), o.place]);
}
const summary = `${name} on clickhouse 0.15: ${count("exact")} exact, ${count("refused")} refused, ${count("wrong")} wrong, ${count("unheld")} writes of a value whose read is refused`;
const report = `${[summary, "", ...[...lines].map(([key, places]) => `${key} | ${[...new Set(places)].join(", ")}`)].join("\n")}\n`;
const kept = path.join(import.meta.dirname, "results", `${name}.txt`);
console.log(summary);
if (bless) writeFileSync(kept, report);
const before = existsSync(kept) ? readFileSync(kept, "utf8") : "";
if (before !== report) {
  writeFileSync(`${kept}.new`, report);
  console.log(report);
  throw new Error(`it differs from ${path.relative(root, kept)}: read what changed, and run again with --bless where each is right`);
}
if (count("wrong")) throw new Error("a value came back as another");
