// Every kind of value, in every place a statement can hold one, read and written through the Rust that Reylo
// generates, on a live database, and compared with the text the database gives for what it holds.
//
//   node rust/matrix/matrix.ts <postgres|mysql|sqlite> [--chrono | --time | --text] [--sqlx 0.8 | --tokio-postgres] [--bless]
//
// With --text, each decimal, date and time is a `String`, with no library of them on, and is held to the text
// TypeScript gives for the value too.
//
// REYLO_TEST_PG and REYLO_TEST_MYSQL name the servers, on which it makes a database `rust_matrix`, and
// REYLO_ENGINE_PATH the reylo binary, else target/debug/reylo. MySQL's client is the one in MYSQL_CONTAINER,
// else the one on the PATH. A value read is exact where it goes back through a parameter as the text the database
// had, and one written where the database stores that text. Each value in each place is exact, refused with a
// reason, or wrong, as one that didn't run is, which fails the run. Two are counted apart: JSON with no schema,
// whose numbers Rust reads as an f64, and a write of a value whose read is refused, which Rust has none of. results/ holds each run's counts and every value that isn't exact, and a run that
// differs from it fails; --bless writes it.
//
// The process, the session and the values are each in a time zone of their own, and the program runs twice: with
// sqlx's statements kept prepared, and with none, as a pooler in transaction mode needs. On tokio-postgres, each
// is sent with its parameters in one message, and then prepared first.
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { readDate, readInterval, readTimestamp, readTimestamptz } from "../../src/values.ts";
import { datesOf, hasText, project } from "./texts.ts";
import { mysql, postgres, postgresTypes, sqlite, type Case } from "./values.ts";

const root = path.resolve(import.meta.dirname, "../..");
const [dialect, ...flags] = process.argv.slice(2);
const dates = datesOf(flags), asText = dates === "text", bless = flags.includes("--bless");
const sqlx = flags.includes("--sqlx") ? flags[flags.indexOf("--sqlx") + 1]! : "0.9";
const tokio = flags.includes("--tokio-postgres"), driver = tokio ? "tokio-postgres 0.7" : `sqlx ${sqlx}`;
const all = { postgres, mysql, sqlite }[dialect ?? ""];
if (!all) throw new Error("name a database: postgres, mysql or sqlite");
if (tokio && dialect !== "postgres") throw new Error("tokio-postgres is Postgres's driver");
// What a query goes through on sqlx, which has no multiranges, tokio-postgres reads as it is.
const every: Record<string, Case> = tokio ? Object.fromEntries(Object.entries(all).map(([k, c]) => [k, c.through ? { ...c, through: undefined, pass: undefined } : c])) : all;
// A parameter borrows a text, but no range of them. SQLite's is the text as stored.
const ofText = (c: Case): Case => (/range$/.test(c.type) ? c : { ...c, pass: { param: "&v", ...c.pass }, ...(c.shown && { shown: c.values.map((v) => (v.startsWith("'") ? v.slice(1, -1) : "")) }) });
const cases = asText ? Object.fromEntries(Object.entries(every).filter(([, c]) => hasText(c.type) && c.type !== "money").map(([k, c]) => [k, ofText(c)])) : every;
const name = `${dialect}${tokio ? "-tokio" : ""}-${dates}`;
const app = path.join(root, "target", "rust-matrix", `${name}-${tokio ? "0.7" : sqlx}`);
const reylo = process.env.REYLO_ENGINE_PATH ?? path.join(root, "target/debug/reylo");
rmSync(path.join(app, "sql"), { recursive: true, force: true });
for (const dir of ["sql/nested", "src"]) mkdirSync(path.join(app, dir), { recursive: true });
// The arrays of more than one dimension, in a project of their own that types them so.
writeFileSync(path.join(app, "sql/nested/.reylo.yaml"), asText ? project("allow_nested_arrays: true\n") : "allow_nested_arrays: true\n");
if (asText) writeFileSync(path.join(app, ".reylo.yaml"), project());

