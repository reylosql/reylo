// Every type of Postgres and SQLite, in every place a value can be, under each choice of blood.codecs:
// each value is read through the generated code, sent back through it as a parameter, in an array and in
// a `::rows(…)`, and what the database then holds is compared, by the database, with what it held.
//
//   nub lab/blood/matrix.ts            counts what came back exact, refused and wrong, and fails on a
//                                      wrong one or on a refusal matrix.txt doesn't list
//   nub lab/blood/matrix.ts --update   writes the refusals to matrix.txt
//
// It takes REYLO_ENGINE_PATH, BLOOD and BLOG_SERVER as run.sh does, the last a Postgres with pgvector
// and PostGIS, whose database for this is dropped and made again.
import { execFile, execFileSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const here = import.meta.dirname;
const reylo = process.env["REYLO_ENGINE_PATH"] ?? "reylo";
const blood = process.env["BLOOD"] ?? "blood";
const server = process.env["BLOG_SERVER"] ?? "postgres://postgres@127.0.0.1:25432";
const run = promisify(execFile);

/** Postgres's types: a declaration, and values as Postgres reads them, the ones that break types among them. */
const POSTGRES: Record<string, [string, string[]]> = {
  numeric: ["numeric", ["0", "-0.00", "1.50", "1e-28", "1e-30", "79228162514264337593543950335", "79228162514264337593543950336", "12345678901234567890.0123456789", "1e40", "NaN", "Infinity", "-Infinity"]],
  numeric_scaled: ["numeric(10,2)", ["0", "-1.50", "99999999.99", "NaN"]],
  numeric_fraction: ["numeric(28,28)", ["0.1234567890123456789012345678", "-0.9999999999999999999999999999"]],
  numeric_hundreds: ["numeric(5,-2)", ["12300", "-9999900"]],
  money: ["money", ["0", "7", "-1234.50", "92233720368547758.07", "-92233720368547758.08"]],
  uuid: ["uuid", ["00000000-0000-0000-0000-000000000000", "ffffffff-ffff-ffff-ffff-ffffffffffff", "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11"]],
  date: ["date", ["2024-02-29", "0001-01-01", "9999-12-31", "10000-01-01", "5874897-12-31", "0044-03-15 BC", "4713-01-01 BC", "infinity", "-infinity"]],
  time: ["time", ["00:00:00", "10:00:00.123456", "23:59:59.999999", "24:00:00", "01:02:03.5"]],
  time_zoned: ["timetz", ["10:00:00+02", "24:00:00-15:59", "10:00:00.5+05:30"]],
  timestamp: ["timestamp", ["2026-02-03 04:05:06.123456", "1600-01-01 00:00:00", "9999-12-31 23:59:59.999999", "12026-01-02 03:04:05", "0044-03-15 10:00:00 BC", "infinity", "-infinity"]],
  timestamp_zoned: ["timestamptz", ["2026-02-03 04:05:06.123456+00", "1677-09-21 00:12:44+00", "1600-01-01 00:00:00+00", "2262-04-11 23:47:16.854775+00", "2262-04-11 23:47:17+00", "0044-03-15 10:00:00+00 BC", "infinity", "-infinity", "1883-11-18 12:00:00+00", "1969-12-31 23:59:59.999999+00", "2026-03-08 10:30:00+00", "2026-11-01 09:30:00+00"]],
  interval: ["interval", ["0", "1 mon 2 days 03:04:05.5", "1 mon -1 day", "-1 day +25:00:00", "-00:00:00.000001", "36:00:00", "2562047:47:16.854775", "-2562047:47:16.854775", "2562048:00:00", "178000000 years", "infinity"]],
  bytea: ["bytea", ["\\x", "\\x00ff10", "\\x5c78303031", "\\x7b2c22227d"]],
  vector: ["vector(3)", ["[0.1,1.5,-2]", "[1e-45,3.4028235e+38,-0]", "[16777217,0.3,7.038531e-26]"]],
  halfvec: ["halfvec(3)", ["[0.1,2,-65504]", "[6e-8,0,-0]"]],
  sparsevec: ["sparsevec(5)", ["{1:1.5,3:2}/5"]],
  geometry: ["geometry", ["SRID=4326;POINT(1 2)", "SRID=4326;POINT EMPTY", "LINESTRING(0 0,1 1)"]],
  geography: ["geography(Point,4326)", ["SRID=4326;POINT(1 2)"]],
  point: ["point", ["(1.5,-2)"]],
  box: ["box", ["(3,4),(1,2)"]],
  path: ["path", ["((0,0),(1,1))", "[(0,0),(1,1)]"]],
  polygon: ["polygon", ["((0,0),(1,1),(2,0))"]],
  circle: ["circle", ["<(1,2),3>"]],
  inet: ["inet", ["10.1.2.3", "10.1.2.3/16", "0.0.0.0/0", "::1", "2001:db8::ff00:42:8329", "::ffff:10.1.2.3", "2001:db8::1/64"]],
  cidr: ["cidr", ["10.0.0.0/8", "10.1.2.3/32", "2001:db8::/32", "0.0.0.0/0"]],
  macaddr: ["macaddr", ["08:00:2b:01:02:03"]],
  int2: ["smallint", ["-32768", "32767"]],
  int4: ["integer", ["-2147483648", "2147483647"]],
  int8: ["bigint", ["-9223372036854775808", "9223372036854775807"]],
  oid: ["oid", ["0", "4294967295"]],
  float4: ["real", ["0.1", "NaN", "Infinity", "-Infinity", "-0", "1e-45", "3.4028235e38", "7.038531e-26"]],
  float8: ["double precision", ["0.1", "NaN", "Infinity", "-Infinity", "-0", "5e-324", "1.7976931348623157e308", "0.30000000000000004"]],
  boolean: ["boolean", ["t", "f"]],
  text: ["text", ["", "NULL", "a,b", '"q"', "\\", "{}", "é😀", " lead", "line\nbreak", "$1 ${x}"]],
  char: ["char(3)", ["a", "abc"]],
  mood: ["mood", ["sad", "so-so", "NULL"]],
  json: ["json", ["null", '{"a": 1.10, "a": 2}', "[1e400]", '"s"', '"\\ud800"', "12345678901234567890.123"]],
  jsonb: ["jsonb", ["null", '{"a": 1.10}', "[1, null]", '"s"', "12345678901234567890.1230"]],
  bit: ["bit(3)", ["101"]],
  varbit: ["varbit", ["", "10101"]],
  daterange: ["daterange", ["[2026-01-01,2026-02-01)", "empty", "[2026-01-01,infinity]"]],
  numrange: ["numrange", ["[1.5,2.5)", "(,)"]],
  tstzrange: ["tstzrange", ["[2026-01-01 00:00:00+00,)"]],
  nummultirange: ["nummultirange", ["{[1.5,2.5),[3,4)}"]],
  citext: ["citext", ["MiXed"]],
  hstore: ["hstore", ['"a"=>"1", "b"=>NULL']],
  price: ["price", ["1.50"]],
  stamp: ["stamp", ["2026-02-03 04:05:06+00"]],
  ident: ["ident", ["a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"]],
  xid8: ["xid8", ["18446744073709551615"]],
  xml: ["xml", ["<a>1</a>"]],
  tsvector: ["tsvector", ["'fat':2 'rat':3"]],
  pg_lsn: ["pg_lsn", ["16/B374D848"]],
  pair: ["pair", ['(1,"a, b")']],
};
/** The type a `::rows(…)` writes for a domain, whose column takes its base's. */
const BASE: Record<string, string> = { price: "numeric(10,2)", stamp: "timestamptz", ident: "uuid" };
/** Types a `::rows(…)` takes no list of, and those with no `=`. */
const NO_LIST = new Set(["json", "jsonb", "price", "stamp", "ident"]);
const NO_EQUAL = new Set(["json", "point", "box", "path", "polygon", "xml"]);

/** SQLite's declared types, each given every value: a column that isn't STRICT keeps any kind. */
const SQLITE: Record<string, string> = {
  integer: "integer", bigint: "bigint", real: "real", text: "text", varchar: "varchar(10)", blob: "blob", boolean: "boolean", date: "date", time: "time",
  datetime: "datetime", timestamp: "timestamp", timestamp_zoned: "timestamptz", numeric: "numeric", decimal: "decimal(10,2)", uuid: "uuid", json: "json", untyped: "",
};
const SQLITE_VALUES = [
  "1", "0", "-9223372036854775808", "1.5", "1e400", "1767323045", "x'00ff10'", "x''", "x'0190d8c45b1c7c3e9b1a1d2e3f405060'", "'abc'", "''", "'1.50'", "'true'", "'2026年01月02日'",
  "'2026-02-03'", "'12026-01-02'", "'2026-13-01'", "'10:00:00.5'", "'24:00:00'", "'2026-02-03 04:05:06'", "'2026-02-03T04:05:06.123456789Z'", "'2026-02-03 04:05:06.1234567891Z'",
  "'2026-02-03 04:05:06+05:30'", "'2026-02-03 04:05:06+0530'", "'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'", `'{"a": 1}'`,
];

const KEYS = { decimal: "decimal.Decimal", uuid: "std.Uuid", date: "std.time.Date", time: "std.time.TimeOfDay", datetime: "std.time.DateTime", instant: "std.time.Timestamp", duration: "std.time.Duration", inet: "std.sys.IpAddr", json: "std.json.Value" };
const section = (type: (key: string) => string) => `blood:\n  codecs:\n${Object.keys(KEYS).map((key) => `    ${key}: ${type(key)}\n`).join("")}`;
const SETTINGS = { default: "", own: section((key) => KEYS[key as keyof typeof KEYS]), text: section(() => "str") };
type Setting = keyof typeof SETTINGS;
/** Each setting's process is in a zone of its own, and so are its sessions, one of them a half hour off. The
 * last keeps no statement prepared, as a transaction pooler needs, and goes through the one BLOG_POOLER names. */
const ZONES: Record<Setting, string> = { default: "Asia/Kolkata", own: "Pacific/Auckland", text: "America/Los_Angeles" };
const POOLS: Record<Setting, (url: string) => string> = {
  default: (url) => `sql.pg.Pool.open_url(${literal(`${url}?options=-c%20TimeZone%3DAmerica/New_York`)})?`,
  own: (url) => `sql.pg.Pool.open_url(${literal(`${url}?options=-c%20TimeZone%3DAmerica/St_Johns`)})?`,
  text: (url) => `sql.pg.Pool.open(sql.pg.PoolConfig { pg: pg.Config.from_url(${literal(process.env["BLOG_POOLER"] === undefined ? url : url.replace(server, process.env["BLOG_POOLER"]))})?, stmt_cache: .Off })?`,
};

const quoted = (text: string) => `'${text.replaceAll("'", "''")}'`;
const literal = (text: string) => JSON.stringify(text).replaceAll("$", "$$");
const work = mkdtempSync(join(tmpdir(), "reylo-blood-matrix-"));
/** A line for each value refused, as matrix.txt keeps them, and for each one that came back wrong. */
const refused: string[] = [];
const wrong: string[] = [];
let exact = 0;

type Statement = "read" | "document" | "write" | "rows" | "find";
type Kind = { name: string; values: string[]; statements: Partial<Record<Statement, string>> };

const postgres: Kind[] = Object.entries(POSTGRES).map(([name, [type, values]]) => {
  const base = BASE[name] ?? type;
  return {
    name,
    values,
    statements: {
      read: `select v, w, vs from k_${name} where id = :id`,
      document: `select json_build_object('v', v, 'w', w) as doc from k_${name} where id = :id`,
      write: `insert into k_${name} (id, v, w, vs) values (:id, :v, :w, :vs)`,
      rows: `insert into k_${name} :list::rows(id int not null, v ${base} not null, w ${base}${NO_LIST.has(name) ? "" : `, vs ${base}[] not null`})`,
      ...(NO_EQUAL.has(name) ? {} : { find: `select id from k_${name} where v = :v and id < 1000 order by id` }),
    },
  };
});
const sqlite: Kind[] = Object.entries(SQLITE).map(([name, type]) => ({
  name,
  values: SQLITE_VALUES,
  statements: {
    read: `select v, w from k_${name} where id = :id`,
    write: `insert into k_${name} (id, v, w) values (:id, :v, :w)`,
    ...(type === "" ? {} : { rows: `insert into k_${name} :list::rows(id integer not null, v ${type} not null, w ${type})` }),
    find: `select id from k_${name} where v = :v and id < 1000 order by id`,
  },
}));

function schemas() {
  const pg = [
    ...["vector", "postgis", "citext", "hstore"].map((name) => `create extension ${name};`),
    "create type mood as enum ('sad', 'so-so', 'NULL');",
    "create type pair as (a int, b text);",
    "create domain price as numeric(10,2) check (value > 0);",
    "create domain stamp as timestamptz;",
    "create domain ident as uuid;",
    ...Object.entries(POSTGRES).flatMap(([name, [type, values]]) => [
      `create table k_${name} (id int primary key, v ${type} not null, w ${type}, vs ${type}[] not null default '{}');`,
      ...values.map((value, i) => `insert into k_${name} values (${i + 1}, ${quoted(value)}::${type}, null, array[${quoted(value)}::${type}, null]);`),
    ]),
  ].join("\n");
  const lite = Object.entries(SQLITE).flatMap(([name, type]) => [`create table k_${name} (id integer primary key, v ${type} not null, w ${type});`, ...SQLITE_VALUES.map((value, i) => `insert into k_${name} values (${i + 1}, ${value}, null);`)]).join("\n");
  return { pg, lite };
}

/** Writes each kind's module, and gives the kinds whose statements all have code, a refused one's reason kept. */
async function generate(database: "postgres" | "sqlite", kinds: Kind[], setting: Setting, dir: string, url: string): Promise<Kind[]> {
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, ".reylo.yaml"), SETTINGS[setting] || "# every default\n");
  const written: Kind[] = [];
  const queue = [...kinds];
  const worker = async () => {
    for (let kind = queue.shift(); kind !== undefined; kind = queue.shift()) {
      const queries = join(dir, "queries", kind.name);
      mkdirSync(queries, { recursive: true });
      for (const [name, sql] of Object.entries(kind.statements)) writeFileSync(join(queries, `${name}.sql`), `${sql}\n`);
      try {
        await run(reylo, ["generate:blood", `queries/${kind.name}`, "--out", `k_${kind.name}.blood`, "--namespace", `${setting}.k_${kind.name}`, "--url", url], { cwd: dir });
        written.push(kind);
      } catch (error) {
        const why = (error as { stderr: string }).stderr.trim().split("\n")[0]!.replace(/^✗ queries\/[^:]*: /, "");
        for (const value of kind.values) refused.push(`${database} ${setting} ${kind.name} ${JSON.stringify(value)}: no code: ${why}`);
      }
    }
  };
  await Promise.all(Array.from({ length: 8 }, worker));
  return written.sort((a, b) => a.name.localeCompare(b.name));
}

