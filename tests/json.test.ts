import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { sqlModule } from "../src/loader.ts";
import { reyloImport } from "../src/query-module.ts";
import { closeSessions, declarations, driver, DRIVERS, MODULE, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, ROOT, transform } from "./helpers.ts";
import { imported, on, type AnyQuery } from "./run.ts";

// A `json` or `jsonb` value that nothing in the schema or the statement gives a shape is any JSON
// value, `Json`, which `reylo` exports and a module imports where one of its types names it; so is
// a value Reylo cannot type inside JSON a statement builds. A JSON parameter's null is JSON's null
// where the statement takes no SQL NULL for it, and SQL NULL where it does.

// TypeScript's own launcher, run by this Node: node_modules/.bin holds a shell script, which Windows cannot start.
const TSC = join(ROOT, "node_modules", "typescript", "bin", "tsc");

const QUERY_ONLY = `import type { Query, QueryColumns } from "reylo";`;
const WITH_JSON = `import type { Json, Query, QueryColumns } from "reylo";`;
// A JSON parameter with no schema takes whatever JSON.stringify writes: JsonInput.
const WITH_INPUT = `import type { JsonInput, Query, QueryColumns } from "reylo";`;
const WITH_BOTH = `import type { Json, JsonInput, Query, QueryColumns } from "reylo";`;

test("a module imports Json from reylo only where one of its types names it", () => {
  assert.equal(reyloImport("{ stage: Json }", "{ id: number }"), WITH_JSON);
  assert.equal(reyloImport("Record<never, never>", "{ tags: Json[]; doc: Record<string, Json>; g: { type: string; [key: string]: Json | undefined } }"), WITH_JSON);
  // A key of that name, a string literal type and a column's comment name no type.
  assert.equal(reyloImport("{ Json: number; Jsonb?: string }", `{ kind: "Json" | "a Json b" }`), QUERY_ONLY);
  assert.equal(reyloImport("{ p: JsonInput }", "{ r: Json }"), WITH_BOTH);
  assert.equal(reyloImport("{ p: JsonInput }", "never"), WITH_INPUT);
  assert.equal(reyloImport("{ JsonInput: number }", "never"), QUERY_ONLY);
  assert.equal(reyloImport("Record<never, never>", "{\n  /** the Json payload */\n  id: number;\n}"), QUERY_ONLY);
  // A comment's delimiter inside a quoted name starts no comment, and a quote inside a comment no string.
  assert.equal(reyloImport("Record<never, never>", `{ "/*": number; data: Json; "*/": number }`), WITH_JSON);
  assert.equal(reyloImport("Record<never, never>", `{\n  /** a " quote */\n  data: Json;\n  /** another " */\n  id: number;\n}`), WITH_JSON);
  assert.equal(reyloImport("Record<never, never>", `{\n  /** a " quote */\n  id: number;\n  /** Json" */\n  n: number;\n}`), QUERY_ONLY);
});

test("SQLite: a value nothing types inside JSON the statement builds is Json, which the type check reads as any JSON value, and a JSON parameter's null is JSON's null where the statement takes no SQL NULL", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-json-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table docs (id integer primary key, doc text not null)");
  db.close();
  mkdirSync(join(root, "node_modules", "@reylosql"), { recursive: true });
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  symlinkSync(join(ROOT, "packages", "sqlite"), join(root, "node_modules", "@reylosql", "sqlite"));
  // noUnusedLocals: a module that names no Json imports none.
  const compilerOptions = { target: "esnext", module: "nodenext", lib: ["esnext"], types: [], strict: true, noUnusedLocals: true, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true };
  writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions, contentMappers: [{ package: "reylo" }], include: ["main.ts"] }));
  const files = {
    "built.sql": "select json_object('k', json_extract(doc, '$.a'), 'n', id) as f from docs\n",
    "plain.sql": "select json_object('Json', id) as Json from docs\n",
  };
  for (const [name, text] of Object.entries(files)) writeFileSync(join(root, name), text);
  const declared = await declarations(root, files);
  assert.deepEqual(declared["built.sql"]!.split("\n").slice(0, 3), [WITH_JSON, "export type Params = Record<string, never>;", "export type Row = { f: { k: Json; n: number } };"]);
  assert.deepEqual(declared["plain.sql"]!.split("\n").slice(0, 3), [QUERY_ONLY, "export type Params = Record<string, never>;", "export type Row = { Json: { Json: number } };"]);
  writeFileSync(
    join(root, "main.ts"),
    [
      `import type { Json } from "reylo";`,
      `import type { Row } from "./built.sql";`,
      `import type { Row as Plain } from "./plain.sql";`,
      `declare const row: Row;`,
      `declare const plain: Plain;`,
      `export const k: Json = row.f.k;`,
      `export const n: number = row.f.n;`,
      `// @ts-expect-error a JSON value is no string until it is narrowed`,
      `export const s: string = row.f.k;`,
      `export const narrowed: string | undefined = typeof row.f.k === "string" ? row.f.k : undefined;`,
      `export const key: number = plain.Json.Json;`,
      ``,
    ].join("\n"),
  );
  const r = spawnSync(process.execPath, [TSC, "-p", "tsconfig.json", "--runExternalCode", "--pretty", "false"], { cwd: root, encoding: "utf8" });
  assert.equal(r.stdout + r.stderr, "");
  assert.equal(r.status, 0);
  const keep = `select coalesce(:doc::json, json('"kept"')) as doc, coalesce(:keep::nullable(json), json('"kept"')) as keep\n`;
  assert.deepEqual(types((await declarations(root, { "keep.sql": keep }))["keep.sql"]!), [WITH_INPUT, "export type Params = { doc: JsonInput; keep?: JsonInput };", "export type Row = { doc: string; keep: string };"]);
  await closeSessions();
  const lite = new DatabaseSync(join(root, "app.db"));
  try {
    // A coalesce of a parameter takes no SQL NULL for it, so its null is the JSON text null, which
    // the coalesce keeps; one cast to nullable(json) takes SQL NULL, which the coalesce replaces.
    assert.deepEqual({ ...((await on(lite).run((await built(root, "keep", keep)), { doc: null, keep: null })) as object) }, { doc: "null", keep: '"kept"' });
  } finally {
    lite.close();
  }
});

test("SQLite: a document `.run()` returns from JSON a statement builds goes back in as a JSON parameter unchanged, an infinity written as SQLite writes one, -0 as -0e0, and NaN, which SQLite holds none of, is refused", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-json-")));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const lite = new DatabaseSync(join(root, "app.db"));
  lite.exec("create table docs (id integer primary key, doc text not null)");
  try {
    const read = await built(root, "build", "select json_object('inf', 1e999, 'neg', -1e999) as doc\n");
    const write = await built(root, "insert", "insert into docs (id, doc) values (:id, :doc::json)\n");
    const { doc } = (await on(lite).run(read)) as { doc: Record<string, number> };
    assert.deepEqual(doc, { inf: Infinity, neg: -Infinity });
    await on(lite).run(write, { id: 1, doc: { ...doc, z: -0 } });
    assert.deepEqual({ ...lite.prepare("select doc, doc ->> '$.inf' as inf, doc ->> '$.neg' as neg from docs").get() }, { doc: `{"inf":9e999,"neg":-9e999,"z":-0e0}`, inf: Infinity, neg: -Infinity });
    assert.ok(Object.is(JSON.parse(String(lite.prepare("select doc from docs").get()!.doc)).z, -0));
    await assert.rejects(async () => on(lite).run(write, { id: 2, doc: { n: NaN } }), /: Parameter "doc" at \/n is NaN, which SQLite holds no value for: write null or a string in its place\.$/);
  } finally {
    lite.close();
    await closeSessions();
  }
});

test("SQLite: a value that is one of the documents a statement builds is typed as either and comes back as the one it is, at the top of a column and inside a document, NULL where no branch is taken, and the text it is beside other text", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-json-")));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const lite = new DatabaseSync(join(root, "app.db"));
  writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions: { strict: true, noEmit: true }, contentMappers: [{ package: "reylo" }] }));
  lite.exec("create table users (id integer primary key, name text not null); insert into users values (1, 'a'), (2, 'b'), (3, 'c')");
  try {
    const raw = "select id, case when id = 1 then json_object('a', id) when id = 2 then json_array(name) end as top, json_object('d', iif(id > 2, json_object('n', name), json_array(id))) as inside, case when id = 1 then json_object('a', id) else 'none' end as mixed from users order by id\n";
    assert.deepEqual(types((await declarations(root, { "choice.sql": raw }))["choice.sql"]!).at(-1), 'export type Row = { id: Id<number, "main.users.id">; top: [string] | { a: number } | null; inside: { d: [number] | { n: string } }; mixed: string };');
    const rows = (await on(lite).run(await built(root, "choice", raw))) as object[];
    assert.deepEqual(rows.map((r) => ({ ...r })), [
      { id: 1, top: { a: 1 }, inside: { d: [1] }, mixed: '{"a":1}' },
      { id: 2, top: ["b"], inside: { d: [2] }, mixed: "none" },
      { id: 3, top: null, inside: { d: { n: "c" } }, mixed: "none" },
    ]);
  } finally {
    lite.close();
    await closeSessions();
  }
});

test("SQLite: text, numbers, truth values and nulls a statement writes into JSON are typed as themselves, so that a switch on one narrows a union of its documents", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-json-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const lite = new DatabaseSync(join(root, "app.db"));
  lite.exec("create table payments (id integer primary key, kind text not null, last4 text not null, iban text not null); insert into payments values (1, 'card', '4242', ''), (2, 'bank', '', 'DE89'), (3, 'cash', '', '')");
  mkdirSync(join(root, "node_modules", "@reylosql"), { recursive: true });
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  symlinkSync(join(ROOT, "packages", "sqlite"), join(root, "node_modules", "@reylosql", "sqlite"));
  const compilerOptions = { target: "esnext", module: "nodenext", lib: ["esnext"], types: [], strict: true, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true };
  writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions, contentMappers: [{ package: "reylo" }], include: ["main.ts"] }));
  const files = {
    "methods.sql": "select case kind when 'card' then json_object('kind', 'card', 'last4', last4) when 'bank' then json_object('kind', 'bank', 'iban', iban) else json_object('kind', 'cash', 'last4', null, 'fee', 0) end as method from payments order by id\n",
    // Documents that differ only in what they write are one, more than the 64 a value may be among them.
    "states.sql": `select case id ${Array.from({ length: 70 }, (_, i) => `when ${i} then json_object('state', 's${i % 3}', 'n', ${i})`).join(" ")} else json_object('state', 'other', 'n', id) end as doc, json_object('ok', true, 'half', 1.5, 'big', 9007199254740993, 'size', case when id = 1 then 'small' else 'large' end) as fixed from payments order by id\n`,
  };
  // Doubles whose nearest neighbor a careless reader of their digits gives instead.
  const doubles = [1.602176634e-19, 6.02214076e23, 7e-25, 1.054571817e-34, 1.5e300];
  const constants = `select json_object(${doubles.map((n, i) => `'n${i}', ${n}`).join(", ")}) as doc\n`;
  for (const [name, text] of Object.entries(files)) writeFileSync(join(root, name), text);
  writeFileSync(
    join(root, "main.ts"),
    [
      `import type { Row } from "./methods.sql";`,
      `export function label(method: Row["method"]): string {`,
      `  switch (method.kind) {`,
      `    case "card": return method.last4;`,
      `    case "bank": return method.iban;`,
      `    case "cash": return String((method.last4 satisfies null) ?? (method.fee satisfies 0));`,
      `    default: return method satisfies never;`,
      `  }`,
      `}`,
      `// @ts-expect-error no document's kind`,
      `export const other: Row["method"]["kind"] = "cheque";`,
      ``,
    ].join("\n"),
  );
  try {
    const declared = await declarations(root, files);
    assert.deepEqual(types(declared["methods.sql"]!).at(-1), 'export type Row = { method: { kind: "card"; last4: string } | { kind: "bank"; iban: string } | { kind: "cash"; last4: null; fee: 0 } };');
    assert.deepEqual(types(declared["states.sql"]!).at(-1), 'export type Row = { doc: { state: "s0" | "s1" | "s2" | "other"; n: number }; fixed: { ok: true; half: 1.5; big: 9007199254740993n; size: "small" | "large" } };');
    const r = spawnSync(process.execPath, [TSC, "-p", "tsconfig.json", "--runExternalCode", "--pretty", "false"], { cwd: root, encoding: "utf8" });
    assert.equal(r.stdout + r.stderr, "");
    assert.equal(r.status, 0);
    const typed = types((await declarations(root, { "doubles.sql": constants }))["doubles.sql"]!).at(-1)!;
    const { doc } = (await on(lite).run(await built(root, "doubles", constants))) as { doc: Record<string, number> };
    for (const [i, n] of doubles.entries()) {
      assert.equal(Number(new RegExp(`n${i}: ([^;}]+?) ?[;}]`).exec(typed)?.[1]), n, typed);
      assert.equal(doc[`n${i}`], n);
    }
    await closeSessions();
    const rows = (await on(lite).run(await built(root, "methods", files["methods.sql"]))) as { method: unknown }[];
    assert.deepEqual(rows.map((row) => row.method), [{ kind: "card", last4: "4242" }, { kind: "bank", iban: "DE89" }, { kind: "cash", last4: null, fee: 0 }]);
    // A constant past 2^53 - 1 is a BigInt, as it is outside a document.
    assert.deepEqual(((await on(lite).run(await built(root, "states", files["states.sql"]))) as { fixed: object }[])[0]!.fixed, { ok: true, half: 1.5, big: 9007199254740993n, size: "small" });
  } finally {
    lite.close();
    await closeSessions();
  }
});

