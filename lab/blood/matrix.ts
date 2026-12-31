// Every type of Postgres and SQLite, in every place a value can be, under each choice of blood.codecs:
// each value is read through the generated code, alone, in a column that can be null and in JSON, and sent
// back through it as a parameter, under a cast to its type, in an array and in a `::rows(…)`; the database
// compares what it then holds with what it held.
//
//   nub lab/blood/matrix.ts            counts what came back exact, refused and wrong, and fails on a
//                                      wrong one or on anything matrix.txt doesn't say
//   nub lab/blood/matrix.ts --update   writes matrix.txt: each kind's Blood type and how many of its values
//                                      each place proved, then what was refused, and what was read but never
//                                      sent back, which is only as right as its text there
//
// It takes REYLO_ENGINE_PATH, BLOOD and BLOG_SERVER as run.sh does, the last a Postgres with pgvector
// and PostGIS, whose database for this is dropped and made again.
import { execFile, execFileSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { setTimeout } from "node:timers/promises";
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
  time: ["time", ["00:00:00", "10:05:20", "10:00:00.123456", "23:59:59.999999", "24:00:00", "01:02:03.5"]],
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
  varchar: ["varchar(3)", ["", "é😀a"]],
  mood: ["mood", ["sad", "so-so", "NULL"]],
  json: ["json", ["null", '{"a": 1.10, "a": 2}', "[1e400]", '"s"', '"\\ud800"', "12345678901234567890.123"]],
  jsonb: ["jsonb", ["null", '{"a": 1.10}', "[1, null]", '"s"', "12345678901234567890.1230"]],
  bit: ["bit(3)", ["101"]],
  varbit: ["varbit", ["", "10101"]],
  char_internal: ['"char"', ["a", ""]],
  name: ["name", ["it's"]],
  line: ["line", ["{1,2,3}"]],
  lseg: ["lseg", ["[(1,2),(3,4)]"]],
  macaddr8: ["macaddr8", ["08:00:2b:01:02:03:04:05"]],
  tsquery: ["tsquery", ["'fat' & 'rat'"]],
  jsonpath: ["jsonpath", ['$."a"']],
  int4range: ["int4range", ["[1,10)", "empty"]],
  int8range: ["int8range", ["[1,9223372036854775807)"]],
  tsrange: ["tsrange", ["[2026-01-01 00:00:00,2026-01-02 00:00:00)"]],
  int4multirange: ["int4multirange", ["{[1,3),[5,7)}"]],
  int8multirange: ["int8multirange", ["{[1,3)}"]],
  tsmultirange: ["tsmultirange", ["{[2026-01-01 00:00:00,2026-01-02 00:00:00)}"]],
  tstzmultirange: ["tstzmultirange", ["{[2026-01-01 00:00:00+00,2026-01-02 00:00:00+00)}"]],
  datemultirange: ["datemultirange", ["{[2026-01-01,2026-02-01)}"]],
  daterange: ["daterange", ["[2026-01-01,2026-02-01)", "empty", "[2026-01-01,infinity]"]],
  numrange: ["numrange", ["[1.5,2.5)", "(,)"]],
  tstzrange: ["tstzrange", ["[2026-01-01 00:00:00+00,)"]],
  nummultirange: ["nummultirange", ["{[1.5,2.5),[3,4)}"]],
  citext: ["citext", ["MiXed"]],
  hstore: ["hstore", ['"a"=>"1", "b"=>NULL']],
  price: ["price", ["1.50"]],
  stamp: ["stamp", ["2026-02-03 04:05:06+00"]],
  ident: ["ident", ["a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"]],
  humour: ["humour", ["sad"]],
  xid8: ["xid8", ["18446744073709551615"]],
  xml: ["xml", ["<a>1</a>"]],
  tsvector: ["tsvector", ["'fat':2 'rat':3"]],
  pg_lsn: ["pg_lsn", ["16/B374D848"]],
  pair: ["pair", ['(1,"a, b")']],
};
/** The type a `::rows(…)` writes for a domain, whose column takes its base's. */
const BASE: Record<string, string> = { price: "numeric(10,2)", stamp: "timestamptz", ident: "uuid", humour: "mood" };
/** Types a `::rows(…)` takes no list of, and those Postgres finds no `=` for. */
const NO_LIST = new Set(["json", "jsonb", ...Object.keys(BASE)]);
const NO_EQUAL = new Set(["json", "point", "box", "path", "polygon", "xml", "jsonpath", "humour"]);
/** Postgres's types of its own that no project's table has a column of. */
const INTERNAL = /^(?:reg.*|pg_(?!lsn$).*|[xc]id|tid|aclitem|gtsvector|refcursor|txid_snapshot|int2vector|oidvector)$/;