const COPIES = /^(?:bool|[iuf]\d+|decimal\.Decimal|std\.Uuid|std\.time\.\w+|std\.sys\.IpAddr|trie\.IpNet|Mood)$/;

/** The Blood that runs one kind's statements over its values, printing a line for each place. */
function test(database: "postgres" | "sqlite", setting: Setting, kind: Kind, dir: string): string {
  const module = `${setting}.k_${kind.name}`;
  const text = readFileSync(join(dir, `k_${kind.name}.blood`), "utf8");
  const field = (struct: string, name: string) => new RegExp(`pub struct ${struct} \\{[^}]*?\\n    pub ${name}: (.*),`).exec(text)?.[1];
  const type = field("ReadRow", "v")!;
  const kept = COPIES.test(type) ? "r.v" : "r.v.clone()";
  const pg = database === "postgres";
  const id = (n: string) => (pg ? `(${n}).to_i32()` : n);
  // What a statement's `v` takes, from the value read: itself, or nothing where the statement takes another type.
  const sent = (struct: string) => (field(struct, "v")?.replace(/^view /, "").replace(/^\[(.*)\]$/, "Vec<$1>") === type ? kept : undefined);
  const some = (value: string) => (type === "sql.Val" ? value : `.Some(${value})`);
  const none = type === "sql.Val" ? "sql.null()" : ".None";
  // Compared by the database, as text: a `json` read as a value keeps its meaning, and not its spacing.
  const meaning = kind.name === "json" && setting !== "text";
  const same = (a: string, b: string) => (!pg ? `typeof(${a}) = typeof(${b}) and ${a} is ${b}` : meaning ? `${a}::jsonb is not distinct from ${b}::jsonb` : `${a}::text is not distinct from ${b}::text`);
  const say = (place: string, outcome: string) => `std.sys.Stdio.eprintln("cell\\t${kind.name}\\t\${id}\\t${place}\\t${outcome}")`;
  const call = (name: Statement, args: string, then: string, place: string = name) => {
    const throws = new RegExp(`pub fn ${name}\\(.*fails \\{ sql\\.Error, Unreadable \\}`).test(text);
    const caught = throws ? `catch { ${module}.Unreadable { column, why, .. } => { ${say(place, "refused\\t$column $why")}; .None }, e => { ${say(place, "refused\\t$e")}; .None } }` : `catch { e => { ${say(place, "refused\\t$e")}; .None } }`;
    const result = { read: `Option<${module}.ReadRow>`, document: `Option<${module}.DocumentRow>`, find: `Vec<${module}.FindRow>`, write: "i64", rows: "i64" }[name];
    return `let ${place}: Option<${result}> = try { .Some(${module}.${name}(${args})?) } ${caught}
            if ${place} is .Some(done) { ${then} }`;
  };
  // Each setting writes rows of its own, so that all run at once.
  const base = (Object.keys(SETTINGS).indexOf(setting) + 1) * 10000;
  const stored = (offset: number, list: string, w = "a.v") => {
    const query = `select ${same("b.v", "a.v")} and ${same("b.w", w)}${list} from k_${kind.name} a, k_${kind.name} b where a.id = \${${id("id")}} and b.id = \${${id(`id + ${offset}`)}}`;
    return `let held = sql"${query}".scalar<${pg ? "bool" : "i64"}>()?`;
  };
  const verdict = (place: string) => `if ${pg ? "held" : "held == 1"} { ${say(place, "exact")} } else { ${say(place, "wrong\\t${r.v}")} }`;
  const lists = pg && !NO_LIST.has(kind.name);
  const lines: string[] = [say("read", "exact")];
  const write = sent("WriteParams");
  if (kind.statements.write !== undefined && write !== undefined) {
    const list = pg ? `, vs: [${write}]` : "";
    lines.push(call("write", `id: ${id(`id + ${base + 1000}`)}, v: ${write}, w: ${some(write)}${list}`, `let _ = done; ${stored(base + 1000, pg ? ` and ${meaning ? "b.vs::jsonb[] = array[a.v::jsonb]" : same("b.vs", "array[a.v]")}` : "")}; ${verdict("write")}`));
    lines.push(call("write", `id: ${id(`id + ${base + 3000}`)}, v: ${write}, w: ${none}${pg ? ", vs: []" : ""}`, `let _ = done; ${stored(base + 3000, "", "a.w")}; ${verdict("null")}`, "null"));
  }
  const member = sent("RowsListItem");
  if (kind.statements.rows !== undefined && member !== undefined) {
    const list = lists ? ", vs: r.vs.clone()" : "";
    lines.push(call("rows", `list: [.{ id: ${id(`id + ${base + 2000}`)}, v: ${member}, w: .Some(${member})${list} }]`, `let _ = done; ${stored(base + 2000, lists ? ` and ${same("b.vs", "a.vs")}` : "")}; ${verdict("rows")}`));
    lines.push(call("rows", `list: [.{ id: ${id(`id + ${base + 4000}`)}, v: ${member}, w: .None${list} }]`, `let _ = done; ${stored(base + 4000, "", "a.w")}; ${verdict("null_row")}`, "null_row"));
  }
  const found = kind.statements.find === undefined ? undefined : sent("FindParams");
  if (found !== undefined) lines.push(call("find", `v: ${found}`, `if [f.id for f in done].contains(${id("id")}) { ${say("find", "exact")} } else { ${say("find", "wrong\\tnot found: ${r.v}")} }`));
  const document = kind.statements.document === undefined ? "" : `\n        ${call("document", `id: ${id("id")}`, `let _ = done; ${say("document", "exact")}`)}`;
  return `pub fn each_${kind.name}() needs { sql.Db, std.sys.Stdio } fails { sql.Error } {
    for id in 1i64..${kind.values.length + 1}i64 {
        ${call("read", `id: ${id("id")}`, `
            let .Some(r) = done else { ${say("read", "wrong\\tno row")}; continue }
            ${lines.join("\n            ")}
        `)}${document}
    }
}
`;
}