// The database: a table for each type, with a row for each value.
const quote = (text: string) => `'${text.replaceAll("'", "''")}'`;
const url = (() => {
  if (dialect === "sqlite") return `sqlite:${path.join(app, "matrix.db")}`;
  const server = new URL(process.env[dialect === "postgres" ? "REYLO_TEST_PG" : "REYLO_TEST_MYSQL"]!);
  server.pathname = "/rust_matrix";
  return server.href;
})();
const columnOf = (c: Case) => `${c.from ?? c.type} not null${c.check ? ` check (${c.check})` : ""}`;
const setup: string[] = [];
for (const [k, c] of Object.entries(cases)) {
  setup.push(`create table t_${k} (id int primary key, v ${columnOf(c)})`);
  if (dialect === "postgres") setup.push(`create type pair_${k} as (n int, v ${c.type})`, `create table p_${k} (id int primary key, pair pair_${k} not null)`, `create type grid_${k} as (n int, vs ${c.type}[])`);
  else setup.push(`create table w_${k} (id integer primary key ${dialect === "mysql" ? "auto_increment" : ""}, v ${columnOf({ ...c, from: undefined })})`);
  c.values.forEach((value, i) => {
    setup.push(`insert into t_${k} values (${i + 1}, ${dialect === "postgres" ? `${quote(value)}::${c.from ?? c.type}` : value})`);
    if (dialect === "postgres" && !c.from) setup.push(`insert into p_${k} select id, row(1, v)::pair_${k} from t_${k} where id = ${i + 1}`);
  });
}
if (dialect === "postgres") {
  const psql = (at: string, sql: string[]) => execFileSync("psql", [at, "-q", "-v", "ON_ERROR_STOP=1"], { input: `${sql.join(";\n")};\n`, stdio: ["pipe", "ignore", "inherit"] });
  psql(process.env.REYLO_TEST_PG!, ["drop database if exists rust_matrix", "create database rust_matrix"]);
  psql(url, [...["vector", "postgis", "hstore", "ltree", "cube", "citext"].map((e) => `create extension ${e}`), ...postgresTypes, ...setup]);
} else if (dialect === "mysql") {
  const container = process.env.MYSQL_CONTAINER, server = new URL(url);
  const client = container ? ["docker", "exec", "-i", container, "mysql", "-uroot"] : ["mysql", "-h", server.hostname, "-P", server.port, "-uroot"];
  const sql = ["drop database if exists rust_matrix", "create database rust_matrix", "use rust_matrix", "set sql_mode = '', time_zone = '+00:00'", ...setup];
  execFileSync(client[0]!, [...client.slice(1), "--default-character-set=utf8mb4"], { input: `${sql.join(";\n")};\n`, stdio: ["pipe", "ignore", "inherit"] });
} else {
  rmSync(path.join(app, "matrix.db"), { force: true });
  const db = new DatabaseSync(path.join(app, "matrix.db"));
  for (const statement of setup) db.exec(statement);
  db.close();
}

// The text TypeScript gives for each value, from the database's own.
const shownAs = new Map<string, string[]>();
if (asText && dialect !== "sqlite") {
  const on = (sql: string) => {
    const server = new URL(url), container = process.env.MYSQL_CONTAINER;
    const client = dialect === "postgres" ? ["psql", url, "-At", "-q", "-c", sql] : [...(container ? ["docker", "exec", "-i", container, "mysql", "-uroot"] : ["mysql", "-h", server.hostname, "-P", server.port, "-uroot"]), "-N", "-B", "rust_matrix", "-e", `set time_zone = '+00:00'; ${sql}`];
    return execFileSync(client[0]!, client.slice(1), { encoding: "utf8" }).trimEnd().split("\n");
  };
  const readers: [RegExp, (text: string) => unknown][] = dialect === "postgres"
    ? [[/^(?:timestamptz|stamp)/, readTimestamptz], [/^timestamp/, readTimestamp], [/^date/, readDate], [/^(?:interval|span)/, readInterval], [/./, (text) => text]]
    : [[/^timestamp/, (text) => `${text.replace(" ", "T")}Z`], [/^datetime/, (text) => text.replace(" ", "T")], [/./, (text) => text]];
  for (const [k, c] of Object.entries(cases)) {
    if (c.from || /range$/.test(c.type)) continue;
    const reader = readers.find(([type]) => type.test(c.type))![1];
    shownAs.set(k, on(`select ${dialect === "postgres" ? "v::text" : "cast(v as char)"} from t_${k} order by id`).map((text) => String(reader(text))));
  }
}