/** SQLite's declared types, each given every value: a column that isn't STRICT keeps any kind. */
const SQLITE: Record<string, string> = {
  integer: "integer", bigint: "bigint", real: "real", text: "text", varchar: "varchar(10)", blob: "blob", boolean: "boolean", date: "date", time: "time",
  datetime: "datetime", timestamp: "timestamp", timestamp_zoned: "timestamptz", numeric: "numeric", decimal: "decimal(10,2)", uuid: "uuid", json: "json", untyped: "",
};
/** The types a STRICT table takes, which holds each to its own kind of value. */
const STRICT: Record<string, string> = { strict_integer: "integer", strict_real: "real", strict_text: "text", strict_blob: "blob", strict_any: "any" };
/** The types a SQLite value has no cast to that keeps it: the ones with none, and JSON's, which writes its text again. */
const NO_CAST = /^(?:|any|boolean|json)$/;
const SQLITE_VALUES = [
  "1", "0", "-9223372036854775808", "1.5", "1e400", "1767323045", "x'00ff10'", "x''", "x'0190d8c45b1c7c3e9b1a1d2e3f405060'", "'abc'", "''", "'1.50'", "'true'", "'2026年01月02日'",
  "'2026-02-03'", "'12026-01-02'", "'2026-13-01'", "'10:00:00.5'", "'10:05:20'", "'24:00:00'", "'2026-02-03 04:05:06'", "'2026-02-03T04:05:06.123456789Z'", "'2026-02-03 04:05:06.1234567891Z'",
  "'2026-02-03 04:05:06+05:30'", "'2026-02-03 04:05:06+0530'", "'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'", `'{"a": 1}'`,
];

const KEYS = { decimal: "decimal.Decimal", uuid: "std.Uuid", date: "std.time.Date", time: "std.time.TimeOfDay", datetime: "std.time.DateTime", instant: "std.time.Timestamp", duration: "std.time.Duration", inet: "std.sys.IpAddr", json: "std.json.Value" };
const section = (type: (key: string) => string) => `blood:\n  codecs:\n${Object.keys(KEYS).map((key) => `    ${key}: ${type(key)}\n`).join("")}`;
const SETTINGS = { default: "", own: section((key) => KEYS[key as keyof typeof KEYS]), text: section(() => "str") };
type Setting = keyof typeof SETTINGS;
/** Each setting's process is in a zone of its own, and the first two's sessions are too, one of them a half
 * hour off. The last keeps no statement prepared, as a transaction pooler needs, and goes through the one
 * BLOG_POOLER names. */
const ZONES: Record<Setting, string> = { default: "Asia/Kolkata", own: "Pacific/Auckland", text: "America/Los_Angeles" };
const POOLS: Record<Setting, (url: string) => string> = {
  default: (url) => `sql.pg.Pool.open_url(${literal(`${url}?options=-c%20TimeZone%3DAmerica/New_York`)})?`,
  own: (url) => `sql.pg.Pool.open_url(${literal(`${url}?options=-c%20TimeZone%3DAmerica/St_Johns`)})?`,
  text: (url) => `sql.pg.Pool.open(sql.pg.PoolConfig { pg: pg.Config.from_url(${literal(pooler === undefined ? url : url.replace(server, pooler))})?, stmt_cache: .Off })?`,
};

const pooler = process.env["BLOG_POOLER"];
/** Statements prepared on one connection fail on another, which shows only where a client is moved between them. */
const ONE_CONNECTION = "BLOG_POOLER answers no client, or keeps one on the same connection: set server_round_robin, min_pool_size and server_check_delay";
const quoted = (text: string) => `'${text.replaceAll("'", "''")}'`;
const literal = (text: string) => JSON.stringify(text).replaceAll("$", () => "$$");
const work = mkdtempSync(join(tmpdir(), "reylo-blood-matrix-"));
/** What matrix.txt keeps: a line for each kind, for each value refused and for each one read but not sent
 * back. And one for each value that came back wrong. */
const kept: string[] = [];
const refused: string[] = [];
const read: string[] = [];
const wrong: string[] = [];
let exact = 0;