/** The driver's errors no value causes: a connection lost, or a statement the database can't read. */
const BROKEN = /^Error\.(?!Decode\b|Constraint\b)/;

async function blooded(database: "postgres" | "sqlite", kinds: Kind[], setting: Setting, dir: string, url: string) {
  const pg = database === "postgres";
  const from = join(here, pg ? "codecs" : "shop");
  const manifest = readFileSync(join(from, "package.blood"), "utf8").replace(/name: "\w+"/, `name: "${setting}"`);
  // `sql.pg.PoolConfig` holds a `pg.Config`, whose package a caller names too.
  const named = manifest.replace('        Dep { name: "sql.pg"', '        Dep { name: "pg", source: .Blood, caps: [.Clock, .Fs, .Net, .Random] }\n        Dep { name: "sql.pg"').replace(/        Grant \{ via: \["sql\.pg", "pg"\].*\n/, "");
  writeFileSync(join(dir, "package.blood"), pg ? named : manifest);
  cpSync(join(from, "package.lock"), join(dir, "package.lock"));
  const schema = pg ? "" : `priv const SCHEMA: str = r#"${schemas().lite}"#\n\n`;
  const provide = pg ? "provide { sql.pg.Pooled(pool) }" : "provide { sql.sqlite.Memory }";
  const open = pg ? `let pool = ${POOLS[setting](url)}\n        defer pool.close()\n        ` : "";
  writeFileSync(join(dir, "matrix_tests.blood"), `namespace ${setting}.matrix\n\n${schema}test "matrix" {\n    provide { std.sys.Host } {\n        ${open}${provide} {\n${pg ? "" : "            sql.exec_script(SCHEMA)?\n"}${kinds.map((kind) => `            each_${kind.name}()?\n`).join("")}        }\n    }\n}\n\n${kinds.map((kind) => test(database, setting, kind, dir)).join("\n")}`);
  await run(blood, ["pkg", "lock"], { cwd: dir });
  const { stdout, stderr } = await run(blood, ["test", "--show-output"], { cwd: dir, maxBuffer: 1 << 28, env: { ...process.env, TZ: ZONES[setting] } }).catch((error: { stdout: string; stderr: string }) => {
    throw new Error(`${database} ${setting}: the generated code's test failed\n${`${error.stdout}${error.stderr}`.split("\n").filter((line) => !line.startsWith("cell\t")).slice(0, 40).join("\n")}`);
  });
  const seen = new Map<string, Set<number>>();
  for (const line of `${stdout}\n${stderr}`.split("\n")) {
    const at = line.indexOf("cell\t");
    if (at < 0) continue;
    const [, name, id, place, outcome, why] = line.slice(at).split("\t") as [string, string, string, string, string, string | undefined];
    const kind = kinds.find((k) => k.name === name)!;
    const what = `${database} ${setting} ${name} ${JSON.stringify(kind.values[Number(id) - 1])}`;
    seen.set(name, (seen.get(name) ?? new Set()).add(Number(id)));
    if (outcome === "exact") exact++;
    else (outcome === "refused" && !BROKEN.test(why ?? "") ? refused : wrong).push(`${what}: ${place}: ${why}`);
  }
  // A value nothing was said of didn't run.
  for (const kind of kinds) for (const [i, value] of kind.values.entries()) if (!seen.get(kind.name)?.has(i + 1)) wrong.push(`${database} ${setting} ${kind.name} ${JSON.stringify(value)}: didn't run`);
}

const { pg, lite } = schemas();
const psql = (database: string, ...args: string[]) => execFileSync("psql", ["-q", "-v", "ON_ERROR_STOP=1", `${server}/${database}`, ...args], { stdio: ["pipe", "ignore", "inherit"] });
psql("postgres", "-c", "drop database if exists reylo_blood_matrix with (force)", "-c", "create database reylo_blood_matrix");
writeFileSync(join(work, "schema.sql"), pg);
psql("reylo_blood_matrix", "-f", join(work, "schema.sql"));
const file = join(work, "matrix.db");
new DatabaseSync(file).exec(lite);

await Promise.all((Object.keys(SETTINGS) as Setting[]).flatMap((setting) => ([["postgres", postgres, `${server}/reylo_blood_matrix`], ["sqlite", sqlite, `sqlite:${file}`]] as const).map(async ([database, kinds, url]) => {
  const dir = join(work, database, setting);
  await blooded(database, await generate(database, kinds, setting, dir, url), setting, dir, url);
})));

console.log(`${exact} exact, ${refused.length} refused, ${wrong.length} wrong`);
for (const line of wrong) console.log(`wrong: ${line}`);
const list = join(here, "matrix.txt");
const lines = `${refused.sort().join("\n")}\n`;
if (process.argv.includes("--update")) writeFileSync(list, lines);
else if (!existsSync(list) || readFileSync(list, "utf8") !== lines) {
  const before = new Set(existsSync(list) ? readFileSync(list, "utf8").trimEnd().split("\n") : []);
  for (const line of refused) if (!before.delete(line)) console.log(`refused, and not in matrix.txt: ${line}`);
  for (const line of before) console.log(`in matrix.txt, and no longer refused: ${line}`);
  process.exitCode = 1;
}
if (wrong.length > 0) process.exitCode = 1;