// A statement for each place, each a file of its own.
const statements = new Map<string, string>();
const fileOf = (statement: string) => path.join(app, "sql", /_nested(?:_[a-z]+)*$/.test(statement) ? "nested" : ".", `${statement}.sql`);
for (const [k, c] of Object.entries(cases)) {
  const add = (place: string, sql: string) => statements.set(`${k}_${place}`, sql);
  if (c.from) {
    add("source", `select v from t_${k} where id = :id${dialect === "postgres" ? "::int" : ""}`);
    if (dialect === "postgres") {
      add("record_member", `select ((input.pair).v)::text as text from :input::row(pair pair_${k} not null) as input`);
      add("member", `select v::text as text from :input::row(v ${c.type} not null)`);
      add("member_array", `select v[1]::text as text from :input::row(v ${c.type}[] not null)`);
      add("nested_member", `select v[1][1]::text as text from :input::row(v ${c.type}[] not null)`);
    } else {
      add("member", `insert into w_${k} (v) select v from :input::row(v ${c.type} not null)`);
      if (!c.without?.includes("cast")) add("cast", `insert into w_${k} (v) values (:v::${c.type})`);
    }
  } else if (dialect === "postgres") {
    add("column", `select v, v::text || '' as text from t_${k} where id = :id::int`);
    add("list", `select id, ${c.through ?? "v"} as v from t_${k}`);
    if (c.through) add("through", `select ${c.through} as v, v::text || '' as text from t_${k} where id = :id::int`);
    add("param", `select (:v::${c.type})::text as text`);
    add("array", `select array[v, null] as v, array[v]::text as text from t_${k} where id = :id::int`);
    add("array_param", `select (:v::${c.type}[])::text as text`);
    add("record", `select pair, (pair).v::text as text from p_${k} where id = :id::int`);
    add("record_member", `select ((input.pair).v)::text as text from :input::row(pair pair_${k} not null) as input`);
    add("member", `select v::text as text from :input::row(v ${c.type} not null)`);
    for (const json of ["json", "jsonb"]) add(json, `select ${json}_build_object('v', v) as doc, ${json}_build_object('v', v)::text as text from t_${k} where id = :id::int`);
    // An array of JSON has one dimension whatever the setting, and is in `array` above.
    if (!/^jsonb?$/.test(c.type)) {
      add("nested", `select array[array[v, null], array[null, v]] as v, array[array[v], array[v]]::text as text from t_${k} where id = :id::int`);
      add("nested_param", `select (:v::${c.type}[])::text as text`);
      add("nested_record", `select row(1, array[array[v, null]])::grid_${k} as grid, array[array[v, null]]::text as text from t_${k} where id = :id::int`);
      add("nested_record_member", `select ((input.grid).vs)::text as text from :input::row(grid grid_${k} not null) as input`);
      add("nested_member", `select ${c.through ? "v[1][1]" : "v"}::text as text from :input::row(v ${c.type}[] not null)`);
      add("nested_json", `select jsonb_build_object('v', array[array[v, null]]) as doc, jsonb_build_object('v', array[array[v, null]])::text as text from t_${k} where id = :id::int`);
    }
  } else {
    add("column", `select v from t_${k} where id = :id`);
    add("list", `select id, v from t_${k}`);
    if (!c.without?.includes("param")) add("where", `select id from t_${k} where v = :v`);
    if (!c.without?.includes("param")) add("param", `insert into w_${k} (v) values (:v)`);
    if (!c.without?.includes("member")) add("member", `insert into w_${k} (v) select v from :input::row(v ${c.type} not null)`);
    add("json", `select json_object('v', v) as doc from t_${k} where id = :id`);
    // One that may be null, where sqlx takes a zero date for a NULL.
    if (shownAs.has(k)) add("nullable", `select max(v) as v from t_${k} where id = :id`);
  }
}
for (const [statement, sql] of statements) writeFileSync(fileOf(statement), `${sql}\n`);

// The crate, whose features pick the Rust types: cargo names them only for one with a program.
writeFileSync(path.join(app, "src/main.rs"), "fn main() {}\n");
const libraries = asText ? ["ipnetwork"] : dates === "chrono" ? ["chrono", "bigdecimal", "ipnet"] : [dates, "rust_decimal", "ipnetwork"];
const features = [tokio ? "tokio_postgres_0_7" : `sqlx_${sqlx.replace(".", "_")}`, dialect!, "macros", "uuid", ...(dialect === "postgres" ? [...libraries, "mac_address", "bit-vec", "pgvector"] : libraries.filter((library) => library !== "ipnetwork" && library !== "ipnet"))];
writeFileSync(
  path.join(app, "Cargo.toml"),
  `[package]
name = "rust-matrix"
version = "0.0.0"
edition = "2021"

[workspace]

[dependencies]
reylo = { path = ${JSON.stringify(path.join(root, "rust/reylo"))}, default-features = false, features = ${JSON.stringify(features)} }
${tokio ? 'tokio-postgres = "0.7"' : `sqlx = { version = "${sqlx}", default-features = false, features = ${JSON.stringify([dialect, "runtime-tokio", "json", "uuid", ...(sqlx === "0.8" && !asText ? ["time", ...(dates === "chrono" ? ["chrono"] : [])] : [])])} }`}
serde_json = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
${dialect === "postgres" ? 'pgvector = { version = "0.4", features = ["halfvec"] }\n' : ""}${dates !== "jiff" ? "" : 'jiff = { version = "1", default-features = false, features = ["std"] }\n'}`,
);
// The versions the workspace is tested with, where it has the same crates.
if (tokio || sqlx === "0.9") writeFileSync(path.join(app, "Cargo.lock"), readFileSync(path.join(root, "Cargo.lock")));