const PLACES = ["read", "document", "write", "null", "rows", "null_row", "find", "cast"] as const;
type Place = (typeof PLACES)[number];
type Statement = "read" | "document" | "write" | "rows" | "find" | "cast";
type Kind = { name: string; values: string[]; statements: Partial<Record<Statement, string>>; type?: string; others?: string[]; places?: Place[] };

const postgres: Kind[] = Object.entries(POSTGRES).map(([name, [type, values]]) => {
  const base = BASE[name] ?? type;
  return {
    name,
    values,
    statements: {
      read: `select v, w, n, vs from k_${name} where id = :id`,
      document: `select json_build_object('v', v, 'w', w, 'n', n) as doc from k_${name} where id = :id`,
      write: `insert into k_${name} (id, v, w, vs) values (:id, :v, :w, :vs)`,
      rows: `insert into k_${name} :list::rows(id int not null, v ${base} not null, w ${base}${NO_LIST.has(name) ? "" : `, vs ${base}[] not null`})`,
      ...(NO_EQUAL.has(name) ? {} : { find: `select id from k_${name} where v = :v and id < 1000 order by id` }),
      cast: `select id from k_${name} where spaceless(v::text) = spaceless((:v::${type})::text) and id < 1000 order by id`,
    },
  };
});
/** What a column of a STRICT table takes of the values, as SQLite says. */
const taken = (type: string) => {
  const db = new DatabaseSync(":memory:");
  db.exec(`create table t (v ${type}) strict`);
  return SQLITE_VALUES.filter((value) => {
    try {
      db.exec(`insert into t values (${value})`);
      return true;
    } catch {
      return false;
    }
  });
};
const sqlite: Kind[] = Object.entries({ ...SQLITE, ...STRICT }).map(([name, type]) => ({
  name,
  values: name in STRICT ? taken(type) : SQLITE_VALUES,
  statements: {
    read: `select v, w, n from k_${name} where id = :id`,
    // SQLite's JSON holds no bytes.
    ...(/blob/.test(name) ? {} : { document: `select json_object('v', v, 'w', w, 'n', n) as doc from k_${name} where id = :id` }),
    write: `insert into k_${name} (id, v, w) values (:id, :v, :w)`,
    // A column with no type has none for a member, or for a parameter compared with it.
    ...(type === "" ? {} : { rows: `insert into k_${name} :list::rows(id integer not null, v ${type} not null, w ${type})`, find: `select id from k_${name} where v = :v and id < 1000 order by id` }),
    ...(NO_CAST.test(type) ? {} : { cast: `select id from k_${name} where v = :v::${type} and id < 1000 order by id` }),
  },
}));

function schemas() {
  const pg = [
    ...["vector", "postgis", "citext", "hstore"].map((name) => `create extension ${name};`),
    // JSON's text without the spaces between its tokens, those inside a string kept.
    String.raw`create function spaceless(document text) returns text language sql immutable return regexp_replace(document, '("(?:[^"\\]|\\.)*")|\s+', '\1', 'g');`,
    "create type mood as enum ('sad', 'so-so', 'NULL');",
    "create type pair as (a int, b text);",
    "create domain price as numeric(10,2) check (value > 0);",
    "create domain stamp as timestamptz;",
    "create domain ident as uuid;",
    "create domain humour as mood;",
    ...Object.entries(POSTGRES).flatMap(([name, [type, values]]) => [
      `create table k_${name} (id int primary key, v ${type} not null, w ${type}, n ${type}, vs ${type}[] not null default '{}');`,
      ...values.map((value, i) => `insert into k_${name} values (${i + 1}, ${quoted(value)}::${type}, ${quoted(value)}::${type}, null, array[${quoted(value)}::${type}, null]);`),
    ]),
  ].join("\n");
  const lite = sqlite.flatMap(({ name, values }) => {
    const type = { ...SQLITE, ...STRICT }[name];
    return [`create table k_${name} (id integer primary key, v ${type} not null, w ${type}, n ${type})${name in STRICT ? " strict" : ""};`, ...values.map((value, i) => `insert into k_${name} values (${i + 1}, ${value}, ${value}, null);`)];
  }).join("\n");
  return { pg, lite };
}