/** A project at a new directory on `url`, with `driver` from lab/drivers installed. */
function project(url: string, driver: string): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-json-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  mkdirSync(join(root, "node_modules"));
  symlinkSync(join(DRIVERS, driver), join(root, "node_modules", driver));
  return root;
}

/** The module a build step writes for `raw`, imported: its default export. */
async function built(root: string, name: string, raw: string): Promise<AnyQuery> {
  const file = join(root, `${name}.sql`);
  writeFileSync(file, raw);
  const { code } = await sqlModule(file, raw);
  const out = join(root, `${name}.mjs`);
  writeFileSync(out, code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
  return await imported(out);
}

/** A module's Params and Row lines. */
const types = (declaration: string) => declaration.split("\n").filter((line) => /^export type (Params|Row) = /.test(line) || line.startsWith("import type"));

test("Postgres: a jsonb value nothing constrains is Json, and its parameter's null is JSON's null where the statement takes no SQL NULL", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_json", "create table events (id int generated always as identity primary key, payload jsonb not null, meta jsonb)");
  const sql = own.sql;
  const root = project(own.url, "postgres");
  const stage = `with args as (select :stage::jsonb as stage) select stage, stage->'a' as a from args\n`;
  const insert = "insert into events (payload, meta) values (:payload, :meta) returning id\n";
  const keep = `select coalesce(:doc::jsonb, '"kept"') as doc, coalesce(:keep::nullable(jsonb), '"kept"') as keep\n`;
  try {
    const declared = await declarations(root, { "stage.sql": stage, "insert.sql": insert, "keep.sql": keep });
    assert.deepEqual(types(declared["stage.sql"]!), [WITH_BOTH, "export type Params = { stage: JsonInput };", "export type Row = { stage: Json; a: Json };"]);
    assert.deepEqual(types(declared["insert.sql"]!), [WITH_INPUT, "export type Params = { payload: JsonInput; meta?: JsonInput };", "export type Row = { id: Id<number, \"public.events.id\"> };"]);
    assert.deepEqual(types(declared["keep.sql"]!), [WITH_BOTH, "export type Params = { doc: JsonInput; keep?: JsonInput };", "export type Row = { doc: Json; keep: Json };"]);
    await closeSessions();
    const write = await built(root, "insert", insert);
    // payload, a NOT NULL column, takes JSON's null; meta, which takes SQL NULL, takes it for null.
    const { id } = (await on(sql).run(write, { payload: null, meta: null })) as { id: number };
    const { id: other } = (await on(sql).run(write, { payload: { a: [1, "x"] } })) as { id: number };
    await assert.rejects(async () => on(sql).run(write, { meta: {} }), { name: "TypeError", message: /Parameter "payload" is missing, and the statement takes no null for it\.$/ });
    const stored = await sql.unsafe(`select id, payload is null as payload_null, payload = 'null'::jsonb as json_null, payload::text as payload, meta is null as meta_null from events order by id`);
    assert.deepEqual(stored.map((row: Record<string, unknown>) => ({ ...row })), [
      { id, payload_null: false, json_null: true, payload: "null", meta_null: true },
      { id: other, payload_null: false, json_null: false, payload: `{"a": [1, "x"]}`, meta_null: true },
    ]);
    const read = await built(root, "stage", stage);
    assert.deepEqual({ ...((await on(sql).run(read, { stage: { a: "draft" } })) as object) }, { stage: { a: "draft" }, a: "draft" });
    assert.deepEqual({ ...((await on(sql).run(read, { stage: null })) as object) }, { stage: null, a: null });
    // A coalesce of a parameter takes no SQL NULL for it, so its null is JSON's null, which the
    // coalesce keeps; one cast to nullable(jsonb) takes SQL NULL, which the coalesce replaces.
    assert.deepEqual({ ...((await on(sql).run((await built(root, "keep", keep)), { doc: null, keep: null })) as object) }, { doc: null, keep: "kept" });
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a float inside JSON is a number, NaN and the infinities among them, and a numeric its digits, on every driver", { skip: pgLive }, async () => {
  // `ratio` and `score` can hold neither NaN nor an infinity: their CHECKs keep them out. A sized
  // `total` holds NaN and no infinity.
  const setup = `create domain unit_score as float8 check (value >= 0 and value <= 1);
    create table prices (id int primary key, rate float8, amount numeric check (amount >= 0), total numeric(10,2), ratio float8 check (ratio between 0 and 1), score unit_score);
    insert into prices values (1, 'NaN', 'Infinity', 'NaN', 0.5, 1), (2, '-Infinity', 'NaN', 12.5, 0, 0), (3, 1.5, 2, 3.25, null, null)`;
  const own = await postgresDatabase("reylo_json_numbers", setup);
  const root = project(own.url, "pg");
  const built_ = `select id, json_build_object('rate', rate, 'amount', amount, 'total', total, 'ratio', ratio, 'score', score, 'pair', array[rate, rate]) as doc from prices order by id\n`;
  const whole = `select jsonb_agg(p order by p.id) as rows from prices p\n`;
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const declared = await declarations(root, { "built.sql": built_, "whole.sql": whole });
    const nonFinite = "number | null";
    assert.deepEqual(types(declared["built.sql"]!).slice(-1), [`export type Row = { id: Id<number, "public.prices.id">; doc: { rate: ${nonFinite}; amount: string | null; total: string | null; ratio: number | null; score: number | null; pair: (${nonFinite})[] } };`]);
    assert.deepEqual(types(declared["whole.sql"]!).slice(-1), [`export type Row = { rows: { id: number; rate: ${nonFinite}; amount: string | null; total: string | null; ratio: number | null; score: number | null }[] | null };`]);
    await closeSessions();
    // The module reads each numeric's digits, and holds the Postgres array inside the document to one level.
    const { code } = await sqlModule(join(root, "built.sql"), built_);
    assert.match(code, / columnNumbersReader\(readExactJson, \{"keys":\[\["rate",\{"column":"float"\}\],\["amount","decimal"\],\["total","decimal"\],\["pair",\{"items":\{"column":"float"\},"flat":true\}\]\]\}, \{ "float": \w*readNumber \}\)/);
    const read = await built(root, "built", built_);
    const expected = [
      { id: 1, doc: { rate: NaN, amount: "Infinity", total: "NaN", ratio: 0.5, score: 1, pair: [NaN, NaN] } },
      { id: 2, doc: { rate: -Infinity, amount: "NaN", total: "12.50", ratio: 0, score: 0, pair: [-Infinity, -Infinity] } },
      { id: 3, doc: { rate: 1.5, amount: "2", total: "3.25", ratio: null, score: null, pair: [1.5, 1.5] } },
    ];
    for (const db of [own.sql, client]) assert.deepEqual(((await on(db).run(read)) as object[]).map((row) => ({ ...row })), expected);
    const rows = await built(root, "whole", whole);
    for (const db of [own.sql, client]) {
      assert.deepEqual({ ...((await on(db).run(rows)) as object) }, { rows: expected.map(({ id, doc: { pair: _, ...doc } }) => ({ id, ...doc })) });
    }
    // A row keeps the last column of each name; a column named `__proto__` or `constructor` is one
    // like any other, and each document is as Postgres wrote it.
    const shadowed = `select json_build_object('n', 'NaN'::float8) as x, json_build_object('n', 'NaN'::text) as x, json_build_object('n', 'NaN'::text) as y, json_build_object('n', 'NaN'::float8) as y, json_build_object('n', 'NaN'::float8) as "__proto__", json_build_object('n', 'NaN'::text) as "constructor"\n`;
    assert.doesNotMatch((await sqlModule(join(root, "shadowed.sql"), shadowed)).code, /nonFinite: \[/);
    const same = await built(root, "shadowed", shadowed);
    for (const db of [own.sql, client]) {
      const row = { ...((await on(db).run(same)) as object) };
      assert.deepEqual(row, { x: { n: "NaN" }, y: { n: NaN }, ["__proto__"]: { n: NaN }, constructor: { n: "NaN" } });
      assert.ok(Object.hasOwn(row, "__proto__"));
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a numeric inside JSON is its exact digits, a string, as a numeric column is, on every driver", { skip: pgLive }, async () => {
  const setup = `create table prices (id int primary key, amount numeric not null, total numeric(30,20) check (total >= 0));
    insert into prices values (1, 1.23456789012345678901, 12.5), (2, 'NaN', null)`;
  const own = await postgresDatabase("reylo_json_decimals", setup);
  const root = project(own.url, "pg");
  const doc = `select id, amount, json_build_object('amount', amount, 'total', total) as doc, jsonb_build_object('amounts', array[amount]) as b, to_json(amount) as alone from prices order by id\n`;
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const declared = await declarations(root, { "doc.sql": doc });
    assert.deepEqual(types(declared["doc.sql"]!).slice(-1), ["export type Row = { id: Id<number, \"public.prices.id\">; amount: string; doc: { amount: string; total: string | null }; b: { amounts: string[] }; alone: string };"]);
    await closeSessions();
    const read = await built(root, "doc", doc);
    const expected = [
      { id: 1, amount: "1.23456789012345678901", doc: { amount: "1.23456789012345678901", total: "12.50000000000000000000" }, b: { amounts: ["1.23456789012345678901"] }, alone: "1.23456789012345678901" },
      { id: 2, amount: "NaN", doc: { amount: "NaN", total: null }, b: { amounts: ["NaN"] }, alone: "NaN" },
    ];
    for (const db of [own.sql, client]) assert.deepEqual(((await on(db).run(read)) as object[]).map((row) => ({ ...row })), expected);
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: jsonb's || and - on objects its constructors build are the object they leave, a numeric in it its exact digits and a bigint a BigInt, on every driver", { skip: pgLive }, async () => {
  const setup = `create table amounts (id int primary key, tag text not null, cost numeric(30,12) not null, qty bigint, ok boolean);
    insert into amounts values (1, 'alpha', 1234567890123456.123456789012, 2, true), (2, 'beta', 0.1, 9007199254740993, null)`;
  const own = await postgresDatabase("reylo_json_edits", setup);
  const root = project(own.url, "pg");
  const edited = `select (to_jsonb(a) - 'qty') || jsonb_build_object('tag', a.id, '__proto__', a.tag) as doc from amounts a order by a.id\n`;
  const kept = `select to_jsonb(a) - 'cost' as doc from amounts a where a.id <= :upto::int order by a.id\n`;
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const declared = await declarations(root, { "edited.sql": edited, "kept.sql": kept });
    assert.deepEqual(types(declared["edited.sql"]!).slice(-1), ["export type Row = { doc: { id: number; cost: string; ok: boolean | null; tag: number; __proto__: string } };"]);
    assert.deepEqual(types(declared["kept.sql"]!).slice(-1), ["export type Row = { doc: { id: number; tag: string; qty: bigint | null; ok: boolean | null } };"]);
    await closeSessions();
    const read = await built(root, "edited", edited);
    const within = await built(root, "kept", kept);
    // `__proto__` is a key of the object like any other, which an object literal cannot write.
    const expected = [
      JSON.parse(`{ "doc": { "id": 1, "cost": "1234567890123456.123456789012", "ok": true, "tag": 1, "__proto__": "alpha" } }`),
      JSON.parse(`{ "doc": { "id": 2, "cost": "0.100000000000", "ok": null, "tag": 2, "__proto__": "beta" } }`),
    ];
    for (const db of [own.sql, client]) {
      assert.deepEqual(((await on(db).run(read)) as object[]).map((row) => ({ ...row })), expected);
      assert.deepEqual(((await on(db).run(within, { upto: 1 })) as object[]).map((row) => ({ ...row })), [{ doc: { id: 1, tag: "alpha", qty: 2n, ok: true } }]);
      assert.deepEqual(((await on(db).run(within, { upto: 2 })) as { doc: object }[])[1]!.doc, { id: 2, tag: "beta", qty: 9007199254740993n, ok: null });
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: JSON a statement builds keeps its types and its numbers' digits beside jsonb edits, however many and whatever they read, on every driver", { skip: pgLive }, async () => {
  const setup = "create table amounts (id int primary key, cost numeric(30,12) not null); insert into amounts values (1, 1234567890123456.123456789012)";
  const own = await postgresDatabase("reylo_json_beside_edits", setup);
  const root = project(own.url, "pg");
  // However many edited rows there are, each of them and the edit after them keep their types.
  const rows = Array.from({ length: 12 }, (_, i) => `a${i}`);
  const edits = [...rows.map((a) => `to_jsonb(${a}) - 'cost' as ${a}`), `jsonb_build_object('rank', row_number() over w) - 'none' as ranked`];
  const beside = `select ${edits.join(", ")}, jsonb_build_object('a\\b', 1, 'price', a0.cost) as plain from ${rows.map((a) => `amounts ${a}`).join(", ")} window w as (order by a0.id)\n`;
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const row = types((await declarations(root, { "beside.sql": beside }))["beside.sql"]!).at(-1)!;
    assert.match(row, /; plain: \{ "a\\\\b": 1; price: string \} \};$/);
    assert.match(row, /\{ a0: \{ id: number \}; .*; a11: \{ id: number \}; ranked: \{ rank: bigint \}; /);
    await closeSessions();
    const read = await built(root, "beside", beside);
    for (const db of [own.sql, client]) {
      const [found] = (await on(db).run(read)) as { a11: unknown; ranked: unknown; plain: unknown }[];
      assert.deepEqual([found!.a11, found!.ranked, found!.plain], [{ id: 1 }, { rank: 1n }, { "a\\b": 1, price: "1234567890123456.123456789012" }]);
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: JSON beside or around a window function reads by its types, a numeric its exact digits and a bigint a BigInt, whether the window is named or written inline, on every driver", { skip: pgLive }, async () => {
  const setup = `create table sales (id int primary key, region text not null, price numeric(30,12) not null, qty bigint not null);
    insert into sales values (1, 'east', 1234567890123456.123456789012, 2), (2, 'east', 0.1, 9007199254740993)`;
  const own = await postgresDatabase("reylo_json_windows", setup);
  const root = project(own.url, "pg");
  const select = (by: string, totalled: string) => `select jsonb_build_object('rank', rank() over ${by}, 'total', sum(s.price) over ${totalled}) as doc, jsonb_build_object('price', s.price) as beside from sales s`;
  const statements = {
    named: `${select("w", "(v rows 1 preceding)")} window v as (partition by s.region order by s.id), w as (v) order by s.id\n`,
    inline: `${select("(partition by s.region order by s.id)", "(partition by s.region order by s.id rows 1 preceding)")} order by s.id\n`,
  };
  const greatest = "select jsonb_build_object('qty', max(s.qty) over w) as doc from sales s window w as (order by s.id) order by s.id\n";
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const declared = await declarations(root, { "named.sql": statements.named, "inline.sql": statements.inline });
    for (const name of ["named.sql", "inline.sql"]) assert.deepEqual(types(declared[name]!).slice(-1), ["export type Row = { doc: { rank: bigint; total: string }; beside: { price: string } };"], name);
    await closeSessions();
    for (const [name, sql] of Object.entries(statements)) {
      const read = await built(root, name, sql);
      const expected = [
        { doc: { rank: 1n, total: "1234567890123456.123456789012" }, beside: { price: "1234567890123456.123456789012" } },
        { doc: { rank: 2n, total: "1234567890123456.223456789012" }, beside: { price: "0.100000000000" } },
      ];
      for (const db of [own.sql, client]) assert.deepEqual(((await on(db).run(read)) as object[]).map((row) => ({ ...row })), expected, name);
    }
    const past = await built(root, "greatest", greatest);
    for (const db of [own.sql, client]) assert.deepEqual(((await on(db).run(past)) as { doc: object }[]).map((row) => row.doc), [{ qty: 2n }, { qty: 9007199254740993n }]);
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: JSON alternatives that hold their numbers under different keys each read them by their own type, a numeric its exact digits and a bigint a BigInt, on every driver", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_json_alternatives", "create table amounts (id int primary key, cost numeric(30,12) not null, qty bigint); insert into amounts values (1, 1234567890123456.123456789012, 9007199254740993), (2, 15.000000000001, null), (3, 0.100000000000, 2)");
  const root = project(own.url, "pg");
  // ABSENT ON NULL leaves no element in place, so each element is either object.
  const either = (a: string, b: string) => `select json_array(case when id % 2 = 1 then ${a} end, ${b} absent on null) as doc from amounts order by id\n`;
  const statements = {
    "wide.sql": either("jsonb_build_object('val', qty)", "jsonb_build_object('ok', id::bigint)"),
    "money.sql": either("jsonb_build_object('money', cost)", "jsonb_build_object('other', cost * 2)"),
    "deep.sql": either("jsonb_build_object('extra', jsonb_build_object('due', cost))", "jsonb_build_object('extra', jsonb_build_object('recommended', cost * 2))"),
    // A key both objects hold, the one a numeric and the other an int4, is each number's digits.
    "shared.sql": either("jsonb_build_object('price', cost)", "jsonb_build_object('price', id)"),
    // Values of different kinds at one place are each read as their own: the objects by their keys, an array by its items.
    "kinds.sql": "select json_array(case when id % 2 = 1 then jsonb_build_object('val', qty, 'cost', cost) end, jsonb_build_array(id::bigint), jsonb_build_object('ok', id::bigint) absent on null) as doc from amounts order by id\n",
    "kindsDecimal.sql": either("jsonb_build_object('cost', cost)", "jsonb_build_array(cost * 2)"),
    // An array of two dimensions, which neither type its place may hold has.
    "dimensions.sql": "select json_array('{{9007199254740993}}'::bigint[], case when id = 1 then jsonb_build_array(id::bigint) end absent on null) as doc from amounts where id = 2\n",
    // A tuple that holds a Postgres array beside a Postgres array, which holds none.
    "nests.sql": either("jsonb_build_array(array[qty])", "array[id::bigint]"),
  };
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const declared = await declarations(root, statements);
    assert.deepEqual(types(declared["wide.sql"]!).slice(-1), ["export type Row = { doc: ({ val: bigint | null } | { ok: bigint })[] };"]);
    assert.deepEqual(types(declared["money.sql"]!).slice(-1), ["export type Row = { doc: ({ money: string } | { other: string })[] };"]);
    assert.deepEqual(types(declared["deep.sql"]!).slice(-1), ["export type Row = { doc: ({ extra: { due: string } } | { extra: { recommended: string } })[] };"]);
    assert.deepEqual(types(declared["shared.sql"]!).slice(-1), ["export type Row = { doc: { price: string }[] };"]);
    assert.deepEqual(types(declared["kinds.sql"]!).slice(-1), ["export type Row = { doc: ([bigint] | { val: bigint | null; cost: string } | { ok: bigint })[] };"]);
    assert.deepEqual(types(declared["kindsDecimal.sql"]!).slice(-1), ["export type Row = { doc: ([string] | { cost: string })[] };"]);
    await closeSessions();
    const read = Object.fromEntries(await Promise.all(Object.entries(statements).map(async ([file, sql]) => [file, await built(root, file.replace(".sql", ""), sql)] as const)));
    for (const db of [own.sql, client]) {
      assert.deepEqual(((await on(db).run(read["wide.sql"]!)) as { doc: unknown }[]).map((row) => row.doc), [[{ val: 9007199254740993n }, { ok: 1n }], [{ ok: 2n }], [{ val: 2n }, { ok: 3n }]]);
      assert.deepEqual(((await on(db).run(read["money.sql"]!)) as { doc: unknown }[]).map((row) => row.doc), [
        [{ money: "1234567890123456.123456789012" }, { other: "2469135780246912.246913578024" }],
        [{ other: "30.000000000002" }],
        [{ money: "0.100000000000" }, { other: "0.200000000000" }],
      ]);
      assert.deepEqual(((await on(db).run(read["deep.sql"]!)) as { doc: unknown }[]).map((row) => row.doc), [
        [{ extra: { due: "1234567890123456.123456789012" } }, { extra: { recommended: "2469135780246912.246913578024" } }],
        [{ extra: { recommended: "30.000000000002" } }],
        [{ extra: { due: "0.100000000000" } }, { extra: { recommended: "0.200000000000" } }],
      ]);
      assert.deepEqual(((await on(db).run(read["shared.sql"]!)) as { doc: unknown }[]).map((row) => row.doc), [[{ price: "1234567890123456.123456789012" }, { price: "1" }], [{ price: "2" }], [{ price: "0.100000000000" }, { price: "3" }]]);
      assert.deepEqual(((await on(db).run(read["kinds.sql"]!)) as { doc: unknown }[]).map((row) => row.doc), [[{ val: 9007199254740993n, cost: "1234567890123456.123456789012" }, [1n], { ok: 1n }], [[2n], { ok: 2n }], [{ val: 2n, cost: "0.100000000000" }, [3n], { ok: 3n }]]);
      await assert.rejects(on(db).run(read["dimensions.sql"]!), /a Postgres array of more than one dimension/);
      assert.deepEqual(((await on(db).run(read["nests.sql"]!)) as { doc: unknown }[]).map((row) => row.doc), [[[[9007199254740993n]], [1n]], [[2n]], [[[2n]], [3n]]]);
      assert.deepEqual(((await on(db).run(read["kindsDecimal.sql"]!)) as { doc: unknown }[]).map((row) => row.doc), [
        [{ cost: "1234567890123456.123456789012" }, ["2469135780246912.246913578024"]],
        [["30.000000000002"]],
        [{ cost: "0.100000000000" }, ["0.200000000000"]],
      ]);
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a CASE or a coalesce of JSON the statement builds is typed as one of its values and comes back as the one it is, a numeric its exact digits and a bigint a BigInt, on every driver", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_json_choices", "create table amounts (id int primary key, cost numeric(30,12) not null, qty bigint, note text, doc jsonb); insert into amounts values (1, 1234567890123456.123456789012, 9007199254740993, 'a', '{\"n\": 1}'), (2, 15.000000000001, null, null, 'null'), (3, 0.100000000000, 2, 'c', null)");
  const root = project(own.url, "pg");
  const statements = {
    "shapes.sql": "select case when id % 2 = 1 then jsonb_build_object('id', id, 'note', note) else jsonb_build_array(id, cost) end as doc, case id when 1 then jsonb_build_object('a', id) when 2 then jsonb_agg(id) over () end as some, coalesce((select jsonb_build_object('next', b.id) from amounts b where b.id = a.id + 1), jsonb_build_object('last', true)) as next from amounts a order by id\n",
    "inside.sql": "select jsonb_agg(case when id < 3 then jsonb_build_object('cost', cost) else jsonb_build_object('kept', case when id > 2 then to_jsonb(a) - 'doc' - 'qty' else jsonb_build_array() end) end order by id) as docs from amounts a\n",
    "count.sql": "select case when id < 3 then jsonb_build_object('n', qty) else jsonb_build_object('note', note) end as doc from amounts where id = :id\n",
    // What a statement writes is typed as itself, but for a numeric, which is its digits as written.
    "tagged.sql": "select case when id = 1 then jsonb_build_object('kind', 'noted', 'note', note) else jsonb_build_object('kind', 'plain', 'cost', cost) end as doc, jsonb_build_object('n', 1, 'ok', true, 'fee', 1.50, 'half', 0.5::float8, 'size', case when id = 1 then 'small' else 'large' end) as fixed from amounts order by id\n",
    // A stored document beside a built one may be of any shape.
    "stored.sql": "select case when id = 1 then jsonb_build_object('n', id) else doc end as doc from amounts order by id\n",
  };
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const declared = await declarations(root, statements);
    assert.deepEqual(types(declared["shapes.sql"]!).slice(-1), ["export type Row = { doc: [number, string] | { id: number; note: string | null }; some: number[] | { a: number } | null; next: { next: number } | { last: true } };"]);
    assert.deepEqual(types(declared["inside.sql"]!).slice(-1), ["export type Row = { docs: ({ cost: string } | { kept: [] | { id: number; cost: string; note: string | null } })[] | null };"]);
    assert.deepEqual(types(declared["count.sql"]!).slice(-1), ["export type Row = { doc: { n: bigint | null } | { note: string | null } };"]);
    assert.deepEqual(types(declared["stored.sql"]!).slice(-1), ["export type Row = { doc: Json };"]);
    assert.deepEqual(types(declared["tagged.sql"]!).slice(-1), ['export type Row = { doc: { kind: "noted"; note: string | null } | { kind: "plain"; cost: string }; fixed: { n: 1; ok: true; fee: string; half: 0.5; size: "small" | "large" } };']);
    await closeSessions();
    const read = Object.fromEntries(await Promise.all(Object.entries(statements).map(async ([file, sql]) => [file, await built(root, file.replace(".sql", ""), sql)] as const)));
    for (const db of [own.sql, client]) {
      assert.deepEqual(((await on(db).run(read["shapes.sql"]!)) as object[]).map((row) => ({ ...row })), [
        { doc: { id: 1, note: "a" }, some: { a: 1 }, next: { next: 2 } },
        { doc: [2, "15.000000000001"], some: [1, 2, 3], next: { next: 3 } },
        { doc: { id: 3, note: "c" }, some: null, next: { last: true } },
      ]);
      assert.deepEqual({ ...((await on(db).run(read["inside.sql"]!)) as object) }, { docs: [{ cost: "1234567890123456.123456789012" }, { cost: "15.000000000001" }, { kept: { id: 3, cost: "0.100000000000", note: "c" } }] });
      assert.deepEqual({ ...((await on(db).run(read["count.sql"]!, { id: 1 })) as object) }, { doc: { n: 9007199254740993n } });
      assert.deepEqual({ ...((await on(db).run(read["count.sql"]!, { id: 3 })) as object) }, { doc: { note: "c" } });
      assert.deepEqual(((await on(db).run(read["stored.sql"]!)) as { doc: unknown }[]).map((row) => row.doc), [{ n: 1 }, null, null]);
      const fixed = (size: string) => ({ n: 1, ok: true, fee: "1.50", half: 0.5, size });
      assert.deepEqual(((await on(db).run(read["tagged.sql"]!)) as object[]).map((row) => ({ ...row })), [
        { doc: { kind: "noted", note: "a" }, fixed: fixed("small") },
        { doc: { kind: "plain", cost: "15.000000000001" }, fixed: fixed("large") },
        { doc: { kind: "plain", cost: "0.100000000000" }, fixed: fixed("large") },
      ]);
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a key a statement leaves out where its value is null is typed as optional and is no key of the row, and one that is there reads as in any JSON a statement builds, a numeric its exact digits and a bigint a BigInt, on every driver", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_json_optional", "create table amounts (id int primary key, cost numeric(30,12), qty bigint, ratio float8, note text); insert into amounts values (1, 1234567890123456.123456789012, 9007199254740993, 0.5, 'a'), (2, null, null, null, null), (3, 0.100000000000, 2, 1.25, null)");
  const root = project(own.url, "pg");
  const statements = {
    // Only the object's own keys, and those of every object at any depth.
    "absent.sql": "select json_object('id': id, 'cost': cost, 'note': note, 'in': json_build_object('note', note) absent on null) as doc from amounts order by id\n",
    "strip.sql": "select jsonb_strip_nulls(jsonb_build_object('id', id, 'cost', cost, 'in', jsonb_build_object('note', note), 'list', jsonb_build_array(note, jsonb_build_object('n', qty)))) as doc from amounts where id > 1 order by id\n",
    "count.sql": "select jsonb_strip_nulls(jsonb_build_object('qty', qty)) as doc from amounts where id = :id\n",
    "fill.sql": "select a.id, coalesce((select jsonb_strip_nulls(jsonb_agg(jsonb_build_object('id', b.id, 'note', b.note) order by b.id)) from amounts b where b.id < a.id), '[]') as before from amounts a order by a.id\n",
    // A decimal keeps its digits whatever the other object holds, and so does a number under its key.
    "apart.sql": "select case when id < 3 then json_object('cost': cost, 'note': note absent on null returning jsonb) else jsonb_build_object('kept', cost) end as doc from amounts order by id\n",
    "mixed.sql": "select case when id < 3 then json_object('n': cost absent on null) else json_object('n': ratio, 'cost': cost absent on null) end as doc from amounts order by id\n",
    "branches.sql": "select case when id = 1 then jsonb_build_object('amount', cost, 'fee', cost) else jsonb_build_object('amount', cost, 'fee', 0) end as doc from amounts where id <> 2 order by id\n",
    // Beside JSON of any type, whose numbers stay numbers, it is one, refused where a number can't hold it.
    "untyped.sql": "select case when id < 3 then jsonb_build_object('amount', cost) else jsonb_build_object('amount', qty::text::jsonb) end as doc from amounts where id = :id\n",
    // Documents with a kind of their own stay apart where only one may leave a key they share out.
    "tagged.sql": "select case when id < 3 then json_object('kind': 'noted', 'note': note absent on null returning jsonb) else jsonb_build_object('kind', 'plain', 'note', cost::text) end as doc from amounts order by id\n",
  };
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const declared = await declarations(root, statements);
    const row = (file: keyof typeof statements) => types(declared[file]!).at(-1);
    assert.equal(row("absent.sql"), "export type Row = { doc: { id: number; cost?: string; note?: string; in: { note: string | null } } };");
    assert.equal(row("strip.sql"), "export type Row = { doc: { id: number; cost?: string; in: { note?: string }; list: [string | null, { n?: bigint }] } };");
    assert.equal(row("count.sql"), "export type Row = { doc: { qty?: bigint } };");
    assert.equal(row("fill.sql"), 'export type Row = { id: Id<number, "public.amounts.id">; before: { id: number; note?: string }[] };');
    assert.equal(row("apart.sql"), "export type Row = { doc: { cost?: string; note?: string } | { kept: string | null } };");
    assert.equal(row("mixed.sql"), "export type Row = { doc: { n?: string } | { n?: string; cost?: string } };");
    assert.equal(row("branches.sql"), "export type Row = { doc: { amount: string | null; fee: string | null } | { amount: string | null; fee: string } };");
    assert.equal(row("untyped.sql"), 'export type Row = { doc: { amount: number | "NaN" | null } | { amount: Json } };');
    assert.equal(row("tagged.sql"), 'export type Row = { doc: { kind: "noted"; note?: string } | { kind: "plain"; note: string | null } };');
    await closeSessions();
    const read = Object.fromEntries(await Promise.all(Object.entries(statements).map(async ([file, sql]) => [file, await built(root, file.replace(".sql", ""), sql)] as const)));
    for (const db of [own.sql, client]) {
      const docs = async (file: keyof typeof statements) => ((await on(db).run(read[file]!)) as { doc: unknown }[]).map((r) => r.doc);
      assert.deepEqual(await docs("absent.sql"), [
        { id: 1, cost: "1234567890123456.123456789012", note: "a", in: { note: "a" } },
        { id: 2, in: { note: null } },
        { id: 3, cost: "0.100000000000", in: { note: null } },
      ]);
      assert.deepEqual(await docs("strip.sql"), [{ id: 2, in: {}, list: [null, {}] }, { id: 3, cost: "0.100000000000", in: {}, list: [null, { n: 2n }] }]);
      assert.deepEqual({ ...((await on(db).run(read["count.sql"]!, { id: 1 })) as object) }, { doc: { qty: 9007199254740993n } });
      assert.deepEqual({ ...((await on(db).run(read["count.sql"]!, { id: 2 })) as object) }, { doc: {} });
      assert.deepEqual({ ...((await on(db).run(read["count.sql"]!, { id: 3 })) as object) }, { doc: { qty: 2n } });
      assert.deepEqual(((await on(db).run(read["fill.sql"]!)) as object[]).map((r) => ({ ...r })), [{ id: 1, before: [] }, { id: 2, before: [{ id: 1, note: "a" }] }, { id: 3, before: [{ id: 1, note: "a" }, { id: 2 }] }]);
      assert.deepEqual(await docs("apart.sql"), [{ cost: "1234567890123456.123456789012", note: "a" }, {}, { kept: "0.100000000000" }]);
      assert.deepEqual(await docs("mixed.sql"), [{ n: "1234567890123456.123456789012" }, {}, { n: "1.25", cost: "0.100000000000" }]);
      assert.deepEqual(await docs("branches.sql"), [{ amount: "1234567890123456.123456789012", fee: "1234567890123456.123456789012" }, { amount: "0.100000000000", fee: "0" }]);
      await assert.rejects(async () => on(db).run(read["untyped.sql"]!, { id: 1 }), /Column "doc" holds, inside its JSON at \/amount, the number 1234567890123456\.123456789012, whose digits a JavaScript number wouldn't keep/);
      assert.deepEqual({ ...((await on(db).run(read["untyped.sql"]!, { id: 3 })) as object) }, { doc: { amount: 2 } });
      assert.deepEqual(await docs("tagged.sql"), [{ kind: "noted", note: "a" }, { kind: "noted" }, { kind: "plain", note: "0.100000000000" }]);
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a JSON parameter keeps the -0 `.run()` returns from JSON a statement builds, which `json` keeps as written, and the text a numeric holds for an infinity, and refuses a NaN, which JSON holds no number for, on every driver", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_json_back", "create table docs (id int primary key, j json not null, b jsonb not null)");
  const root = project(own.url, "pg");
  const build = `select json_build_object('z', '-0'::float8) as zero, json_build_object('nan', 'NaN'::float8, 'inf', 'Infinity'::numeric) as other\n`;
  const insert = "insert into docs (id, j, b) values (:id, :j, :b)\n";
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const [read, write] = [await built(root, "build", build), await built(root, "insert", insert)];
    let id = 0;
    for (const db of [own.sql, client]) {
      const { zero, other } = (await on(db).run(read)) as { zero: { z: number }; other: object };
      assert.ok(Object.is(zero.z, -0));
      assert.deepEqual(other, { nan: NaN, inf: "Infinity" });
      await on(db).run(write, { id: ++id, j: zero, b: zero });
      await on(db).run(write, { id: 100 + id, j: { inf: "Infinity" }, b: { inf: "Infinity" } });
      await assert.rejects(async () => on(db).run(write, { id: 9, j: other, b: zero }), /: Parameter "j" at \/nan is NaN, which JSON holds no number for: write null or a string in its place\.$/);
    }
    // json keeps the document as written; jsonb holds no -0.
    const stored = await own.sql.unsafe(`select j::text as j, b::text as b from docs where id < 100 order by id`);
    assert.deepEqual(stored.map((row: object) => ({ ...row })), [1, 2].map(() => ({ j: `{"z":-0}`, b: `{"z": 0}` })));
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a JSON parameter keeps -0, which MySQL's JSON reads from -0e0, and refuses NaN and the infinities, which MySQL holds none of, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json_zero", "create table docs (id int primary key, j json not null)");
  const root = project(own.url, "mysql2");
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  try {
    const write = await built(root, "insert", "insert into docs (id, j) values (:id, :j)\n");
    const read = await built(root, "read", "select j from docs where id = :id\n");
    let id = 0;
    for (const db of [own.db, mariadb]) {
      await on(db).run(write, { id: ++id, j: { z: -0, n: [-0, 1.5] } });
      const { j } = (await on(db).run(read, { id })) as { j: { z: number; n: number[] } };
      assert.ok(Object.is(j.z, -0) && Object.is(j.n[0], -0), JSON.stringify(j));
      await assert.rejects(async () => on(db).run(write, { id: 9, j: { n: NaN } }), /: Parameter "j" at \/n is NaN, which MySQL holds no value for: write null or a string in its place\.$/);
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a typed JSON parameter's integer takes a BigInt, written exactly, and JSON the statement builds gives one back, on every driver", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_json_integers", "create table rounds (id int primary key, amount bigint not null)");
  const root = project(own.url, "pg");
  const insert = `insert into rounds (id, amount)
select r.id, r.amount from jsonb_to_recordset(:rounds::jsonb('{
  "type": "array",
  "items": { "type": "object", "properties": { "id": { "type": "integer" }, "amount": { "type": "integer" } }, "required": ["id", "amount"] }
}')) as r(id int, amount bigint)
returning id, amount\n`;
  const nested = `select json_agg(json_build_object('id', id, 'amount', amount) order by id) as rounds, jsonb_build_object('total', sum(amount)::bigint, 'n', count(*)) as summary from rounds where id <= :upto::int\n`;
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const declared = await declarations(root, { "insert.sql": insert, "nested.sql": nested });
    assert.ok(types(declared["insert.sql"]!).includes("export type Params = { rounds: { id: number | bigint; amount: number | bigint }[] };"));
    assert.deepEqual(types(declared["nested.sql"]!).slice(-1), ["export type Row = { rounds: { id: number; amount: bigint }[] | null; summary: { total: bigint | null; n: bigint } };"]);
    await closeSessions();
    const write = await built(root, "insert", insert);
    const read = await built(root, "nested", nested);
    for (const [i, db] of [own.sql, client].entries()) {
      const id = i * 10;
      assert.deepEqual(((await on(db).run(write, { rounds: [{ id: id + 1, amount: 5 }, { id: id + 2, amount: 9007199254740993n }] })) as object[]).map((r) => ({ ...r })), [{ id: id + 1, amount: 5n }, { id: id + 2, amount: 9007199254740993n }]);
      await assert.rejects(async () => on(db).run(write, { rounds: [{ id: id + 3, amount: 9007199254740995 }] }), /Parameter "rounds" at \/0\/amount must be integer, and 9007199254740996 is past 2\^53 - 1/);
    }
    for (const db of [own.sql, client]) {
      assert.deepEqual({ ...((await on(db).run(read, { upto: 1 })) as object) }, { rounds: [{ id: 1, amount: 5n }], summary: { total: 5n, n: 1n } });
      assert.deepEqual({ ...((await on(db).run(read, { upto: 2 })) as object) }, { rounds: [{ id: 1, amount: 5n }, { id: 2, amount: 9007199254740993n }], summary: { total: 9007199254740998n, n: 2n } });
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a typed JSON parameter's integer takes a BigInt, written exactly, and JSON the statement builds gives one back, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json_integers", "create table rounds (id int primary key, amount bigint not null)");
  const root = project(own.url, "mysql2");
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const insert = `insert into rounds (id, amount)
select r.id, r.amount from json_table(:rounds::json('{
  "type": "array",
  "items": { "type": "object", "properties": { "id": { "type": "integer" }, "amount": { "type": "integer" } }, "required": ["id", "amount"] }
}'), '$[*]' columns (id int path '$.id', amount bigint path '$.amount')) as r\n`;
  const nested = `select (select json_arrayagg(json_object('id', id, 'amount', amount)) from rounds where id <= :upto) as rounds\n`;
  try {
    const write = await built(root, "insert", insert);
    const read = await built(root, "nested", nested);
    for (const [i, db] of [own.db, mariadb].entries()) {
      const id = i * 10;
      await on(db).run(write, { rounds: [{ id: id + 1, amount: 5 }, { id: id + 2, amount: 9007199254740993n }] });
      await assert.rejects(async () => on(db).run(write, { rounds: [{ id: id + 3, amount: 9007199254740995 }] }), /Parameter "rounds" at \/0\/amount must be integer, and 9007199254740996 is past 2\^53 - 1/);
      await assert.rejects(async () => on(db).run(write, { rounds: [{ id: id + 3, amount: 2n ** 64n }] }), /the BigInt 18446744073709551616, which MySQL reads from JSON as a float/);
    }
    assert.deepEqual(await own.rows("select id, cast(amount as char) as amount from rounds order by id"), [{ id: 1, amount: "5" }, { id: 2, amount: "9007199254740993" }, { id: 11, amount: "5" }, { id: 12, amount: "9007199254740993" }]);
    for (const db of [own.db, mariadb]) {
      assert.deepEqual({ ...((await on(db).run(read, { upto: 1 })) as object) }, { rounds: [{ id: 1, amount: 5n }] });
      assert.deepEqual({ ...((await on(db).run(read, { upto: 2 })) as object) }, { rounds: [{ id: 1, amount: 5n }, { id: 2, amount: 9007199254740993n }] });
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a DECIMAL inside JSON is its exact digits, a string, as a DECIMAL column is, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json_decimals", "create table prices (id int primary key, amount decimal(30,20) not null, total decimal(10,2)); insert into prices values (1, 1.23456789012345678901, 12.5), (2, 0, null)");
  const root = project(own.url, "mysql2");
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const doc = `select id, json_object('amount', amount, 'total', total) as doc, (select json_arrayagg(amount) from prices) as amounts from prices order by id\n`;
  // Beside a column the server doesn't prepare outside its statement, and over a window the statement names.
  const beside = `select id as i, json_object('n', count(*)) as o, json_object('amount', amount) as doc from prices where id = 1 group by i\n`;
  const grouped = `select id as i, json_object('amount', amount, 'top', max(total), 'n', count(*)) as doc from prices where id = 1 group by 1, amount\n`;
  const window = `select json_object('amount', amount, 'total', sum(amount) over w) as doc from prices where id = 1 window w as (order by id)\n`;
  try {
    const declared = await declarations(root, { "doc.sql": doc });
    assert.deepEqual(types(declared["doc.sql"]!).slice(-1), ['export type Row = { id: Id<number, "prices.id">; doc: { amount: string; total: string | null }; amounts: string[] | null };']);
    await closeSessions();
    const read = await built(root, "doc", doc);
    const amounts = ["1.23456789012345678901", "0.00000000000000000000"];
    const expected = [
      { id: 1, doc: { amount: "1.23456789012345678901", total: "12.50" }, amounts },
      { id: 2, doc: { amount: "0.00000000000000000000", total: null }, amounts },
    ];
    const alone = await built(root, "beside", beside);
    const windowed = await built(root, "window", window);
    const mixed = await built(root, "grouped", grouped);
    for (const db of [own.db, mariadb]) {
      assert.deepEqual(((await on(db).run(read)) as object[]).map((row) => ({ ...row })), expected);
      assert.deepEqual(((await on(db).run(alone)) as { doc: unknown }).doc, { amount: "1.23456789012345678901" });
      assert.deepEqual(((await on(db).run(mixed)) as { doc: unknown }).doc, { amount: "1.23456789012345678901", top: "12.50", n: 1n });
      assert.deepEqual(((await on(db).run(windowed)) as { doc: unknown }).doc, { amount: "1.23456789012345678901", total: "1.23456789012345678901" });
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: an object aggregate's values are typed as its value is, under any key, a numeric's exact digits among them, on every driver", { skip: pgLive }, async () => {
  const setup = `create table amounts (id int primary key, bucket text not null, tag text not null, cost numeric(30,12) not null, qty bigint, note text, ok boolean);
    insert into amounts values (1, 'busy', 'alpha', 1234567890123456.123456789012, 9007199254740993, 'warm', true), (2, 'busy', 'beta', 15.000000000001, null, null, false),
      (3, 'small', '__proto__', 3.15, 3, 'fine', null), (4, 'small', '36/a~7', 1.225, 9, 'steady', true)`;
  const own = await postgresDatabase("reylo_json_object_aggregates", setup);
  const root = project(own.url, "pg");
  const totals = `select bucket, jsonb_object_agg(tag, cost) as totals, json_object_agg(tag, jsonb_build_object('note', note, 'paid', ok)) as notes from amounts group by bucket order by bucket\n`;
  const fallback = `select coalesce(jsonb_object_agg(tag, cost), '{}') as totals from amounts where id > :above::int\n`;
  const quantities = `select jsonb_object_agg(tag, qty) as quantities from amounts where id > :above::int\n`;
  const standard = `select json_objectagg(tag : cost) as costs, json_objectagg(tag : note absent on null returning jsonb) as notes,
    jsonb_object_agg_unique_strict(tag, note) as present from amounts where id <= 2\n`;
  // Whether or not a NULL item drops out, the edited rows and their total keep their digits.
  const edits = `select jsonb_build_object(
    'by_tag', jsonb_object_agg(tag, jsonb_build_array(to_jsonb(a) - 'qty')),
    'short', json_object_agg(tag, json_array(to_jsonb(a) - 'qty', a.note absent on null)),
    'present', json_object_agg(tag, json_array(to_jsonb(a) - 'qty' absent on null)),
    'total', jsonb_build_object('cost', sum(a.cost)) - 'qty'
  ) as doc from amounts a where id in (1, 2)\n`;
  const repeated = `select jsonb_build_object('cost', sum(cost), 'by_tag', jsonb_object_agg(tag, jsonb_build_object('n', 1, 'n', 2))) - 'unused' as doc from amounts where id = 1\n`;
  const mixed = `select json_object_agg(tag, json_array(jsonb_build_object('v', id::bigint) - 'x',
    case when note is not null then jsonb_build_object('v', 1e16::float8) end absent on null)) as doc from amounts where id = 1\n`;
  const otherKeys = `select json_array(jsonb_object_agg(tag, qty), case when bool_or(ok) then jsonb_build_object('n', 1e16::float8) end absent on null) as doc from amounts where id = 1\n`;
  const otherItems = `select json_array(array[1::bigint, qty], case when note is not null then jsonb_build_array(1e16::float8) end absent on null) as doc from amounts where id = 1\n`;
  const nested = `select json_array(
    json_array(jsonb_object_agg(tag, qty), case when bool_or(ok) then jsonb_build_object('n', 1) end absent on null),
    case when bool_or(ok) then json_array(jsonb_object_agg(tag, qty) absent on null) end absent on null
  ) as doc from amounts where id = 1\n`;
  const containers = `select json_array(
    jsonb_build_object('v', jsonb_object_agg(tag, id::bigint)) - 'x',
    case when bool_or(ok) then jsonb_build_object('v', jsonb_build_array(1e16::float8)) end absent on null
  ) as doc from amounts where id = 1\n`;
  const dimensions = `select json_array(
    jsonb_build_object('v', array[id::bigint]) - 'x',
    case when note is not null then jsonb_build_object('v', jsonb_build_array(jsonb_build_array(tag))) end absent on null
  ) as doc from amounts where id = 1\n`;
  const invalid = dimensions.replace("array[id::bigint]", "'{{9007199254740993}}'::bigint[]").replace("id = 1", "id = 2");
  const deep = `select json_array(
    json_array(array[qty], case when ok then jsonb_build_array(jsonb_build_array(tag)) end absent on null),
    case when ok then json_array(array[qty], note absent on null) end absent on null
  ) as doc from amounts where id = 1\n`;
  // Nine JSON columns, the last of which keeps its type whatever the ones before it take.
  const wide = `select ${Array.from({ length: 7 }, (_, i) => `(select jsonb_agg(w.cost) from amounts w where w.id > ${i}) as w${i}`).join(", ")}, (select jsonb_object_agg(k.tag, k.cost) from amounts k) as by_tag, jsonb_build_object('cost', a.cost) as doc from amounts a where a.id = 1\n`;
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const declared = await declarations(root, { "totals.sql": totals, "fallback.sql": fallback, "quantities.sql": quantities });
    assert.deepEqual(types(declared["totals.sql"]!).slice(-1), ["export type Row = { bucket: string; totals: { [key: string]: string }; notes: { [key: string]: { note: string | null; paid: boolean | null } } };"]);
    assert.deepEqual(types(declared["fallback.sql"]!).slice(-1), ["export type Row = { totals: { [key: string]: string } };"]);
    assert.deepEqual(types(declared["quantities.sql"]!).slice(-1), ["export type Row = { quantities: { [key: string]: bigint | null } | null };"]);
    await closeSessions();
    const byBucket = await built(root, "totals", totals);
    const guarded = await built(root, "fallback", fallback);
    const counted = await built(root, "quantities", quantities);
    const standardMaps = await built(root, "standard", standard);
    const standardInts = await built(root, "standard_ints", quantities.replace("jsonb_object_agg(tag, qty)", "json_objectagg(tag : qty)"));
    const edited = await built(root, "edits", edits);
    const withRepeat = await built(root, "repeated", repeated);
    const withFloat = await built(root, "mixed", mixed);
    const withMap = await built(root, "other_keys", otherKeys);
    const withList = await built(root, "other_items", otherItems);
    const withNested = await built(root, "nested", nested);
    const withContainers = await built(root, "containers", containers);
    const withDimensions = await built(root, "dimensions", dimensions);
    const invalidArray = await built(root, "invalid", invalid);
    const deepArray = await built(root, "deep", deep);
    const widest = await built(root, "wide", wide);
    for (const db of [own.sql, client]) {
      const cost = "1234567890123456.123456789012";
      const alpha = { id: 1, bucket: "busy", tag: "alpha", cost, note: "warm", ok: true };
      const beta = { id: 2, bucket: "busy", tag: "beta", cost: "15.000000000001", note: null, ok: false };
      assert.deepEqual({ ...((await on(db).run(standardMaps)) as object) }, { costs: { alpha: cost, beta: beta.cost }, notes: { alpha: "warm" }, present: { alpha: "warm" } });
      assert.equal((await on(db).run(standardInts, { above: 0 }) as { quantities: Record<string, bigint> }).quantities.alpha, 9007199254740993n);
      const { doc } = await on(db).run(edited) as { doc: { by_tag: object; short: object; present: object; total: object } };
      assert.deepEqual(doc.by_tag, { alpha: [alpha], beta: [beta] });
      assert.deepEqual(doc.short, { alpha: [alpha, "warm"], beta: [beta] });
      assert.deepEqual(doc.present, { alpha: [alpha], beta: [beta] });
      assert.deepEqual(doc.total, { cost: "1234567890123471.123456789013" });
      assert.deepEqual({ ...((await on(db).run(withRepeat)) as object) }, { doc: { cost, by_tag: { alpha: { n: 2 } } } });
      // A whole float where a bigint may stand too may be one JSON.parse rounded.
      await assert.rejects(async () => on(db).run(withFloat), /at \/alpha\/1\/v, the integer 10000000000000000/);
      await assert.rejects(async () => on(db).run(withMap), /at \/1\/n, the integer 10000000000000000/);
      await assert.rejects(async () => on(db).run(withList), /at \/1\/0, the integer 10000000000000000/);
      assert.deepEqual({ ...((await on(db).run(withNested)) as object) }, { doc: [[{ alpha: 9007199254740993n }, { n: 1n }], [{ alpha: 9007199254740993n }]] });
      assert.deepEqual({ ...((await on(db).run(withContainers)) as object) }, { doc: [{ v: { alpha: 1n } }, { v: [1e16] }] });
      assert.deepEqual({ ...((await on(db).run(withDimensions)) as object) }, { doc: [{ v: [1n] }, { v: [["alpha"]] }] });
      await assert.rejects(async () => on(db).run(invalidArray), /a Postgres array of more than one dimension/);
      assert.deepEqual({ ...((await on(db).run(deepArray)) as object) }, { doc: [[[9007199254740993n], [["alpha"]]], [[9007199254740993n], "warm"]] });
      const rows = ((await on(db).run(byBucket)) as object[]).map((row) => ({ ...row }));
      assert.deepEqual(rows, [
        { bucket: "busy", totals: { alpha: "1234567890123456.123456789012", beta: "15.000000000001" }, notes: { alpha: { note: "warm", paid: true }, beta: { note: null, paid: false } } },
        { bucket: "small", totals: { ["__proto__"]: "3.150000000000", "36/a~7": "1.225000000000" }, notes: { ["__proto__"]: { note: "fine", paid: null }, "36/a~7": { note: "steady", paid: true } } },
      ]);
      // A key named `__proto__` is a key like any other, never the object's prototype.
      assert.ok(Object.hasOwn((rows[1] as { totals: object }).totals, "__proto__"));
      assert.deepEqual({ ...((await on(db).run(guarded, { above: 10 })) as object) }, { totals: {} });
      assert.deepEqual({ ...((await on(db).run(guarded, { above: 3 })) as object) }, { totals: { "36/a~7": "1.225000000000" } });
      assert.deepEqual({ ...((await on(db).run(counted, { above: 2 })) as object) }, { quantities: { ["__proto__"]: 3n, "36/a~7": 9n } });
      assert.deepEqual({ ...((await on(db).run(counted, { above: 10 })) as object) }, { quantities: null });
      assert.deepEqual(([await on(db).run(widest)].flat()[0] as { doc: object }).doc, { cost: "1234567890123456.123456789012" });
      assert.deepEqual({ ...((await on(db).run(counted, { above: 0 })) as object) }, { quantities: { alpha: 9007199254740993n, beta: null, ["__proto__"]: 3n, "36/a~7": 9n } });
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: JSON_ARRAYAGG, JSON_ARRAY(SELECT …) and the strict JSON aggregates type their items, leaving NULLs out, a numeric's exact digits among them, on every driver", { skip: pgLive }, async () => {
  const setup = `create table amounts (id int primary key, bucket text not null, tag text not null, cost numeric(30,12) not null, qty bigint, note text, ok boolean);
    insert into amounts values (1, 'busy', 'alpha', 1234567890123456.123456789012, 9007199254740993, 'warm', true), (2, 'busy', 'beta', 15.000000000001, null, null, false),
      (3, 'small', '__proto__', 3.15, 3, 'fine', null), (4, 'small', '36/a~7', 1.225, 9, 'steady', true), (5, 'quiet', 'gamma', 7, null, null, null)`;
  const own = await postgresDatabase("reylo_json_array_aggregates", setup);
  const emptyArray = Number((await own.sql.unsafe("show server_version_num"))[0]!.server_version_num) >= 190000;
  const root = project(own.url, "pg");
  const grouped = `select bucket, json_arrayagg(cost order by id) as costs, jsonb_agg_strict(note order by id) as notes, json_agg_strict(jsonb_build_object('tag', tag, 'paid', ok) order by id) as rows from amounts group by bucket order by bucket\n`;
  const listed = `select json_array(select cost from amounts where id > :above::int order by id) as costs\n`;
  const quantities = `select json_arrayagg(qty order by id) as quantities from amounts where id > :above::int\n`;
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    const declared = await declarations(root, { "grouped.sql": grouped, "listed.sql": listed, "quantities.sql": quantities });
    assert.deepEqual(types(declared["grouped.sql"]!).slice(-1), ["export type Row = { bucket: string; costs: string[]; notes: string[]; rows: { tag: string; paid: boolean | null }[] };"]);
    assert.deepEqual(types(declared["listed.sql"]!).slice(-1), [emptyArray ? "export type Row = { costs: string[] };" : "export type Row = { costs: string[] | null };"]);
    assert.deepEqual(types(declared["quantities.sql"]!).slice(-1), ["export type Row = { quantities: bigint[] | null };"]);
    await closeSessions();
    const byBucket = await built(root, "grouped", grouped);
    const list = await built(root, "listed", listed);
    const counted = await built(root, "quantities", quantities);
    const strict = await built(root, "strict", "select jsonb_agg_strict(note order by id) as notes from amounts where id > :above::int\n");
    const wrapped = await built(root, "wrapped", "select json_object('costs': jsonb_agg(cost order by id)) as doc from amounts where id <= :last::int\n");
    const padded = await built(root, "padded", "select json_array(select json_build_object('n', unnest(array[4, 5]), 'cost', 2.50::numeric) order by unnest(array[3, 2, 1])) as docs\n");
    const keyed = await built(root, "keyed", "select json_array(select unnest(array[tag, bucket])) as items from amounts where id = :id::int\n");
    for (const db of [own.sql, client]) {
      assert.deepEqual(((await on(db).run(byBucket)) as object[]).map((row) => ({ ...row })), [
        { bucket: "busy", costs: ["1234567890123456.123456789012", "15.000000000001"], notes: ["warm"], rows: [{ tag: "alpha", paid: true }, { tag: "beta", paid: false }] },
        // A group of NULLs alone is an empty array, never NULL.
        { bucket: "quiet", costs: ["7.000000000000"], notes: [], rows: [{ tag: "gamma", paid: null }] },
        { bucket: "small", costs: ["3.150000000000", "1.225000000000"], notes: ["fine", "steady"], rows: [{ tag: "__proto__", paid: null }, { tag: "36/a~7", paid: true }] },
      ]);
      assert.deepEqual({ ...((await on(db).run(list, { above: 2 })) as object) }, { costs: ["3.150000000000", "1.225000000000", "7.000000000000"] });
      // Postgres 19 coalesces JSON_ARRAY over an empty query to [].
      assert.deepEqual({ ...((await on(db).run(list, { above: 10 })) as object) }, { costs: emptyArray ? [] : null });
      assert.deepEqual({ ...((await on(db).run(counted, { above: 1 })) as object) }, { quantities: [3n, 9n] });
      assert.deepEqual({ ...((await on(db).run(counted, { above: 10 })) as object) }, { quantities: null });
      assert.deepEqual({ ...((await on(db).run(strict, { above: 1 })) as object) }, { notes: ["fine", "steady"] });
      assert.deepEqual({ ...((await on(db).run(strict, { above: 10 })) as object) }, { notes: null });
      assert.deepEqual({ ...((await on(db).run(wrapped, { last: 1 })) as object) }, { doc: { costs: ["1234567890123456.123456789012"] } });
      assert.deepEqual({ ...((await on(db).run(wrapped, { last: 0 })) as object) }, { doc: { costs: null } });
      assert.deepEqual({ ...((await on(db).run(padded)) as object) }, { docs: [{ n: null, cost: "2.50" }, { n: 5, cost: "2.50" }, { n: 4, cost: "2.50" }] });
      assert.deepEqual({ ...((await on(db).run(keyed, { id: 1 })) as object) }, { items: ["alpha", "busy"] });
      assert.equal(await on(db).run(keyed, { id: 10 }), null);
      assert.deepEqual({ ...((await on(db).run(counted, { above: 0 })) as object) }, { quantities: [9007199254740993n, 3n, 9n] });
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: an object aggregate's values are typed as its value is, under any key, a DECIMAL's exact digits among them, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const setup = `create table amounts (id int primary key, bucket varchar(20) not null, tag varchar(30) not null, cost decimal(30,12) not null, qty bigint, note varchar(30), ok boolean);
    insert into amounts values (1, 'busy', 'alpha', 1234567890123456.123456789012, 9007199254740993, 'warm', true), (2, 'busy', 'beta', 15.000000000001, null, null, false),
      (3, 'small', '__proto__', 3.15, 3, 'fine', null), (4, 'small', '36/a~7', 1.225, 9, 'steady', true)`;
  const own = await mysqlDatabase("reylo_json_object_aggregates", setup);
  const root = project(own.url, "mysql2");
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const totals = `select bucket, json_objectagg(tag, cost) as totals, json_objectagg(tag, json_object('note', note, 'paid', ok)) as notes from amounts group by bucket order by bucket\n`;
  const fallback = `select coalesce(json_objectagg(tag, cost), json_object()) as totals from amounts where id > :above\n`;
  const quantities = `select json_objectagg(tag, qty) as quantities from amounts where id > :above\n`;
  const wide = `select ${Array.from({ length: 7 }, (_, i) => `(select json_arrayagg(w.cost) from amounts w where w.id > ${i}) as w${i}`).join(", ")}, (select json_objectagg(k.tag, k.cost) from amounts k) as by_tag, json_object('cost', a.cost) as doc from amounts a where a.id = 1\n`;
  try {
    const declared = await declarations(root, { "totals.sql": totals, "fallback.sql": fallback, "quantities.sql": quantities });
    assert.deepEqual(types(declared["totals.sql"]!).slice(-1), ["export type Row = { bucket: string; totals: { [key: string]: string }; notes: { [key: string]: { note: string | null; paid: boolean | null } } };"]);
    assert.deepEqual(types(declared["fallback.sql"]!).slice(-1), ["export type Row = { totals: { [key: string]: string } };"]);
    assert.deepEqual(types(declared["quantities.sql"]!).slice(-1), ["export type Row = { quantities: { [key: string]: bigint | null } | null };"]);
    await closeSessions();
    const byBucket = await built(root, "totals", totals);
    const guarded = await built(root, "fallback", fallback);
    const counted = await built(root, "quantities", quantities);
    const widest = await built(root, "wide", wide);
    for (const db of [own.db, mariadb]) {
      const rows = ((await on(db).run(byBucket)) as object[]).map((row) => ({ ...row }));
      assert.deepEqual(rows, [
        { bucket: "busy", totals: { alpha: "1234567890123456.123456789012", beta: "15.000000000001" }, notes: { alpha: { note: "warm", paid: true }, beta: { note: null, paid: false } } },
        { bucket: "small", totals: { ["__proto__"]: "3.150000000000", "36/a~7": "1.225000000000" }, notes: { ["__proto__"]: { note: "fine", paid: null }, "36/a~7": { note: "steady", paid: true } } },
      ]);
      assert.ok(Object.hasOwn((rows[1] as { totals: object }).totals, "__proto__"));
      assert.deepEqual({ ...((await on(db).run(guarded, { above: 10 })) as object) }, { totals: {} });
      assert.deepEqual({ ...((await on(db).run(guarded, { above: 3 })) as object) }, { totals: { "36/a~7": "1.225000000000" } });
      assert.deepEqual({ ...((await on(db).run(counted, { above: 2 })) as object) }, { quantities: { ["__proto__"]: 3n, "36/a~7": 9n } });
      assert.deepEqual({ ...((await on(db).run(counted, { above: 10 })) as object) }, { quantities: null });
      assert.deepEqual(([await on(db).run(widest)].flat()[0] as { doc: object }).doc, { cost: "1234567890123456.123456789012" });
      assert.deepEqual({ ...((await on(db).run(counted, { above: 0 })) as object) }, { quantities: { alpha: 9007199254740993n, beta: null, ["__proto__"]: 3n, "36/a~7": 9n } });
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: json_array is a tuple of its values, each as inside json_object: a DECIMAL its exact digits and a BIGINT a BigInt, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json_tuples", "create table entries (id int primary key, tag varchar(20) not null, price decimal(30,12) not null, quantity bigint); insert into entries values (1, 'bravo', 1234567890123456.123456789012, 9007199254740993), (2, 'delta', -100.000000000001, null), (3, 'echo', 12.34, 7)");
  const root = project(own.url, "mysql2");
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const docs = `select json_array(id, tag, price) as doc, json_object('pair', json_array(id = 1, price)) as nested, json_array() as none from entries order by id\n`;
  const lists = `select json_arrayagg(json_array(tag, price)) as list from entries where id > 1\n`;
  const counts = `select json_array(quantity) as doc from entries where id = :id\n`;
  // A tuple costs no other document its types: beside a value no probe can prepare alone, and beside many other documents.
  const beside = `select price as p, json_array(count(*)) as pair, json_object('price', price) as doc from entries where id = 1 group by p\n`;
  const many = `select ${Array.from({ length: 7 }, (_, i) => `(select json_object('tag', e${i}.tag) from entries e${i} where e${i}.id = 1 limit 1) as s${i}`).join(", ")}, json_array((select f.price from entries f where f.id = 1 limit 1)) as pair, json_object('price', price) as doc from entries where id = 1\n`;
  try {
    const declared = await declarations(root, { "docs.sql": docs, "lists.sql": lists, "counts.sql": counts });
    assert.deepEqual(types(declared["docs.sql"]!).slice(-1), ["export type Row = { doc: [number, string, string]; nested: { pair: [boolean, string] }; none: [] };"]);
    assert.deepEqual(types(declared["lists.sql"]!).slice(-1), ["export type Row = { list: [string, string][] | null };"]);
    assert.deepEqual(types(declared["counts.sql"]!).slice(-1), ["export type Row = { doc: [bigint | null] };"]);
    await closeSessions();
    const read = await built(root, "docs", docs);
    const list = await built(root, "lists", lists);
    const count = await built(root, "counts", counts);
    const siblings = [await built(root, "beside", beside), await built(root, "many", many)];
    for (const db of [own.db, mariadb]) {
      assert.deepEqual(((await on(db).run(read)) as object[]).map((row) => ({ ...row })), [
        { doc: [1, "bravo", "1234567890123456.123456789012"], nested: { pair: [true, "1234567890123456.123456789012"] }, none: [] },
        { doc: [2, "delta", "-100.000000000001"], nested: { pair: [false, "-100.000000000001"] }, none: [] },
        { doc: [3, "echo", "12.340000000000"], nested: { pair: [false, "12.340000000000"] }, none: [] },
      ]);
      // json_arrayagg's order is the server's.
      const { list: items } = (await on(db).run(list)) as { list: [string, string][] };
      assert.deepEqual(items.toSorted(([a], [b]) => a.localeCompare(b)), [["delta", "-100.000000000001"], ["echo", "12.340000000000"]]);
      assert.deepEqual({ ...((await on(db).run(count, { id: 1 })) as object) }, { doc: [9007199254740993n] });
      assert.deepEqual({ ...((await on(db).run(count, { id: 2 })) as object) }, { doc: [null] });
      assert.deepEqual({ ...((await on(db).run(count, { id: 3 })) as object) }, { doc: [7n] });
      for (const sibling of siblings) assert.deepEqual(((await on(db).run(sibling)) as { doc: unknown }).doc, { price: "1234567890123456.123456789012" });
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a CASE, an IF or a coalesce of JSON the statement builds is one of its values, each as alone: a DECIMAL and any number beside it its exact digits, a BIGINT a BigInt, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json_choices", "create table charges (doc json not null, check (json_schema_valid('{\"type\":\"object\",\"properties\":{\"q\":{\"enum\":[1.602176634e-19,1.00000762939453125]}},\"required\":[\"q\"],\"additionalProperties\":false}', doc))); create table entries (id int primary key, tag varchar(20) not null, price decimal(30,12) not null, quantity bigint, code enum('paid','new')); insert into entries values (1, 'bravo', 1234567890123456.123456789012, 9007199254740993, 'new'), (2, 'delta', -100.000000000001, null, null), (3, 'echo', 12.34, 7, 'paid')");
  const root = project(own.url, "mysql2");
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const shapes = `select case when id % 2 = 0 then json_object('id', id, 'ok', id > 2) else json_object('tag', tag, 'code', code) end as doc, coalesce((select json_object('v', b.id) from entries b where b.id = e.id + 1), json_object('missing', e.id)) as next from entries e order by id\n`;
  // A DECIMAL is its digits, and so is a number another value holds under its key.
  const costs = `select if(id > 1, json_object('tag', tag, 'cost', price), json_object('id', id, 'cost', price)) as doc, if(id = 1, json_object('cost', price), json_object('cost', id)) as mixed from entries order by id\n`;
  const counts = `select if(id < 3, json_object('n', quantity), json_object('tag', tag)) as doc from entries where id = :id\n`;
  // What a statement writes is typed as itself, a whole number the BIGINT MySQL makes of one, but for a DECIMAL, which is its digits as written.
  const tagged = `select if(code = 'paid', json_object('kind', 'paid', 'tag', tag), json_object('kind', 'open', 'n', 0)) as doc, json_object('n', 1, 'ok', true, 'fee', 1.50, 'half', 5e-1, 'size', case when id = 1 then 'small' else 'large' end) as fixed from entries order by id\n`;
  // A branch of text makes the whole text, which a document holds as a string.
  const strings = `select json_object('child', if(id < 2, json_object('x', id), '{}')) as doc from entries order by id\n`;
  try {
    const declared = await declarations(root, { "shapes.sql": shapes, "costs.sql": costs, "counts.sql": counts, "strings.sql": strings, "tagged.sql": tagged, "charges.sql": "select doc from charges\n" });
    // A number a CHECK lists is the double nearest it, written as JavaScript writes it.
    assert.deepEqual(types(declared["charges.sql"]!).slice(-1), ["export type Row = { doc: { q: 1.602176634e-19 | 1.0000076293945312 } };"]);
    assert.deepEqual(types(declared["shapes.sql"]!).slice(-1), ['export type Row = { doc: { id: number; ok: boolean } | { tag: string; code: "paid" | "new" | null }; next: { v: number } | { missing: number } };']);
    assert.deepEqual(types(declared["costs.sql"]!).slice(-1), ["export type Row = { doc: { tag: string; cost: string } | { id: number; cost: string }; mixed: { cost: string } };"]);
    assert.deepEqual(types(declared["counts.sql"]!).slice(-1), ["export type Row = { doc: { n: bigint | null } | { tag: string } };"]);
    assert.deepEqual(types(declared["strings.sql"]!).slice(-1), ["export type Row = { doc: { child: string | null } };"]);
    assert.deepEqual(types(declared["tagged.sql"]!).slice(-1), ['export type Row = { doc: { kind: "paid"; tag: string } | { kind: "open"; n: 0n }; fixed: { n: 1n; ok: true; fee: string; half: 0.5; size: "small" | "large" } };']);
    await closeSessions();
    const shaped = await built(root, "shapes", shapes);
    const cost = await built(root, "costs", costs);
    const count = await built(root, "counts", counts);
    const string = await built(root, "strings", strings);
    const tag = await built(root, "tagged", tagged);
    for (const db of [own.db, mariadb]) {
      assert.deepEqual(((await on(db).run(shaped)) as object[]).map((row) => ({ ...row })), [
        { doc: { tag: "bravo", code: "new" }, next: { v: 2 } },
        { doc: { id: 2, ok: false }, next: { v: 3 } },
        { doc: { tag: "echo", code: "paid" }, next: { missing: 3 } },
      ]);
      const rows = ((await on(db).run(cost)) as { doc: unknown; mixed: { cost: unknown } }[]).map((row) => ({ ...row }));
      assert.deepEqual(rows.map((row) => row.doc), [{ id: 1, cost: "1234567890123456.123456789012" }, { tag: "delta", cost: "-100.000000000001" }, { tag: "echo", cost: "12.340000000000" }]);
      assert.deepEqual(rows.map((row) => row.mixed.cost), ["1234567890123456.123456789012", "2", "3"]);
      assert.deepEqual({ ...((await on(db).run(count, { id: 1 })) as object) }, { doc: { n: 9007199254740993n } });
      assert.deepEqual({ ...((await on(db).run(count, { id: 2 })) as object) }, { doc: { n: null } });
      assert.deepEqual({ ...((await on(db).run(count, { id: 3 })) as object) }, { doc: { tag: "echo" } });
      assert.deepEqual(((await on(db).run(string)) as { doc: unknown }[]).map((row) => row.doc), [{ child: '{"x": 1}' }, { child: "{}" }, { child: "{}" }]);
      const fixed = (size: string) => ({ n: 1n, ok: true, fee: "1.50", half: 0.5, size });
      assert.deepEqual(((await on(db).run(tag)) as object[]).map((row) => ({ ...row })), [
        { doc: { kind: "open", n: 0n }, fixed: fixed("small") },
        { doc: { kind: "open", n: 0n }, fixed: fixed("large") },
        { doc: { kind: "paid", tag: "echo" }, fixed: fixed("large") },
      ]);
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

/** A decimal and a 64-bit integer, each beside a null the statement writes there in another document. */
const plans = (object: string) => `select case when id = 1 then ${object}('kind', 'free', 'fee', null, 'seats', null) else ${object}('kind', 'paid', 'fee', fee, 'seats', seats) end as plan from plans where id <> :without order by id\n`;
const planRows = "create table plans (id int primary key, fee decimal(20,2) not null, seats bigint not null); insert into plans values (1, 0, 0), (2, 1234567890123456.50, 5), (3, 1, 9007199254740993)";

/** Holds [`plans`] to its type and to what `.run()` returns for it on each of `clients`. */
async function writtenNulls(root: string, object: string, clients: unknown[]): Promise<void> {
  const declared = await declarations(root, { "plans.sql": plans(object) });
  assert.deepEqual(types(declared["plans.sql"]!).at(-1), 'export type Row = { plan: { kind: "free"; fee: null; seats: null } | { kind: "paid"; fee: string; seats: bigint } };');
  await closeSessions();
  const query = await built(root, "plans", plans(object));
  for (const db of clients) {
    const rows = (await on(db).run(query, { without: 3 })) as { plan: unknown }[];
    assert.deepEqual(rows.map((row) => row.plan), [{ kind: "free", fee: null, seats: null }, { kind: "paid", fee: "1234567890123456.50", seats: 5n }]);
    assert.deepEqual(((await on(db).run(query, { without: 2 })) as { plan: unknown }[]).map((row) => row.plan), [{ kind: "free", fee: null, seats: null }, { kind: "paid", fee: "1.00", seats: 9007199254740993n }]);
  }
}

test("Postgres: a null a statement writes into JSON is typed as null, and a numeric beside one keeps its exact digits", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_json_nulls", planRows);
  try {
    await writtenNulls(project(own.url, "pg"), "jsonb_build_object", [own.sql]);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a null a statement writes into JSON is typed as null, and a DECIMAL beside one keeps its exact digits", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json_nulls", planRows);
  try {
    await writtenNulls(project(own.url, "mysql2"), "json_object", [own.db]);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a BIT inside JSON is its bytes at any width past one, and a BIT(1) its truth value, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json_bit", "create table flags (id int primary key, b bit(1), b8 bit(8), b16 bit(16)); insert into flags values (1, b'1', 5, 258), (2, b'0', 0, 0), (3, null, null, null)");
  const root = project(own.url, "mysql2");
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  try {
    for (const [column, values] of [["b", [true, false]], ["b8", [Buffer.of(5), Buffer.of(0)]], ["b16", [Buffer.of(1, 2), Buffer.of(0, 0)]]] as const) {
      const one = await built(root, `one_${column}`, `select json_object('v', ${column}) as doc from flags where id = :id\n`);
      const all = await built(root, `all_${column}`, `select json_arrayagg(${column}) as bits from flags\n`);
      for (const client of [own.db, mariadb]) {
        const docs = [];
        for (const id of [1, 2, 3]) docs.push(((await on(client).run(one, { id })) as { doc: { v: unknown } }).doc.v);
        assert.deepEqual(docs, [...values, null]);
        // json_arrayagg's order is the server's, so the values are compared as a set.
        const { bits } = (await on(client).run(all)) as { bits: unknown[] };
        assert.deepEqual(new Set(bits), new Set([...values, null]));
      }
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a JSON value nothing constrains is Json, and its parameter's null is JSON's null where the statement takes no SQL NULL", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json", "create table events (id int auto_increment primary key, payload json not null, meta json)");
  const root = project(own.url, "mysql2");
  const insert = "insert into events (payload, meta) values (:payload, :meta)\n";
  const read = "select payload, meta, payload->'$.a' as a from events order by id\n";
  const keep = `select coalesce(:doc::json, cast('"kept"' as json)) as doc, coalesce(:keep::nullable(json), cast('"kept"' as json)) as keep\n`;
  try {
    const declared = await declarations(root, { "insert.sql": insert, "read.sql": read, "keep.sql": keep });
    assert.deepEqual(types(declared["insert.sql"]!), [WITH_INPUT, "export type Params = { payload: JsonInput; meta?: JsonInput };", "export type Row = never;"]);
    assert.deepEqual(types(declared["read.sql"]!), [WITH_JSON, "export type Params = Record<string, never>;", "export type Row = { payload: Json; meta: Json; a: Json };"]);
    assert.deepEqual(types(declared["keep.sql"]!), [WITH_BOTH, "export type Params = { doc: JsonInput; keep?: JsonInput };", "export type Row = { doc: Json; keep: Json };"]);
    await closeSessions();
    const write = await built(root, "insert", insert);
    await on(own.db).run(write, { payload: null, meta: null });
    await on(own.db).run(write, { payload: { a: [1, "x"] } });
    assert.deepEqual(await own.rows("select payload is null as payload_null, json_type(payload) as kind, meta is null as meta_null from events order by id"), [
      { payload_null: 0, kind: "NULL", meta_null: 1 },
      { payload_null: 0, kind: "OBJECT", meta_null: 1 },
    ]);
    assert.deepEqual(((await on(own.db).run((await built(root, "read", read)))) as object[]).map((row) => ({ ...row })), [
      { payload: null, meta: null, a: null },
      { payload: { a: [1, "x"] }, meta: null, a: [1, "x"] },
    ]);
    // As on Postgres: a coalesce keeps JSON's null, and replaces the SQL NULL of nullable(json).
    assert.deepEqual({ ...((await on(own.db).run((await built(root, "keep", keep)), { doc: null, keep: null })) as object) }, { doc: null, keep: "kept" });
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a member of a JSON column a CHECK holds to a JSON Schema is what the schema holds there, at the top and inside JSON, and .run() returns what it did on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const schema = `{"type":"object","properties":{"kind":{"enum":["open","closed","pending"]},"customer":{"type":"object","properties":{"plan":{"enum":["pro","free"]},"id":{"type":"integer"}},"required":["id","plan"],"additionalProperties":false},"label":{"type":["string","null"]},"empty":{"type":"null"}},"required":["kind","customer","empty"],"additionalProperties":false}`;
  const own = await mysqlDatabase(
    "reylo_json_members",
    `create table tickets (id int primary key, doc json not null, check (json_schema_valid('${schema}', doc)));
    insert into tickets values (1, '{"kind": "open", "customer": {"plan": "free", "id": 1}, "label": null, "empty": null}'), (2, '{"kind": "closed", "customer": {"plan": "pro", "id": -7}, "label": "é", "empty": null}');
    create table plain (id int primary key, doc json not null);
    insert into plain values (1, '{"kind": 4}')`,
  );
  const root = project(own.url, "mysql2");
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const top = `select doc->'$.kind' as kind, doc->>'$.kind' as text, json_unquote(json_extract(doc, '$.customer.plan')) as plan, doc->'$.customer' as customer, doc->'$.label' as label, doc->'$.empty' as blank, doc->>'$.empty' as blank_text from tickets order by id\n`;
  const inside = `select json_object('kind', doc->'$.kind', 'customer', doc->'$.customer', 'label', doc->'$.label') as o, json_arrayagg(doc->>'$.kind') as kinds from tickets group by id order by id\n`;
  // A column no CHECK holds to a schema reads as before, at the cost of no probe.
  const unchecked = `select doc->'$.kind' as kind, doc->>'$.kind' as text from plain\n`;
  try {
    const declared = await declarations(root, { "top.sql": top, "inside.sql": inside, "unchecked.sql": unchecked });
    assert.deepEqual(types(declared["top.sql"]!).slice(-1), [`export type Row = { kind: "open" | "closed" | "pending"; text: "open" | "closed" | "pending"; plan: "pro" | "free"; customer: { plan: "pro" | "free"; id: number }; label: string | null; blank: null; blank_text: string };`]);
    assert.deepEqual(types(declared["inside.sql"]!).slice(-1), [`export type Row = { o: { kind: "open" | "closed" | "pending"; customer: { plan: "pro" | "free"; id: number }; label: string | null }; kinds: ("open" | "closed" | "pending")[] };`]);
    assert.deepEqual(types(declared["unchecked.sql"]!).slice(-1), ["export type Row = { kind: Json; text: string | null };"]);
    await closeSessions();
    const [read, built_, plainRead] = [await built(root, "top", top), await built(root, "inside", inside), await built(root, "unchecked", unchecked)];
    for (const db of [own.db, mariadb]) {
      // MySQL unquotes JSON's null to the text `null`.
      assert.deepEqual(((await on(db).run(read)) as object[]).map((row) => ({ ...row })), [
        { kind: "open", text: "open", plan: "free", customer: { plan: "free", id: 1 }, label: null, blank: null, blank_text: "null" },
        { kind: "closed", text: "closed", plan: "pro", customer: { plan: "pro", id: -7 }, label: "é", blank: null, blank_text: "null" },
      ]);
      assert.deepEqual(((await on(db).run(built_)) as object[]).map((row) => ({ ...row })), [
        { o: { kind: "open", customer: { plan: "free", id: 1 }, label: null }, kinds: ["open"] },
        { o: { kind: "closed", customer: { plan: "pro", id: -7 }, label: "é" }, kinds: ["closed"] },
      ]);
      assert.deepEqual(((await on(db).run(plainRead)) as object[]).map((row) => ({ ...row })), [{ kind: 4, text: "4" }]);
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: an integer past 2^53 - 1 in a JSON column a CHECK holds to a JSON Schema is refused, naming its place, wherever the document is read, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const schema = `{"type":"object","properties":{"big":{"type":"integer"},"small":{"type":"integer","minimum":0,"maximum":100},"items":{"type":"array","items":{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}}},"required":["big","small","items"],"additionalProperties":false}`;
  const own = await mysqlDatabase(
    "reylo_json_integers",
    `create table events (id int primary key, payload json not null, check (json_schema_valid('${schema}', payload)));
    insert into events values (1, '{"big": 9007199254740991, "small": 3, "items": [{"id": -9007199254740991}]}'), (2, '{"big": 9007199254740993, "small": 3, "items": []}'), (3, '{"big": 1, "small": 3, "items": [{"id": 1}, {"id": -9007199254740993}]}')`,
  );
  const root = project(own.url, "mysql2");
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const statements = {
    whole: "select payload from events where id = :id\n",
    members: "select payload->'$.big' as big, payload->'$.items' as items from events where id = :id\n",
    built: "select json_object('p', payload) as doc from events where id = :id\n",
    grouped: "select json_arrayagg(payload) as docs from events where id = :id\n",
  };
  const payload = "{ big: number; small: number; items: { id: number }[] }";
  try {
    const declared = await declarations(root, Object.fromEntries(Object.entries(statements).map(([name, sql]) => [`${name}.sql`, sql])));
    assert.deepEqual(types(declared["whole.sql"]!).slice(-1), [`export type Row = { payload: ${payload} };`]);
    assert.deepEqual(types(declared["members.sql"]!).slice(-1), ["export type Row = { big: number; items: { id: number }[] };"]);
    await closeSessions();
    const stored = { big: 9007199254740991, small: 3, items: [{ id: -9007199254740991 }] };
    const read = { whole: { payload: stored }, members: { big: stored.big, items: stored.items }, built: { doc: { p: stored } }, grouped: { docs: [stored] } };
    // The integer of row 2, and of row 3, where each statement puts it.
    const at = { whole: ['"payload".* at /big', '"payload".* at /items/1/id'], members: ['"big"[^/]*', '"items".* at /1/id'], built: ['"doc".* at /p/big', '"doc".* at /p/items/1/id'], grouped: ['"docs".* at /0/big', '"docs".* at /0/items/1/id'] };
    for (const name of ["whole", "members", "built", "grouped"] as const) {
      const query = await built(root, name, statements[name]);
      for (const db of [own.db, mariadb]) {
        assert.deepEqual({ ...((await on(db).run(query, { id: 1 })) as object) }, read[name], name);
        await assert.rejects(async () => on(db).run(query, { id: 2 }), { name: "TypeError", message: new RegExp(`^${name}\\.sql: Column ${at[name][0]}, the integer 9007199254740992, which is past 2\\^53 - 1`) }, name);
        await assert.rejects(async () => on(db).run(query, { id: 3 }), { name: "TypeError", message: new RegExp(`^${name}\\.sql: Column ${at[name][1]}, the integer -9007199254740992, which is below -\\(2\\^53 - 1\\)`) }, name);
      }
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a value written to a JSON column a CHECK holds to a JSON Schema takes the schema's type and is sent as it is, alone and in rows, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const schema = `{"type":"object","properties":{"status":{"enum":["open","shipped"]},"n":{"type":"integer"},"at":{"type":"string","format":"date-time"},"note":{"type":["string","null"]}},"required":["status"]}`;
  const own = await mysqlDatabase("reylo_json_written", `create table orders (id int primary key auto_increment, details json not null, extra json, check (json_schema_valid('${schema}', details)), check (json_schema_valid('{"type":["object","null"]}', extra)))`);
  const root = project(own.url, "mysql2");
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const statements = {
    insert: "insert into orders (details, extra) values (:details, :extra)\n",
    update: "update orders set details = :details where id = (select max(id) from (select id from orders) as o)\n",
    rows: "insert into orders :rows::rows(details json not null, extra json)\n",
  };
  const details = '{ status: "open" | "shipped"; n?: number | bigint; at?: string; note?: string | null }';
  try {
    const declared = await declarations(root, Object.fromEntries(Object.entries(statements).map(([name, sql]) => [`${name}.sql`, sql])));
    const params = (name: string) => types(declared[`${name}.sql`]!).find((line) => line.startsWith("export type Params"));
    assert.equal(params("insert"), `export type Params = { details: ${details}; extra?: Record<string, Json> | null };`);
    assert.equal(params("update"), `export type Params = { details: ${details} };`);
    assert.equal(params("rows"), `export type Params = { rows: readonly { details: ${details}; extra?: Record<string, Json> | null }[] };`);
    await closeSessions();
    const [insert, update, rows] = [await built(root, "insert", statements.insert), await built(root, "update", statements.update), await built(root, "rows", statements.rows)];
    const written = { status: "open", n: 9223372036854775807n, at: "2026-12-31T10:00:00.123456+02:00", note: null, kept: [1.5, "é"] };
    const text = '{"n": 9223372036854775807, "at": "2026-12-31T10:00:00.123456+02:00", "kept": [1.5, "é"], "note": null, "status": "open"}';
    const last = async () => ((await own.db.query("select cast(details as char) as details, cast(extra as char) as extra from orders order by id desc limit 1"))[0] as object[]).map((row) => ({ ...row }))[0];
    for (const db of [own.db, mariadb]) {
      await on(db).run(insert, { details: written, extra: null });
      assert.deepEqual(await last(), { details: text, extra: null });
      await on(db).run(update, { details: { status: "shipped", n: -9223372036854775808n } });
      assert.deepEqual(await last(), { details: '{"n": -9223372036854775808, "status": "shipped"}', extra: null });
      await on(db).run(rows, { rows: [{ details: { status: "open" }, extra: null }, { details: written, extra: { a: null } }] });
      assert.deepEqual(await last(), { details: text, extra: '{"a": null}' });
      // The database checks the value, and nothing before it does.
      await assert.rejects(async () => on(db).run(insert, { details: { status: "lost" }, extra: null }), /[Cc]heck constraint/);
      await assert.rejects(async () => on(db).run(insert, { details: null, extra: null }), /[Cc]heck constraint/);
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a JSON_TABLE column that names no collation passes its value through, and where the connection's collation would decide the result the type check refuses it", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json_table_collation", "create table people (id int primary key, name varchar(40) not null, legacy varchar(40) collate utf8mb4_unicode_ci not null); insert into people values (1, 'Ada', 'Ada'), (2, 'Alan', 'Alan'); create table notes (id int primary key, body text not null)");
  const root = project(own.url, "mysql2");
  const table = (column: string) => `json_table(:names::json('{"type": "array", "items": {"type": "string"}}'), '$[*]' columns (${column} path '$')) as j`;
  const rows = async (query: AnyQuery, params: unknown) => ((await on(own.db).run(query, params)) as object[]).map((r) => ({ ...r }));
  try {
    const collation = ((await own.rows("select @@collation_database as collation")) as { collation: string }[])[0]!.collation;
    // A value passed through: a column of the statement's rows, a value inserted, a value inside JSON, a null test.
    const out = await built(root, "out", `select j.n, json_object('n', j.n) as o from ${table("n varchar(40)")} where j.n is not null\n`);
    assert.deepEqual(await rows(out, { names: ["😀", "a"] }), [{ n: "😀", o: { n: "😀" } }, { n: "a", o: { n: "a" } }]);
    const insert = await built(root, "insert", `insert into notes (id, body) select 9, j.n from ${table("n varchar(40)")}\n`);
    await on(own.db).run(insert, { names: ["Ada"] });
    assert.deepEqual(await own.rows("select body from notes where id = 9"), [{ body: "Ada" }]);
    // Where the connection's collation would decide the result, the column is named with the collation to write.
    const refusal = (column: string) => new RegExp(`The json_table column \`${column}\` names no collation, so the connection's collation would decide the result here: write the collation of what it meets after its type, as \`collate ${collation}\` for the database's`);
    for (const [name, sql, column] of [
      ["join", `select p.id from people p join ${table("n varchar(40)")} on p.legacy = j.n\n`, "n"],
      ["distinct", `select distinct j.n from ${table("n varchar(40)")}\n`, "n"],
      ["order", `select j.n from ${table("n varchar(40)")} order by j.n\n`, "n"],
      ["subquery", `select p.id from people p where p.name in (select j.n from ${table("n varchar(40)")})\n`, "n"],
      ["nested", "select p.id from people p join json_table(:d::json('{\"type\": \"object\"}'), '$' columns (nested path '$.tags[*]' columns (tag varchar(20) path '$'))) as j on p.name = j.tag\n", "tag"],
      ["beside", `select p.id from people p join :r::rows(a varchar(9) not null) as r on r.a = p.name join ${table("mine varchar(40)")} on p.name = j.mine\n`, "mine"],
    ] as const) {
      // The type check reports it at the reference, and a build fails on it, as on a statement the database refuses.
      const { diagnostics } = (await transform(root, { [`${name}.sql`]: sql }))[`${name}.sql`]!;
      assert.equal(diagnostics.length, 1, name);
      assert.match(diagnostics[0]!.messageText, refusal(column), name);
      assert.match(sql.slice(diagnostics[0]!.start, diagnostics[0]!.start + diagnostics[0]!.length), new RegExp(`^(j\\.)?${column}$`), name);
      await assert.rejects(built(root, name, sql), refusal(column), name);
    }
    const labels = "select j.s from json_table(:d::json('{\"type\": \"array\", \"items\": {\"type\": \"string\"}}'), '$[*]' columns (s enum('ready', 'done') path '$')) as j\n";
    const labelled = (await transform(root, { "labels.sql": labels }))["labels.sql"]!.diagnostics;
    assert.match(labelled[0]?.messageText ?? "", new RegExp(`The json_table column \`s\` names no collation, so the connection's collation would decide which of its labels a value matches: write a collation after its type, as \`collate ${collation}\` for the database's`));
    // Named, the same statements type and run on any connection.
    const named = await built(root, "named", `select distinct p.id from people p join ${table(`n varchar(40) collate ${collation}`)} on p.name = j.n order by p.id\n`);
    assert.deepEqual(await rows(named, { names: ["Ada", "ada"] }), [{ id: 1 }]);
    // A parameter's expansion names its own collation, so its rows compare as they are.
    const expanded = await built(root, "rows", "select p.id from people p join :names::rows(name varchar(40) not null) as r on r.name = p.name order by p.id\n");
    assert.deepEqual(await rows(expanded, { names: [{ name: "Ada" }, { name: "Alan" }] }), [{ id: 1 }, { id: 2 }]);
    const one = await built(root, "one", "insert into notes :n::row(id int not null, body text not null) on duplicate key update body = if(notes.body = n.body, concat(n.body, '!'), n.body)\n");
    for (const [body, stored] of [["a", "a"], ["A", "A!"], ["b", "b"]] as const) {
      await on(own.db).run(one, { n: { id: 1, body } });
      assert.deepEqual(await own.rows("select body from notes where id = 1"), [{ body: stored }]);
    }
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: an insert's text member compares in the database's collation, from one row or many", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_upsert_collation", "create table n (id int primary key, b text)");
  const root = project(own.url, "mysql2");
  try {
    // A case-sensitive database, where mysql2's utf8mb4_unicode_ci would match `X` to `x`.
    await own.db.query(`alter database ${new URL(own.url).pathname.slice(1)} collate utf8mb4_bin`);
    // Beside a literal, and beside the table's own column, whose collation is the one it was made in.
    for (const [compare, cases] of [["p.b = 'x'", [["x", "same"], ["X", "other"]]], ["n.b = p.b", [["seed", "same"], ["SEED", "other"]]]] as const) {
      const update = ` on duplicate key update b = if(${compare}, 'same', 'other')\n`;
      const named = compare.startsWith("n.") ? "column" : "literal";
      const one = await built(root, `one-${named}`, `insert into n :p::row(id int not null, b text)${update}`);
      const many = await built(root, `many-${named}`, `insert into n :p::rows(id int not null, b text)${update}`);
      for (const [b, stored] of cases) {
        for (const run of [() => on(own.db).run(one, { p: { id: 1, b } }), () => on(own.db).run(many, { p: [{ id: 1, b }] })]) {
          await own.db.query("delete from n");
          await own.db.query("insert into n values (1, 'seed')");
          await run();
          assert.deepEqual(await own.rows("select b from n"), [{ b: stored }], `${compare}: ${b}`);
        }
      }
    }
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: an insert's enum member takes exactly its labels, in a database of any collation, and other text is refused before it is sent", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_enum_labels", "create table e (id int primary key, s enum('ready','done') not null)");
  const root = project(own.url, "mysql2");
  try {
    await own.db.query(`alter database ${new URL(own.url).pathname.slice(1)} collate utf8mb4_bin`);
    const one = await built(root, "one", "insert into e :n::row(id int not null, s enum('ready','done') not null)\n");
    const many = await built(root, "many", "insert into e :n::rows(id int not null, s enum('ready','done') not null)\n");
    await on(own.db).run(one, { n: { id: 1, s: "ready" } });
    await on(own.db).run(many, { n: [{ id: 2, s: "done" }] });
    // MySQL would store "2" as the second label and "READY" as the first: the run time refuses each.
    for (const s of ["READY", "2"]) await assert.rejects(async () => on(own.db).run(one, { n: { id: 3, s } }), new RegExp(`one of "ready", "done"; got "${s}"`));
    assert.deepEqual(await own.rows("select id, s from e order by id"), [{ id: 1, s: "ready" }, { id: 2, s: "done" }]);
  } finally {
    await closeSessions();
    await own.drop();
  }
});