// The modules, without the statements Reylo refuses, each kept with its reason.
type Outcome = { type: string; value: string; place: string; result: "exact" | "refused" | "wrong" | "schemaless" | "unheld"; why: string; times: number };
const outcomes: Outcome[] = [];
const typeOf = (file: string) => Object.keys(cases).filter((k) => file.startsWith(`${k}_`)).sort((a, b) => b.length - a.length)[0]!;
for (;;) {
  const run = spawnSync(reylo, [`generate:rust-${tokio ? "tokio-postgres" : "sqlx"}`, "sql", "--out", "src/queries.rs"], { cwd: app, encoding: "utf8", env: { ...process.env, DATABASE_URL: url } });
  if (run.status === 0) break;
  const refused = [...`${run.stdout}${run.stderr}`.matchAll(/sql\/(?:nested\/)?(\w+)\.sql(?::\d+:\d+)?(?: - error)?: (.*)/g)].filter(([, file]) => statements.delete(file!));
  if (/enable reylo's/.test(`${run.stdout}${run.stderr}`)) throw new Error(`a library is off:\n${run.stdout}${run.stderr}`);
  if (!refused.length) throw new Error(`reylo generate failed:\n${run.stdout}${run.stderr}`);
  for (const [, file, why] of refused) {
    const type = typeOf(file!);
    outcomes.push({ type, value: "every value", place: file!.slice(type.length + 1), result: "refused", why: why!, times: cases[type]!.values.length });
    rmSync(fileOf(file!));
  }
}

// The program: for each value, what each place gives, and that value back through each parameter.
const literal = (text: string) => JSON.stringify(text).replace(/\\\\|\\u([0-9a-f]{4})/g, (escape, code?: string) => (code ? `\\u{${code}}` : escape));
const pascal = (text: string) => text.replace(/(?:^|_)(\w)/g, (_, c: string) => c.toUpperCase());
const functions: string[] = [];
const bound = dialect === "postgres" ? "$1" : "?";
for (const [k, c] of Object.entries(cases)) {
  const has = (place: string) => statements.has(`${k}_${place}`);
  const at = (place: string) => `queries::${k}_${place}`;
  const { param = "v.clone()", member = "v.clone()", element = "v" } = c.pass ?? {};
  const one = (place: string, params: string) => (tokio ? `run!(${at(place)}::SQL, ${at(place)}::Query { ${params} }, db)` : `(${at(place)}::Query { ${params} }).run(db).await`);
  // What the database has for the value, and for what each parameter makes of a Rust value `v` of it.
  const textOf = (v: string) => (dialect === "postgres" ? `${v}::text` : `cast(${dialect === "sqlite" ? `typeof(${v}) || ' ' || quote(${v})` : (c.text ?? "v").replace(/\bv\b/g, () => v)} as ${dialect === "mysql" ? "char" : "text"})`);
  const text = textOf("v");
  const check = c.from ? "fits" : "same";
  const stored = (done: string) => `match ${done} { Ok(_) => ${check}(&text, sqlx::query_scalar(${literal(`select ${text} from w_${k} order by id desc limit 1`)}).fetch_one(db).await), Err(e) => ${c.from ? "fits(&text, Err(e))" : "Err(e.to_string())"} }`;
  const input = (place: string, member: string) => one(place, `input: ${at(place)}::Input { ${member} }`);
  const pair = (v: string) => `${check}(&text, ${input("record_member", `pair: ${at("record_member")}::Pair${pascal(k)} { n: Some(1), v: Some(${v}) }`)}.map(|r| r.map(|r| r.text.text()).text()))`;
  const writers: Record<string, string> = dialect === "postgres"
    ? { param: `same(&text, ${one("param", `v: ${param}`)}.map(|r| r.text.text()))`, member: `${check}(&text, ${input("member", `v: ${member}`)}.map(|r| r.map(|r| r.text.text()).text()))`, record_member: pair(member), member_array: `${check}(&text, ${input("member_array", `v: vec![Some(${member})]`)}.map(|r| r.map(|r| r.text.text()).text()))`, nested_member: `${check}(&text, ${input("nested_member", `v: vec![vec![Some(${member})].into()]`)}.map(|r| r.map(|r| r.text.text()).text()))` }
    : { param: stored(one("param", `v: ${param}`)), member: stored(input("member", `v: ${member}`)), cast: stored(one("cast", `v: ${param}`)) };
  // A nested member goes back with the array it came in, but where no such array is read.
  const writes = Object.entries(writers).filter(([place]) => has(place) && (c.from || c.through || place !== "nested_member"));
  // A read that is refused leaves the places its value would be written to with none.
  const errors = (read: string, to: string[] = []) => `Err(e) => { say(${literal(read)}, Err(e.to_string())); ${to.map((place) => `say(${literal(place)}, Err("unheld: ".into()));`).join(" ")} }`;
  if (c.from) {
    functions.push(`async fn case_${k}(db: &Pool, id: Id, value: &str) {
    let say = |place: &str, result: Result<(), String>| say(${literal(k)}, value, place, result);
    let text = [${c.within!.map(literal).join(", ")}][id as usize - 1];
    let v = ${one("source", "id")}.unwrap().unwrap().v;
    ${writes.map(([place, write]) => `say(${literal(place)}, { let v = v.clone(); ${write} });`).join("\n    ")}
}`);
    continue;
  }
  const reads: string[] = [];
  const source = has("column") ? "column" : "through";
  if (!has(source) || !(writes.length || c.shown)) throw new Error(`nothing says whether a ${k} is read as it is`);
  // A value read is exact where a parameter gives its text again, or it prints what it should.
  const read = c.shown
    ? `match [${c.shown.map(literal).join(", ")}][id as usize - 1] { shown if shown == v.to_string() => Ok(()), shown => Err(format!("wrong: {shown} was read as {v}")) }`
    : "written.iter().find(|(_, result)| result.is_ok()).unwrap_or(&written[0]).1.clone()";
  reads.push(`match ${one(source, "id")} { Ok(row) => { let v = row.unwrap().v; let written: Vec<(&str, Result<(), String>)> = vec![${writes.map(([place, write]) => `(${literal(place)}, { let v = v.clone(); ${write} })`).join(", ")}]; say(${literal(source)}, ${read}); for (place, result) in written { say(place, result); } } ${errors(source, writes.map(([place]) => place))} }`);
  if (shownAs.has(k)) reads.push(`match ${one(source, "id")} { Ok(row) => { let (v, shown) = (row.unwrap().v, [${shownAs.get(k)!.map(literal).join(", ")}][id as usize - 1]); say("text", if v == shown { Ok(()) } else { Err(format!("wrong: {shown} was read as {v}")) }); } ${errors("text")} }`);
  if (has("nullable")) reads.push(`match ${one("nullable", "id")} { Ok(row) => { let shown = [${shownAs.get(k)!.map(literal).join(", ")}][id as usize - 1]; say("nullable", if row.v.as_deref() == Some(shown) { Ok(()) } else { Err(format!("wrong: {shown} was read as {:?}", row.v)) }); } ${errors("nullable")} }`);
  // A row read through a filter is the row, and a value a filter takes is the one a statement does.
  if (has("list")) {
    // The filter's own enum takes one of another statement's as it is, and a SET's list of them.
    const compared = c.pass?.where ?? param, given = compared.includes("Enum::cast(v)") ? "v.clone()" : compared;
    const ids = `map(|rows| rows.iter().map(|r| format!("{:?}", r.id)).collect::<std::collections::BTreeSet<_>>()).map_err(|e| e.to_string())`;
    const filter = dialect === "postgres"
      ? `match ${at("list")}::filter!(list, ${literal(`id = :id and (:v::${c.type})::text || '' = :text || ''`)}, id = id, v = ${given}, text = &text).count().run(db).await { Ok(1) => Ok(()), Ok(_) => Err(format!("wrong: a filter took {text} as another")), Err(e) => Err(e.to_string()) }`
      : `{ let plain = { let v = v.clone(); (${at("where")}::Query { v: ${compared} }).run(db).await.${ids} };
        let found = ${at("list")}::filter!(list, "v = :v", v = ${given}).run(db).await.${ids};
        if plain == found { plain.map(|_| ()) } else { Err(format!("wrong: a statement finds {plain:?}, and a filter {found:?}")) } }`;
    const takes = dialect === "postgres" ? has("param") : has("where");
    reads.push(`if let Ok(row) = ${one(source, "id")} { let v = row.unwrap().v; let list = ${at("list")}::query!();
      say("list", match ${at("list")}::filter!(list, "id = :id", id = id).run(db).await { Ok(rows) if rows.iter().map(|r| seen(&r.v)).eq([seen(&v)]) => Ok(()), Ok(rows) => Err(format!("wrong: {v:?} was read as {:?}", rows.iter().map(|r| &r.v).collect::<Vec<_>>())), Err(e) => Err(e.to_string()) });
      ${takes ? `say("where", ${filter});` : ""} } else { say("list", Err("unheld: ".into())); ${takes ? `say("where", Err("unheld: ".into()));` : ""} }`);
  }
  // An array's and a row value's go back through a parameter of the same type.
  for (const [place, to, write] of [
    ["array", "array_param", `same(&row.text.text(), ${one("array_param", `v: vec![${element}]`)}.map(|r| r.text.text()))`],
    ["record", "record_member", pair(element)],
  ] as const) {
    if (has(place) && !has(to)) throw new Error(`nothing says whether a ${k} in ${place} is read as it is`);
    if (!has(place)) continue;
    const v = place === "array" ? `let [Some(v), None] = <[_; 2]>::try_from(row.v).ok().unwrap() else { panic!("its elements") };` : "assert_eq!(row.pair.n, Some(1)); let v = row.pair.v.unwrap();";
    reads.push(`match ${one(place, "id")} { Ok(row) => { let row = row.unwrap(); ${v} let result = ${write}; ${place === "array" ? `say("array_param", result.clone()); ` : ""}say(${literal(place)}, result); } ${errors(place, place === "array" ? [to] : [])} }`);
  }
  // As are an array's of two dimensions, alone and in a row value, with a NULL in each line.
  if (has("nested") !== has("nested_param") || has("nested_record") !== has("nested_record_member")) throw new Error(`nothing says whether a ${k} is read as it is in an array of two dimensions`);
  if (has("nested")) {
    reads.push(`match ${one("nested", "id")} { Ok(row) => { let row = row.unwrap(); let [Nested::List(first), Nested::List(second)] = two(row.v) else { panic!("its lists") }; let ([Nested::Item(Some(v)), Nested::Item(None)], [Nested::Item(None), Nested::Item(Some(w))]) = (two(first), two(second)) else { panic!("its elements") }; let (first, second) = (${element}, { let v = w; ${element} }); let result = same(&row.text.text(), ${one("nested_param", "v: vec![vec![first].into(), vec![second].into()]")}.map(|r| r.text.text())); say("nested_param", result.clone()); say("nested", result); } ${errors("nested", ["nested_param"])} }`);
  }
  if (has("nested_record")) {
    const grid = `grid: ${at("nested_record_member")}::Grid${pascal(k)} { n: Some(1), vs: Some(vec![vec![Some(${element}), None].into()]) }`;
    reads.push(`match ${one("nested_record", "id")} { Ok(row) => { let row = row.unwrap(); let text = row.text.text(); assert_eq!(row.grid.n, Some(1)); let Ok([Nested::List(line)]) = <[_; 1]>::try_from(row.grid.vs.unwrap()) else { panic!("its list") }; let [Nested::Item(Some(v)), Nested::Item(None)] = two(line) else { panic!("its elements") }; let given = v.clone(); let result = same(&text, ${input("nested_record_member", grid)}.map(|r| r.map(|r| r.text.text()).text())); say("nested_record_member", result.clone()); say("nested_record", result); let v = given; say("nested_member", same(&text, ${input("nested_member", `v: vec![vec![Some(${element}), None].into()]`)}.map(|r| r.map(|r| r.text.text()).text()))); } ${errors("nested_record", ["nested_record_member", "nested_member"])} }`);
  }
  // A value inside JSON the statement builds goes back through a parameter too, as its column's does.
  for (const place of ["json", "jsonb", "nested_json"].filter(has)) {
    const document = tokio ? "row.doc" : "row.doc.0";
    const held = place === "nested_json" ? `inner(${document}.v)` : `${document}.v`;
    const compared = dialect === "postgres"
      ? `let text = row.text.text(); let same = alike(db, &back, &text).await;`
      : `let text = scalar(db, ${literal(`select cast(json_object('v', v) as char) from t_${k} where id = ?`)}, id).await; let same = serde_json::from_str::<serde_json::Value>(&text).unwrap() == serde_json::from_str::<serde_json::Value>(&back).unwrap();`;
    // One in an array is the array's element there too.
    const inside = c.pass?.built ?? (place === "nested_json" ? element : undefined);
    const alone = writes.filter(([to]) => to === "member" || to === "param");
    const goes = alone.filter(([to]) => !(inside && to === "param" && has("member"))).map(([to, write]) => (inside && to === "member" ? write.replace(member, () => inside) : write));
    const result = c.built === "text"
      ? `same(&text, Ok(${held}))`
      : c.built === "geojson"
        ? `{ let back = serde_json::to_string(&row.doc).unwrap(); ${compared} if same { Ok(()) } else { Err(format!("wrong: {text} came back as {back}")) } }`
        : c.shown
          ? `{ let v = ${held}; ${read} }`
          : `{ let v = ${held}; let written: Vec<(&str, Result<(), String>)> = vec![${goes.map((write) => `("", { let v = v.clone(); ${write} })`).join(", ")}]; ${read} }`;
    const kept = c.kept ? `let text = scalar(db, ${literal(`select ${textOf(c.kept.replaceAll("{json}", place === "nested_json" ? "jsonb" : place))} from t_${k} where id = ${bound}`)}, id).await; ` : "";
    reads.push(`match ${one(place, "id")} { Ok(row) => { let row = row.unwrap(); ${kept}let result = ${result}; say(${literal(place)}, result); } ${errors(place)} }`);
  }
  functions.push(`async fn case_${k}(db: &Pool, id: Id, value: &str) {
    let say = |place: &str, result: Result<(), String>| say(${literal(k)}, value, place, result);
    let text = scalar(db, ${literal(`select ${text} from t_${k} where id = ${bound}`)}, id).await;
    ${reads.join("\n    ")}
}`);
}
const pool = { postgres: "PgPool", mysql: "MySqlPool", sqlite: "SqlitePool" }[dialect as "postgres"];
const options = { postgres: "PgPoolOptions", mysql: "MySqlPoolOptions", sqlite: "SqlitePoolOptions" }[dialect as "postgres"];
const zone = { postgres: "set time zone 'America/New_York'", mysql: "select 1", sqlite: "select 1" }[dialect as "postgres"];
const connect = { postgres: "postgres::PgConnectOptions", mysql: "mysql::MySqlConnectOptions", sqlite: "sqlite::SqliteConnectOptions" }[dialect as "postgres"];
const onSqlx = `type Pool = sqlx::${pool};
type Error = sqlx::Error;
async fn scalar(db: &Pool, sql: &'static str, id: Id) -> String { sqlx::query_scalar(sql).bind(id).fetch_one(db).await.unwrap() }
${dialect === "postgres" ? `async fn alike(db: &Pool, a: &str, b: &str) -> bool { sqlx::query_scalar("select $1::jsonb = $2::jsonb").bind(a).bind(b).fetch_one(db).await.unwrap() }` : ""}
async fn connect() -> Pool {
    let options: sqlx::${connect} = std::env::var("DATABASE_URL").unwrap().parse().unwrap();
    let options = if std::env::var_os("AGAIN").is_some() { options.statement_cache_capacity(${dialect === "sqlite" ? 1 : 0}) } else { options };
    sqlx::${dialect}::${options}::new().max_connections(1).after_connect(|db, _| Box::pin(async move { sqlx::Executor::execute(db, ${literal(zone)}).await.map(|_| ()) })).connect_with(options).await.unwrap()
}`;
const onTokio = `use reylo::tokio_postgres::{Error, Prepared};
type Pool = tokio_postgres::Client;
async fn scalar(db: &Pool, sql: &str, id: Id) -> String { db.query_one(sql, &[&id]).await.unwrap().get(0) }
async fn alike(db: &Pool, a: &str, b: &str) -> bool { db.query_one("select $1::text::jsonb = $2::text::jsonb", &[&a, &b]).await.unwrap().get(0) }
macro_rules! run {
    ($sql:expr, $query:expr, $db:expr) => {{ let query = $query; if std::env::var_os("AGAIN").is_none() { query.run($db).await } else { match $db.prepare($sql).await { Ok(statement) => query.run(&Prepared::new($db, &statement)).await, Err(e) => Err(e.into()) } } }};
}
async fn connect() -> Pool {
    let (db, connection) = tokio_postgres::connect(&std::env::var("DATABASE_URL").unwrap(), tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(connection);
    db.batch_execute(${literal(zone)}).await.unwrap();
    db
}`;
writeFileSync(
  path.join(app, "src/main.rs"),
  `// Written by rust/matrix/matrix.ts.
#![allow(unused, clippy::all)]
mod queries;
use reylo::{Enum, Nested};
// A map prints its keys in any order.
fn seen<T: std::fmt::Debug>(v: &T) -> Vec<String> { let text = format!("{v:?}"); let mut parts: Vec<String> = text.trim_matches(['{', '}']).split(", ").map(Into::into).collect(); if text.starts_with('{') { parts.sort() } parts }
fn two<T>(list: Vec<T>) -> [T; 2] { list.try_into().ok().expect("two of them") }
${dialect === "postgres" ? `fn inner<T>(mut lists: Vec<Nested<Option<T>>>) -> T {
    let Some(Nested::List(line)) = lists.pop() else { panic!("its list") };
    let [Nested::Item(Some(v)), Nested::Item(None)] = two(line) else { panic!("its elements") };
    v
}` : ""}
${tokio ? onTokio : onSqlx}
type Id = ${dialect === "sqlite" ? "i64" : "i32"};
trait Text { fn text(self) -> String; }
impl Text for String { fn text(self) -> String { self } }
impl Text for Option<String> { fn text(self) -> String { self.unwrap_or_else(|| "NULL".into()) } }
fn same(want: &str, got: Result<String, Error>) -> Result<(), String> {
    let got = got.map_err(|e| e.to_string())?;
    if got == want { Ok(()) } else { Err(format!("wrong: {want} was stored as {got}")) }
}
// A value past what its member's type holds: what is kept of it, or nothing where it is refused.
fn fits(kept: &str, got: Result<String, Error>) -> Result<(), String> {
    match got {
        Ok(got) if kept.is_empty() => Err(format!("wrong: it was stored as {got}")),
        Err(e) if !kept.is_empty() => Err(format!("wrong: {kept} was refused: {e}")),
        got => same(kept, got),
    }
}
fn say(case: &str, value: &str, place: &str, result: Result<(), String>) {
    let (result, why) = match result { Ok(()) => ("exact", String::new()), Err(why) => match ["wrong", "unheld"].into_iter().find(|kind| why.starts_with(&format!("{kind}: "))) { Some(kind) => (kind, why[kind.len() + 2..].to_string()), None => ("refused", why) } };
    println!("{}", serde_json::json!({ "type": case, "value": value, "place": place, "result": result, "why": why }));
}
${functions.join("\n")}
#[tokio::main]
async fn main() {
    let db = connect().await;
${functions.map((f) => /async fn case_(\w+)/.exec(f)![1]!).map((k) => `    for (id, value) in [${cases[k]!.values.map((v, i) => `(${i + 1}, ${literal(v)})`).join(", ")}] { case_${k}(&db, id, value).await; }`).join("\n")}
}
`,
);
const env = { ...process.env, DATABASE_URL: url, TZ: "Asia/Tokyo", CARGO_TARGET_DIR: path.join(root, "target", "rust-matrix", `build-${tokio ? "tokio-postgres" : sqlx}`) };
execFileSync("cargo", ["build", "-q"], { cwd: app, env, stdio: "inherit" });
const run = (extra: Record<string, string>) => execFileSync(path.join(env.CARGO_TARGET_DIR, "debug/rust-matrix"), { cwd: app, env: { ...env, ...extra }, encoding: "utf8", maxBuffer: 1 << 28 });
const kept = run({}), again = run({ AGAIN: "1" });
if (kept !== again) {
  const other = again.split("\n");
  throw new Error(`a statement sent the other way, prepared or not, gives another value:\n${kept.split("\n").flatMap((line, i) => (line === other[i] ? [] : [`- ${line}`, `+ ${other[i]}`])).slice(0, 40).join("\n")}`);
}
for (const line of kept.trim().split("\n")) {
  const outcome = { ...(JSON.parse(line) as Outcome), times: 1 };
  if (outcome.result === "wrong" && cases[outcome.type]!.schemaless) outcome.result = "schemaless";
  outcomes.push(outcome);
}

// A value a statement takes and the program never sent there is wrong.
const ran = new Set(outcomes.map((o) => `${o.type}_${o.place} ${o.value}`));
for (const file of statements.keys()) {
  const type = typeOf(file), place = file.slice(type.length + 1);
  // Its values are checked where they are written.
  if (place === "source") continue;
  for (const value of cases[type]!.values) if (!ran.has(`${file} ${value}`)) outcomes.push({ type, value, place, result: "wrong", why: "it didn't run", times: 1 });
}

// The results: a line for each value and reason, with the places that share it.
const count = (result: string) => outcomes.filter((o) => o.result === result).reduce((sum, o) => sum + o.times, 0);
const lines = new Map<string, string[]>();
for (const o of outcomes.filter((o) => o.result !== "exact" && o.result !== "unheld")) {
  const why = o.why.replace(/^error occurred while (?:de|en)coding (?:a value|column "?\w+"?): /, "").replace(/^Encoding argument \$\d+ failed: /, "").replace(/ \((?:from )?\w+\.sql\)$/, "")
    // The line of the server's own source that raised it, which another release moves.
    .replace(/^(error returned from database: .*) at line \d+$/, "$1");
  const key = `${o.result} | ${o.type} | ${o.value.length > 60 ? `${o.value.slice(0, 57)}...` : o.value.replaceAll("\n", "\\n")} | ${why.replaceAll("\n", " ")}`;
  lines.set(key, [...(lines.get(key) ?? []), o.place]);
}
const apart = [["schemaless", "of JSON with no schema"], ["unheld", "writes of a value whose read is refused"]] as const;
const results = [[`${count("exact")} exact, ${count("refused")} refused, ${count("wrong")} wrong`, ...apart.filter(([result]) => count(result)).map(([result, what]) => `${count(result)} ${what}`)].join(", "), "", ...[...lines].map(([key, places]) => `${key} | ${places.join(", ")}`)].join("\n") + "\n";
const file = path.join(import.meta.dirname, "results", `${name}.txt`);
if (bless) {
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, results);
}
const held = existsSync(file) ? readFileSync(file, "utf8") : "";
console.log(`${name} on ${driver}: ${results.split("\n")[0]}`);
if (count("wrong")) {
  for (const o of outcomes.filter((o) => o.result === "wrong")) console.error(`::error::${o.type}, ${o.value} in ${o.place}: ${o.why}`);
  process.exit(1);
}
if (results !== held) {
  const [before, after] = [new Set(held.split("\n")), new Set(results.split("\n"))];
  for (const line of before) if (!after.has(line)) console.log(`- ${line}`);
  for (const line of after) if (!before.has(line)) console.log(`+ ${line}`);
  console.error(`::error::the values differ from ${path.relative(root, file)}. Where each is right, run rust/matrix/matrix.ts ${process.argv.slice(2).join(" ")} --bless`);
  process.exit(1);
}
