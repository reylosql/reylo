// Every kind of SQL Server value, in every place a statement can hold one, read and written through the Rust that
// Reylo generates for tiberius, on a live server, and compared with the text the server gives for what it holds.
//
//   node rust/matrix/sqlserver.ts [--chrono | --text] [--bless]
//
// With --text, each decimal, date and time is a `String`, with no library of them on, and is held to its text in
// ISO 8601 with its type's digits too.
//
// REYLO_TEST_SQLSERVER names the server, on which it makes a database `rust_matrix`, REYLO_ENGINE_PATH the reylo
// binary, else target/debug/reylo, and SQLCMD the command that runs sqlcmd as an administrator. A value read is exact
// where it goes back through a parameter as the text the database had, and one written where the database stores that
// text. Each value in each place is exact, refused with a reason, or wrong, as one that didn't run is, which fails the
// run. results/ holds each run's counts and every value that isn't exact, and a run that differs from it fails;
// --bless writes it.
//
// The process and the values are in time zones of their own.
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { hasText, project } from "./texts.ts";

/** A type, its values as SQL, the text two values of it are compared by, the number a document writes where that is another, and how a Rust value `v` goes into a parameter. */
type Case = { type: string; values: string[]; text?: string; held?: string; pass?: string; without?: ("param" | "json" | "column" | "where")[]; from?: string; within?: string[] };