/** Writes each kind's module, and gives the kinds whose statements all have code, a refused one's reason kept. */
async function generate(database: "postgres" | "sqlite", kinds: Kind[], setting: Setting, dir: string, url: string): Promise<Kind[]> {
  mkdirSync(dir, { recursive: true });
  // SQLite's columns of any type give a parameter none, which a project allows.
  writeFileSync(join(dir, ".reylo.yaml"), `${SETTINGS[setting]}${database === "sqlite" ? "allow_untyped_params: true\n" : "# Every other default.\n"}`);
  const written: Kind[] = [];
  const queue = [...kinds];
  const worker = async () => {
    for (let kind = queue.shift(); kind !== undefined; kind = queue.shift()) {
      const queries = join(dir, "queries", kind.name);
      mkdirSync(queries, { recursive: true });
      for (const [name, sql] of Object.entries(kind.statements)) writeFileSync(join(queries, `${name}.sql`), `${sql}\n`);
      try {
        await run(reylo, ["generate:blood", `queries/${kind.name}`, "--out", `k_${kind.name}.blood`, "--namespace", `${setting}.k_${kind.name}`, "--url", url], { cwd: dir });
        written.push({ ...kind });
      } catch (error) {
        // The generator's own reason, and of the engine's, which has a place in the statement, only that it is one.
        const lines = (error as { stderr: string }).stderr.trim().split("\n").map((line) => line.replace(/^✗ queries\/[^/]*\//, "").replace(/^(\w+\.sql):\d+:\d+: .*/, "$1: refused by the engine"));
        const why = [...new Set(lines)].join("; ");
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
  kind.type = type;
  kind.places = [];
  const copied = COPIES.test(type);
  const v = copied ? "r.v" : "r.v.clone()";
  const w = copied ? "r.w" : "r.w.clone()";
  const pg = database === "postgres";
  const id = (n: string) => (pg ? `(${n}).to_i32()` : n);
  // Whether a statement takes the value read, and not another type, which leaves it nothing to send.
  const takes = (struct: string) => field(struct, "v")?.replace(/^view /, "").replace(/^\[(.*)\]$/, "Vec<$1>") === type;
  const none = type === "sql.Val" ? "sql.null()" : ".None";
  // Compared by the database, as text: a `json` read as a value keeps its meaning, and not its spacing.
  const loose = kind.name === "json" && setting !== "text";
  const shown = (a: string) => (loose ? `spaceless(${a}::text)` : `${a}::text`);
  const same = (a: string, b: string) => (pg ? `${shown(a)} is not distinct from ${shown(b)}` : `typeof(${a}) = typeof(${b}) and ${a} is ${b}`);
  const say = (place: Place, outcome: string) => `std.sys.Stdio.eprintln("cell\\t${kind.name}\\t\${id}\\t${place}\\t${outcome}")`;
  const call = (place: Place, name: Statement, args: string, then: string) => {
    if (!kind.places!.includes(place)) kind.places!.push(place);
    const throws = new RegExp(`pub fn ${name}\\(.*fails \\{ sql\\.Error, Unreadable \\}`).test(text);
    const other = `e => { ${say(place, "refused\\t$e")}; .None }`;
    const caught = throws ? `catch { ${module}.Unreadable { column, why, .. } => { ${say(place, "refused\\t$column $why")}; .None }, ${other} }` : `catch { ${other} }`;
    const result = { read: `Option<${module}.ReadRow>`, document: `Option<${module}.DocumentRow>`, find: `Vec<${module}.FindRow>`, cast: `Vec<${module}.CastRow>`, write: "i64", rows: "i64" }[name];
    return `let ${place}: Option<${result}> = try { .Some(${module}.${name}(${args})?) } ${caught}
            if ${place} is .Some(done) { ${then} }`;
  };
  const judge = (place: Place, query: string, also = "true") => `let held = sql"${query}".scalar<${pg ? "bool" : "i64"}>()?; if ${also} && held${pg ? "" : " == 1"} { ${say(place, "exact")} } else { ${say(place, "wrong\\t${r.v}")} }`;
  // Each setting writes rows of its own, so that all run at once, and each of a value's rows holds what its first does.
  const base = (Object.keys(SETTINGS).indexOf(setting) + 1) * 10000;
  const stored = (place: Place, offset: number, w: "w" | "n", list = "") =>
    judge(place, `select ${same("b.v", "a.v")} and ${same("b.w", `a.${w}`)}${list} from k_${kind.name} a, k_${kind.name} b where a.id = \${${id("id")}} and b.id = \${${id(`id + ${offset}`)}}`, "done == 1");
  const lists = pg && !NO_LIST.has(kind.name);
  // What was read is right where what is sent back from it is, and else only as its text says.
  const lines = [say("read", "shown\\t${r.v}"), `if !(r.n is ${type === "sql.Val" ? ".Null" : ".None"}) { ${say("read", "wrong\\ta null read as a value")} }`];
  kind.others = (["Write", "RowsList", "Find", "Cast"] as const).flatMap((place) => {
    const other = field(place === "RowsList" ? "RowsListItem" : `${place}Params`, "v");
    return other === undefined || takes(place === "RowsList" ? "RowsListItem" : `${place}Params`) ? [] : [`${place.replace("List", "").toLowerCase()} takes ${other}`];
  });
  if (takes("WriteParams")) {
    const list = pg ? ", vs: present(r.vs)" : "";
    lines.push(call("write", "write", `id: ${id(`id + ${base + 1000}`)}, v: ${v}, w: ${w}${list}`, stored("write", base + 1000, "w", pg ? ` and cardinality(b.vs) = 1 and ${same("b.vs[1]", "a.v")}` : "")));
    lines.push(call("null", "write", `id: ${id(`id + ${base + 3000}`)}, v: ${v}, w: ${none}${pg ? ", vs: []" : ""}`, stored("null", base + 3000, "n", pg ? " and cardinality(b.vs) = 0" : "")));
  }
  if (takes("RowsListItem")) {
    const list = lists ? ", vs: r.vs.clone()" : "";
    const held = lists ? ` and ${same("b.vs", "a.vs")}` : "";
    lines.push(call("rows", "rows", `list: [.{ id: ${id(`id + ${base + 2000}`)}, v: ${v}, w: ${type === "sql.Val" ? `.Some(${w})` : w}${list} }]`, stored("rows", base + 2000, "w", held)));
    lines.push(call("null_row", "rows", `list: [.{ id: ${id(`id + ${base + 4000}`)}, v: ${v}, w: .None${list} }]`, stored("null_row", base + 4000, "n", held)));
  }
  for (const [place, params] of [["find", "FindParams"], ["cast", "CastParams"]] as const) {
    if (takes(params)) lines.push(call(place, place, `v: ${v}`, `if [f.id for f in done].contains(${id("id")}) { ${say(place, "exact")} } else { ${say(place, "wrong\\tnot found: ${r.v}")} }`));
  }
  // A value in a document the statement builds is of its column's type, and the value the column has: read
  // where it is read, and refused where it is refused. One JSON has a form of its own for is compared by the database.
  const inside = field("DocumentDoc", "v");
  const alike = inside === type && !(pg && /^(?:jsonb?|geometry|hstore)$/.test(kind.name));
  if (inside !== undefined && inside !== type) kind.others.push(`document gives ${inside}`);
  const again = inside === "str" ? "doc.doc.v" : "doc.doc.v.encode()";
  const compared = alike
    ? `match both {
                .Some(both) => if both == "\${doc.doc.v} \${doc.doc.w} \${doc.doc.n}" { ${say("document", "exact")} } else { ${say("document", "wrong\\t${doc.doc.v}")} },
                .None => { ${say("document", "wrong\\tread as ${doc.doc.v}, and not alone")} },
            }`
    : `let json = ${again}
            ${judge("document", `select ${pg ? (kind.name === "json" ? "spaceless(\${json}::text) = spaceless(v::text)" : "\${json}::jsonb::text = to_jsonb(v)::text") : "json(\${json}) = json(json_quote(v))"} from k_${kind.name} where id = \${${id("id")}}`).replaceAll("${r.v}", "${json}")}`;
  const document = kind.statements.document === undefined ? "" : `\n        ${call("document", "document", `id: ${id("id")}`, `
            let .Some(doc) = done else { ${say("document", "wrong\\tno row")}; continue }
            ${compared}
        `)}`;
  if (document !== "" && alike) lines.push('both = .Some("${r.v} ${r.w} ${r.n}")');
  return `pub fn each_${kind.name}() needs { sql.Db, std.sys.Stdio } fails { sql.Error } {
    for id in 1i64..${kind.values.length + 1}i64 {${document !== "" && alike ? "\n        let both: Option<str> = .None" : ""}
        ${call("read", "read", `id: ${id("id")}`, `
            let .Some(r) = done else { ${say("read", "wrong\\tno row")}; continue }
            ${lines.join("\n            ")}
        `)}${document}
    }
}
`;
}

/** The driver's errors no value causes: a connection lost, or a statement the database can't read. */
const BROKEN = /^Error\.(?!Decode\b)/;
/** The values of a list that aren't null. */
const PRESENT = `priv fn present<T: Clone>(list: Vec<Option<T>>) -> Vec<T> {
    let out: Vec<T> = []
    for e in list { if e is .Some(x) { out.push(x.clone()) } }
    out
}
`;

async function blooded(database: "postgres" | "sqlite", kinds: Kind[], setting: Setting, dir: string, url: string) {
  const pg = database === "postgres";
  const from = join(here, pg ? "codecs" : "shop");
  const manifest = readFileSync(join(from, "package.blood"), "utf8").replace(/name: "\w+"/, `name: "${setting}"`);
  // `sql.pg.PoolConfig` holds a `pg.Config`, whose package a caller names too.
  const named = manifest.replace('        Dep { name: "sql.pg"', '        Dep { name: "pg", source: .Blood, caps: [.Clock, .Fs, .Net, .Random] }\n        Dep { name: "sql.pg"').replace(/        Grant \{ source: \.Blood, via: \["sql\.pg", "pg"\].*\n/, "");
  writeFileSync(join(dir, "package.blood"), pg ? named : manifest);
  cpSync(join(from, "package.lock"), join(dir, "package.lock"));
  const schema = pg ? "" : `priv const SCHEMA: str = r#"${schemas().lite}"#\n\n`;
  const provide = pg ? "provide { sql.pg.Pooled(pool) }" : "provide { sql.sqlite.Memory }";
  const pooled = pg && setting === "text" && pooler !== undefined;
  const open = pg ? `let pool = ${POOLS[setting](url)}\n        defer pool.close()\n        ` : "";
  writeFileSync(join(dir, "matrix_tests.blood"), `namespace ${setting}.matrix\n\n${schema}test "matrix" {\n    provide { std.sys.Host${pg ? ", crypto.Unaudited, tls.Disabled" : ""} } {\n        ${open}${provide} {\n${pg ? "" : "            sql.exec_script(SCHEMA)?\n"}${kinds.map((kind) => `            each_${kind.name}()?\n${pooled ? `            std.sys.Stdio.eprintln("pid\\t\${sql"select pg_backend_pid()".scalar<i32>()?}")\n` : ""}`).join("")}        }\n    }\n}\n\n${pg ? PRESENT : ""}${kinds.map((kind) => test(database, setting, kind, dir)).join("\n")}`);
  await run(blood, ["pkg", "lock"], { cwd: dir });
  const { stdout, stderr } = await run(blood, ["test", "--show-output", "--timeout", "300"], { cwd: dir, maxBuffer: 1 << 28, env: { ...process.env, TZ: ZONES[setting] } }).catch((error: { stdout: string; stderr: string }) => {
    throw new Error(`${database} ${setting}: the generated code's test failed\n${`${error.stdout}${error.stderr}`.split("\n").filter((line) => !line.startsWith("cell\t")).slice(0, 40).join("\n")}`);
  });
  if (pooled && new Set(`${stdout}${stderr}`.match(/pid\t\d+/g)).size < 2) throw new Error(ONE_CONNECTION);
  // What each value's places said, by the kind's name and the value's number.
  const said = new Map<string, Map<Place, [string, string | undefined]>>();
  for (const line of `${stdout}\n${stderr}`.split("\n")) {
    const at = line.indexOf("cell\t");
    if (at < 0) continue;
    const [, name, id, place, outcome, why] = line.slice(at).split("\t") as [string, string, string, Place, string, string | undefined];
    said.set(`${name} ${id}`, (said.get(`${name} ${id}`) ?? new Map()).set(place, [outcome, why]));
  }
  for (const kind of kinds) {
    const proved = new Map(kind.places!.map((place) => [place, 0]));
    for (const [i, value] of kind.values.entries()) {
      const of = said.get(`${kind.name} ${i + 1}`) ?? new Map<Place, [string, string | undefined]>();
      const what = `${database} ${setting} ${kind.name} ${JSON.stringify(value)}`;
      const isExact = (place: Place) => of.get(place)?.[0] === "exact";
      for (const place of kind.places!) {
        const [outcome, why] = of.get(place) ?? ["missing", undefined];
        if (outcome === "exact" || (outcome === "shown" && (isExact("write") || isExact("rows")))) proved.set(place, proved.get(place)! + 1);
        else if (outcome === "shown") read.push(`${what}: read as ${why}`);
        // SQLite puts no bytes in JSON, and says so as it does of a statement it can't read.
        else if (outcome === "refused" && (!BROKEN.test(why ?? "") || (database === "sqlite" && place === "document" && value.startsWith("x'")))) refused.push(`${what}: ${place}: ${why}`);
        // What is refused when it is read has nothing to send.
        else if (outcome !== "missing" || place === "document" || of.get("read")?.[0] !== "refused") wrong.push(`${what}: ${place}: ${outcome === "missing" ? "didn't run" : why}`);
      }
    }
    exact += [...proved.values()].reduce((a, b) => a + b, 0);
    kept.push(`${database} ${setting} ${kind.name}: ${[kind.type, ...kind.others!].join(", ")}; of ${kind.values.length}, ${[...proved].map(([place, n]) => `${place} ${n}`).join(", ")}`);
  }
}

const { pg, lite } = schemas();
const psql = (database: string, ...args: string[]) => execFileSync("psql", ["-qAt", "-v", "ON_ERROR_STOP=1", `${server}/${database}`, ...args], { encoding: "utf8", stdio: ["pipe", "pipe", "inherit"] });
psql("postgres", "-c", "drop database if exists reylo_blood_matrix with (force)", "-c", "create database reylo_blood_matrix");
writeFileSync(join(work, "schema.sql"), pg);
psql("reylo_blood_matrix", "-f", join(work, "schema.sql"));
const unlisted = psql("reylo_blood_matrix", "-c", "select typname from pg_type t where typnamespace = 'pg_catalog'::regnamespace and typtype in ('b', 'r', 'm') and typcategory <> 'A' and not exists (select from pg_attribute a join pg_class c on c.oid = attrelid where atttypid = t.oid and relname like 'k\\_%')").trim().split("\n").filter((name) => !INTERNAL.test(name));
if (unlisted.length > 0) throw new Error(`Postgres has types this doesn't try: ${unlisted.join(", ")}`);
const file = join(work, "matrix.db");
new DatabaseSync(file).exec(lite);

// A pooler opens its connections a moment after its first client comes, and until then gives a client the same one.
if (pooler !== undefined) {
  const statement = ["-c", "select pg_backend_pid()"];
  for (let tries = 0; ; tries++) {
    const { stdout } = await run("psql", ["-qAt", `${pooler}/reylo_blood_matrix`, ...Array(6).fill(statement).flat()]).catch(() => ({ stdout: "" }));
    if (new Set(stdout.trim().split("\n")).size > 1) break;
    if (tries === 80) throw new Error(ONE_CONNECTION);
    await setTimeout(250);
  }
}

const runs = await Promise.allSettled((Object.keys(SETTINGS) as Setting[]).flatMap((setting) => ([["postgres", postgres, `${server}/reylo_blood_matrix`], ["sqlite", sqlite, `sqlite:${file}`]] as const).map(async ([database, kinds, url]) => {
  const dir = join(work, database, setting);
  await blooded(database, await generate(database, kinds, setting, dir, url), setting, dir, url);
})));

const broken = runs.flatMap((run) => (run.status === "rejected" ? [String((run.reason as Error).message)] : []));
if (broken.length > 0) throw new Error(broken.join("\n\n"));

console.log(`${exact} exact, ${refused.length} refused, ${wrong.length} wrong, ${read.length} read and not sent back`);
for (const line of wrong) console.log(`wrong: ${line}`);
const list = join(here, "matrix.txt");
const lines = [...kept.sort(), "", ...refused.sort(), "", ...read.sort()];
if (process.argv.includes("--update")) writeFileSync(list, `${lines.join("\n")}\n`);
else {
  const before = new Set(existsSync(list) ? readFileSync(list, "utf8").split("\n") : []);
  const now = new Set(lines);
  const [gone, come] = [[...before].filter((line) => !now.has(line)), lines.filter((line) => !before.has(line))];
  for (const line of gone) console.log(`- ${line}`);
  for (const line of come) console.log(`+ ${line}`);
  if (gone.length + come.length > 0) {
    console.log("matrix.txt says otherwise: read each line above, and write it with --update if it is right");
    process.exitCode = 1;
  }
}
if (wrong.length > 0) process.exitCode = 1;