const bytes = "convert(varchar(max), convert(varbinary(max), v), 2)";
const everyByte = `0x${Array.from({ length: 256 }, (_, i) => i.toString(16).padStart(2, "0")).join("")}`;
const flags = process.argv.slice(2);
const chrono = flags.includes("--chrono"), asText = flags.includes("--text"), bless = flags.includes("--bless");
const all: Record<string, Case> = {
  bit: { type: "bit", values: ["0", "1"] },
  tinyint: { type: "tinyint", values: ["0", "255"] },
  smallint: { type: "smallint", values: ["-32768", "32767"] },
  int: { type: "int", values: ["-2147483648", "2147483647"] },
  bigint: { type: "bigint", values: ["-9223372036854775808", "9223372036854775807", "9007199254740993"] },
  real: { type: "real", text: "convert(varchar(40), v, 3)", values: ["0.1", "3.4028235e38", "1.17549435e-38", "-0e0", "16777217"] },
  // SQL Server writes 16 digits of one inside JSON.
  float: { type: "float", text: "convert(varchar(40), v, 3)", held: "json_value((select v for json path, without_array_wrapper), '$.v')", values: ["0.1", "1.7976931348623157e308", "2.2250738585072014e-308", "-0e0", "0.9073038322028689", "1.2345678901234567e-9"] },
  decimal: { type: "decimal(38,10)", values: ["0", "-1.5", "9999999999999999999999999999.9999999999", "7922816251426433759354395033.5"] },
  decimal_small: { type: "decimal(38,38)", values: ["0.00000000000000000000000000000000000001", "0.1234567890123456789012345678", "-0.1"] },
  numeric: { type: "numeric(10,2)", values: ["0.10", "-99999999.99"] },
  money: { type: "money", text: "convert(varchar(40), v, 2)", values: ["0", "-0.0001", "12.34", "275000000000.0004", "-274893304148.3237", "549755813887.9999", "-549755813887.9999", "549755813888", "922337203685477.5807", "-922337203685477.5808"] },
  smallmoney: { type: "smallmoney", text: "convert(varchar(40), v, 2)", values: ["214748.3647", "-214748.3648"] },
  uniqueidentifier: { type: "uniqueidentifier", values: ["'6F9619FF-8B86-D011-B42D-00C04FC964FF'", "'00000000-0000-0000-0000-000000000000'"] },
  date: { type: "date", text: "convert(varchar(40), v, 126)", values: ["'2026-12-29'", "'0001-01-01'", "'9999-12-31'", "'2000-02-29'"] },
  time: { type: "time", text: "convert(varchar(40), v, 126)", values: ["'00:00'", "'23:59:59.9999999'", "'12:34:56.0000001'"] },
  time_0: { type: "time(0)", text: "convert(varchar(40), v, 126)", values: ["'23:59:59'"] },
  datetime2: { type: "datetime2", text: "convert(varchar(40), v, 126)", values: ["'2026-12-29T12:00:00.1234567'", "'0001-01-01T00:00:00'", "'9999-12-31T23:59:59.9999999'", "'2026-03-08T02:30:00'"] },
  datetime2_3: { type: "datetime2(3)", text: "convert(varchar(40), v, 126)", values: ["'2026-12-29T12:00:00.123'"] },
  datetime: { type: "datetime", text: "convert(varchar(40), v, 126)", values: ["'1753-01-01T00:00:00'", "'9999-12-31T23:59:59.997'", "'2026-12-29T12:00:00.003'", "'1899-12-31T23:59:59.007'"] },
  smalldatetime: { type: "smalldatetime", text: "convert(varchar(40), v, 126)", values: ["'1900-01-01T00:00:00'", "'2079-06-06T23:59:00'"] },
  datetimeoffset: { type: "datetimeoffset", text: "convert(varchar(40), v, 121)", values: ["'2026-12-29T12:00:00.1234567+05:30'", "'0001-01-01T14:00:00+14:00'", "'9999-12-31T09:59:59.9999999-14:00'", "'2026-12-29T00:30:00+00:00'"] },
  char: { type: "char(5)", text: bytes, values: ["'ab'"], pass: "&v" },
  varchar: { type: "varchar(20)", text: bytes, values: ["''", "'ab '", "'é'", "'€'"], pass: "&v" },
  varchar_max: { type: "varchar(max)", text: bytes, values: ["replicate(cast('a' as varchar(max)), 9000)"], pass: "&v" },
  varchar_utf8: { type: "varchar(20) collate Latin1_General_100_CI_AS_SC_UTF8", text: bytes, values: ["N'é😀'"], pass: "&v" },
  nchar: { type: "nchar(5)", text: bytes, values: ["N'é😀'"], pass: "&v" },
  nvarchar: { type: "nvarchar(20)", text: bytes, values: ["N''", "N'é😀'", "N'a\"\\ '"], pass: "&v" },
  nvarchar_max: { type: "nvarchar(max)", text: bytes, values: ["replicate(cast(N'é' as nvarchar(max)), 5000)"], pass: "&v" },
  text: { type: "text", text: "convert(varchar(max), v)", values: ["'ab'"], pass: "&v", without: ["json", "where"] },
  ntext: { type: "ntext", text: "convert(nvarchar(max), v)", values: ["N'é'"], pass: "&v", without: ["json", "where"] },
  binary: { type: "binary(4)", text: bytes, values: ["0x00ff10aa", "0x01"] },
  varbinary: { type: "varbinary(300)", text: bytes, values: ["0x", "0x00ff10", everyByte] },
  varbinary_max: { type: "varbinary(max)", text: bytes, values: ["convert(varbinary(max), replicate(cast('a' as varchar(max)), 9000))"] },
  image: { type: "image", text: "convert(varchar(max), convert(varbinary(max), v), 2)", values: ["0x00ff"], without: ["json", "where"] },
  xml: { type: "xml", text: "convert(nvarchar(max), v)", values: ["N'<a b=\"1\">é</a>'", "N'x<b/>'"], without: ["param", "where"] },
  // What a cast keeps: a time is cut to it, and a decimal it would round is refused.
  decimal_6_2: { type: "decimal(6,2)", from: "decimal(38,10)", values: ["1.5", "-9999.99", "1.505", "10000"], within: ["1.50", "-9999.99", "", ""] },
  datetime2_kept: { type: "datetime2(3)", text: "convert(varchar(40), v, 126)", from: "datetime2", values: ["'2026-12-31T23:59:59.9996'", "'1999-12-31T23:59:59.9999999'"], within: ["2026-12-31T23:59:59.999", "1999-12-31T23:59:59.999"] },
  time_kept: { type: "time(3)", text: "convert(varchar(40), v, 126)", from: "time", values: ["'23:59:59.9999999'"], within: ["23:59:59.999"] },
  datetime_kept: { type: "datetime", text: "convert(varchar(40), v, 126)", from: "datetime2", values: ["'2026-12-31T23:59:59.9999999'", "'2026-12-31T23:59:59.0029999'"], within: ["2026-12-31T23:59:59.997", "2026-12-31T23:59:59"] },
  smalldatetime_kept: { type: "smalldatetime", text: "convert(varchar(40), v, 126)", from: "datetime2", values: ["'2026-12-31T23:59:59.9999999'"], within: ["2026-12-31T23:59:00"] },
  datetimeoffset_kept: { type: "datetimeoffset(0)", text: "convert(varchar(40), v, 121)", from: "datetimeoffset", values: ["'2026-12-31T23:59:59.9999999+05:30'"], within: ["2026-12-31 23:59:59 +05:30"] },
};

// A parameter borrows a text.
const cases = asText ? Object.fromEntries(Object.entries(all).filter(([, c]) => hasText(c.type)).map(([k, c]) => [k, { ...c, pass: "&v" }])) : all;
/** A value's text in ISO 8601, and how many digits of a second its type has. */
const iso = (type: string) => (/^date$/.test(type) ? 0 : /^datetime$/.test(type) ? 3 : /^smalldatetime/.test(type) ? 0 : Number(/\((\d)\)/.exec(type)?.[1] ?? 7));

const root = path.resolve(import.meta.dirname, "../..");
const name = `sqlserver-${asText ? "text" : chrono ? "chrono" : "jiff"}`;
const app = path.join(root, "target", "rust-matrix", name);
const reylo = process.env.REYLO_ENGINE_PATH ?? path.join(root, "target/debug/reylo");
rmSync(path.join(app, "sql"), { recursive: true, force: true });
for (const dir of ["sql", "src"]) mkdirSync(path.join(app, dir), { recursive: true });
if (asText) writeFileSync(path.join(app, ".reylo.yaml"), project());

// The database: a table for each type, with a row for each value, and one its parameters write to.
const url = process.env.REYLO_TEST_SQLSERVER!.replace(/\/\w+(\?|$)/, "/rust_matrix$1");
const [sqlcmd, ...sqlcmdArguments] = (process.env.SQLCMD ?? "sqlcmd").split(" ");
function run(database: string, statements: string[]): void {
  const { status, stdout, stderr } = spawnSync(sqlcmd!, [...sqlcmdArguments, "-d", database, "-I", "-b"], { input: `${statements.join("\nGO\n")}\nGO\n`, encoding: "utf8" });
  if (status !== 0) throw new Error(`sqlcmd failed on ${database}:\n${stdout.slice(-2000)}${stderr}`);
}
run("master", ["if db_id('rust_matrix') is not null alter database rust_matrix set single_user with rollback immediate", "drop database if exists rust_matrix", "create database rust_matrix collate Latin1_General_100_CI_AS"]);
run("rust_matrix", Object.entries(cases).flatMap(([k, c]) => [
  `create table t_${k} (id int primary key, v ${c.from ?? c.type} not null)`,
  `create table w_${k} (id int identity(1, 1) primary key, v ${c.type} not null)`,
  ...c.values.map((value, i) => `insert into t_${k} values (${i + 1}, ${value})`),
]));

// A statement for each place, each a file of its own.
const statements = new Map<string, string>();
for (const [k, c] of Object.entries(cases)) {
  const add = (place: "column" | "param" | "json" | "list" | "where" | "cast", sql: string) => place !== "cast" && c.without?.includes(place as "where") || statements.set(`${k}_${place}`, sql);
  add("column", `select v from t_${k} where id = @id`);
  if (c.from) {
    add("cast", `insert into w_${k} (v) values (:v::${c.type})`);
    continue;
  }
  add("param", `insert into w_${k} (v) values (@v)`);
  add("list", `select id, v from t_${k}`);
  add("where", `select id from t_${k} where v = @v`);
  add("json", `select (select v from t_${k} where id = @id for json path) as doc`);
}
const fileOf = (statement: string) => path.join(app, "sql", `${statement}.sql`);
for (const [statement, sql] of statements) writeFileSync(fileOf(statement), `${sql}\n`);

// The crate, whose features pick the Rust types.
writeFileSync(path.join(app, "src/main.rs"), "fn main() {}\n");
const features = ["tiberius_0_13", "macros", "uuid", ...(asText ? [] : chrono ? ["chrono", "bigdecimal"] : ["jiff", "rust_decimal"])];
writeFileSync(
  path.join(app, "Cargo.toml"),
  `[package]
name = "rust-matrix"
version = "0.0.0"
edition = "2021"

[workspace]

[dependencies]
reylo = { path = ${JSON.stringify(path.join(root, "rust/reylo"))}, default-features = false, features = ${JSON.stringify(features)} }
tiberius = { version = "0.13", default-features = false, features = ["tds73", "rustls"] }
serde_json = "1"
tokio = { version = "1", features = ["macros", "net", "rt-multi-thread"] }
tokio-util = { version = "0.7", features = ["compat"] }
`,
);
writeFileSync(path.join(app, "Cargo.lock"), readFileSync(path.join(root, "Cargo.lock")));

// The modules, without the statements Reylo refuses, each kept with its reason.
type Outcome = { type: string; value: string; place: string; result: "exact" | "refused" | "wrong" | "unheld"; why: string; times: number };
const outcomes: Outcome[] = [];
for (;;) {
  const generated = spawnSync(reylo, ["generate:rust-tiberius", "sql", "--out", "src/queries.rs"], { cwd: app, encoding: "utf8", env: { ...process.env, DATABASE_URL: url } });
  if (generated.status === 0) break;
  const said = `${generated.stdout}${generated.stderr}`;
  const refused = [...said.matchAll(/sql\/(\w+)\.sql(?::\d+:\d+)?(?: - error)?: (.*)/g)].filter(([, file]) => statements.delete(file!));
  if (/enable reylo's/.test(said) || !refused.length) throw new Error(`reylo generate failed:\n${said}`);
  for (const [, file, why] of refused) {
    const type = Object.keys(cases).filter((k) => file!.startsWith(`${k}_`)).sort((a, b) => b.length - a.length)[0]!;
    outcomes.push({ type, value: "every value", place: file!.slice(type.length + 1), result: "refused", why: why!, times: cases[type]!.values.length });
    rmSync(fileOf(file!));
  }
}

const shown = (value: string) => (value.length > 60 ? `${value.slice(0, 57)}…` : value);

// The program: for each value, what each place gives, and that value back through each parameter.
const literal = (text: string) => JSON.stringify(text);
const functions = Object.entries(cases).map(([k, c]) => {
  const has = (place: string) => statements.has(`${k}_${place}`);
  const text = c.text ?? "convert(varchar(max), v)";
  const write = c.from ? "cast" : "param";
  const stored = `match (queries::${k}_${write}::Query { v: ${c.pass ?? "v"} }).run(db).await { Ok(_) => same(&text, one(db, ${literal(`select top 1 ${text} from w_${k} order by id desc`)}).await), Err(e) => refused(&text, e) }`;
  const goes = (from: string) => (has(write) ? `{ let v = ${from}; ${stored} }` : `prints(${literal(k)}, &format!("{:?}", ${from}), &text)`);
  const failed = (place: string, to = "") => `Err(e) => { say(${literal(place)}, Err(e.to_string())); ${to} }`;
  return `async fn case_${k}(db: &mut Db, id: i32, value: &str) {
    let say = |place: &str, result: Result<(), String>| say(${literal(k)}, value, place, result);
    let text = ${c.from ? `[${c.within!.map(literal).join(", ")}][id as usize - 1].to_string()` : `one(db, &format!(${literal(`select ${text} from t_${k} where id = {id}`)})).await`};
    match (queries::${k}_column::Query { id }).run(db).await {
        Ok(row) => { let result = ${goes("row.unwrap().v")}; ${c.from ? "" : `say("column", result.clone()); `}${has(write) ? `say(${literal(write)}, result);` : ""} }
        ${failed("column", has(write) ? `say(${literal(write)}, Err("unheld: ".into()));` : "")}
    }
    ${has("list") ? `if let Ok(row) = (queries::${k}_column::Query { id }).run(db).await {
        let v = row.unwrap().v;
        let list = queries::${k}_list::query!();
        say("list", match queries::${k}_list::filter!(list, "id = @id", id = id).run(db).await { Ok(rows) if rows.iter().map(|r| format!("{:?}", r.v)).eq([format!("{v:?}")]) => Ok(()), Ok(rows) => Err(format!("wrong: {v:?} was read as {:?}", rows.iter().map(|r| &r.v).collect::<Vec<_>>())), Err(e) => Err(e.to_string()) });
        ${has("where") ? `let plain = { let v = v.clone(); (queries::${k}_where::Query { v: ${c.pass ?? "v"} }).run(db).await.map(|rows| rows.iter().map(|r| r.id).collect::<std::collections::BTreeSet<_>>()).map_err(|e| e.to_string()) };
        let found = queries::${k}_list::filter!(list, "v = @v", v = ${c.pass ?? "v"}).run(db).await.map(|rows| rows.iter().map(|r| r.id).collect::<std::collections::BTreeSet<_>>()).map_err(|e| e.to_string());
        say("where", if plain == found { plain.map(|_| ()) } else { Err(format!("wrong: a statement finds {plain:?}, and a filter {found:?}")) });` : ""}
    } else { say("list", Err("unheld: ".into())); ${has("where") ? `say("where", Err("unheld: ".into()));` : ""} }` : ""}
    ${asText && !c.from ? `let shown = ${/^(?:date|time|small)/.test(c.type) && c.type !== "smallmoney" ? `iso(one(db, &format!(${literal(`select convert(varchar(40), v, 126) from t_${k} where id = {id}`)})).await, ${iso(c.type)})` : "text.clone()"};
    match (queries::${k}_column::Query { id }).run(db).await { Ok(row) => { let v = row.unwrap().v; say("text", if v == shown { Ok(()) } else { Err(format!("wrong: {shown} was read as {v}")) }) } ${failed("text")} }` : ""}
    ${has("json") ? `${c.held ? `let text = one(db, &format!(${literal(`select ${c.held} from t_${k} where id = {id}`)})).await;\n    ` : ""}match (queries::${k}_json::Query { id }).run(db).await { Ok(row) => { let result = ${goes("row.doc.unwrap().remove(0).v")}; say("json", result); } ${failed("json")} }` : ""}
}`;
});
writeFileSync(
  path.join(app, "src/main.rs"),
  `// Written by rust/matrix/sqlserver.ts.
#![allow(unused, clippy::all)]
mod queries;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};
type Db = tiberius::Client<Compat<tokio::net::TcpStream>>;
async fn one(db: &mut Db, sql: &str) -> String {
    let row = db.simple_query(sql).await.unwrap().into_row().await.unwrap().unwrap();
    row.get::<&str, _>(0).unwrap_or("NULL").to_string()
}
fn same(want: &str, got: String) -> Result<(), String> {
    // A document's number may have fewer digits than the server's text of the double it is.
    let number = |text: &str| text.parse::<f64>().ok().map(f64::to_bits);
    if got == want || want.contains('e') && number(&got) == number(want) { Ok(()) } else { Err(format!("wrong: {want} was stored as {got}")) }
}
/// A date's or a time's text with a fraction of so many digits, which SQL Server leaves out where they are zeros.
fn iso(text: String, digits: usize) -> String {
    let at = if text.as_bytes().get(2) == Some(&b':') { 8 } else { 19 };
    if digits == 0 || text.len() < at || text.as_bytes().get(at) == Some(&b'.') { text } else { format!("{}.{}{}", &text[..at], "0".repeat(digits), &text[at..]) }
}
/// One a cast doesn't hold is refused, and any other's refusal is its reason.
fn refused(want: &str, e: reylo::tiberius::Error) -> Result<(), String> {
    if want.is_empty() { Ok(()) } else { Err(e.to_string()) }
}
/// A value no parameter takes back is read as it prints.
fn prints(kind: &str, got: &str, want: &str) -> Result<(), String> {
    if got == format!("{want:?}") { Ok(()) } else { Err(format!("wrong: {want} was read as {got}")) }
}
fn say(kind: &str, value: &str, place: &str, result: Result<(), String>) {
    let (result, why) = match result { Ok(()) => ("exact", String::new()), Err(why) if why.starts_with("wrong: ") => ("wrong", why[7..].to_string()), Err(why) if why.starts_with("unheld: ") => ("unheld", String::new()), Err(why) => ("refused", why) };
    println!("{}", serde_json::json!({ "type": kind, "value": value, "place": place, "result": result, "why": why }));
}
${functions.join("\n")}
#[tokio::main]
async fn main() {
    let config = tiberius::Config::from_jdbc_string(&std::env::var("MATRIX_SERVER").unwrap()).unwrap();
    let stream = tokio::net::TcpStream::connect(config.get_addr()).await.unwrap();
    let db = &mut tiberius::Client::connect(config, stream.compat_write()).await.unwrap();
${Object.entries(cases).flatMap(([k, c]) => c.values.map((value, i) => `    case_${k}(db, ${i + 1}, ${literal(shown(value))}).await;`)).join("\n")}
}
`,
);
const at = new URL(url.replace(/^\w+:/, "http:"));
const server = `jdbc:sqlserver://${at.hostname}:${at.port};databaseName=rust_matrix;user=${decodeURIComponent(at.username)};password=${decodeURIComponent(at.password)};encrypt=true;trustServerCertificate=true`;
const ran = spawnSync("cargo", ["run", "-q"], { cwd: app, encoding: "utf8", maxBuffer: 1 << 28, env: { ...process.env, DATABASE_URL: url, TZ: "Pacific/Apia", MATRIX_SERVER: server, CARGO_TARGET_DIR: path.join(root, "target", "rust-matrix", "target-sqlserver") } });
for (const line of ran.stdout.split("\n").filter(Boolean)) outcomes.push({ ...JSON.parse(line), times: 1 });
if (ran.status !== 0) throw new Error(`the program failed:\n${ran.stderr.slice(-6000)}`);

// A value a statement takes and the program never sent there is wrong.
const sent = new Set(outcomes.map((o) => `${o.type}_${o.place} ${o.value}`));
for (const [k, c] of Object.entries(cases)) {
  for (const place of c.from ? ["cast"] : ["column", "param", "json", "list", "where"]) {
    if (!statements.has(`${k}_${place}`)) continue;
    for (const value of c.values) if (!sent.has(`${k}_${place} ${shown(value)}`)) outcomes.push({ type: k, value, place, result: "wrong", why: "it didn't run", times: 1 });
  }
}

// Each outcome that isn't exact, beside the counts.
const count = (result: Outcome["result"]) => outcomes.filter((o) => o.result === result).reduce((sum, o) => sum + o.times, 0);
const lines = new Map<string, string[]>();
for (const o of outcomes) {
  if (o.result === "exact" || o.result === "unheld") continue;
  const key = `${o.result} | ${cases[o.type]!.from ? o.type : cases[o.type]!.type} | ${o.value} | ${o.why}`;
  lines.set(key, [...(lines.get(key) ?? []), o.place]);
}
const summary = `${name} on tiberius 0.13: ${count("exact")} exact, ${count("refused")} refused, ${count("wrong")} wrong, ${count("unheld")} writes of a value whose read is refused`;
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
