// `allow_nested_arrays: true` in the project file: a Postgres array column typed at any depth.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { sqlModule } from "../src/loader.ts";
import { moduleTypes } from "../src/module-types.ts";
import { reyloImport } from "../src/query-module.ts";
import { playResult } from "../src/play-result.ts";
import type { Analysis } from "../src/engine.ts";
import { closeSessions, DRIVERS, MODULE, pgLive, plain, postgresDatabase } from "./helpers.ts";
import { imported, on } from "./run.ts";

const analysis = {
  params: [],
  columns: [
    { name: "cells", nullable: false, type: { kind: "array", label: "_int4", element: { nullable: true, type: { kind: "integer", bits: 32, label: "int4" } } } },
    { name: "stacked", nullable: false, type: { kind: "array", label: "_int4", element: { type: { kind: "array", label: "_int4", element: { nullable: true, type: { kind: "integer", bits: 32, label: "int4" } } } } } },
  ],
  cardinality: "many",
  kind: "select",
  diagnostics: [],
  rewritten: { sql: "select cells, array_agg(cells) as stacked from grids", spans: [], order: [] },
} as unknown as Analysis;

test("a Postgres array column is typed with one dimension by default, and at any depth under allow_nested_arrays", () => {
  const flat = moduleTypes("", analysis, "postgres", undefined);
  assert.match(flat.row, /cells: \(number \| null\)\[\]/);
  assert.match(flat.row, /stacked: \(number \| null\)\[\]\[\]/);
  assert.equal(reyloImport(flat.row), `import type { Query, QueryColumns } from "reylo";`);
  const nested = moduleTypes("", analysis, "postgres", undefined, { allowNestedArrays: true });
  assert.match(nested.row, /cells: NestedArray<number \| null>/);
  // An array the statement builds of arrays keeps its levels, over the arrays it collects.
  assert.match(nested.row, /stacked: NestedArray<number \| null>\[\]/);
  assert.equal(reyloImport(nested.row), `import type { NestedArray, Query, QueryColumns } from "reylo";`);
});

test("an array of documents a statement builds keeps one dimension under allow_nested_arrays, and an array inside one nests", () => {
  const tags = { kind: "array", label: "_text", element: { nullable: true, type: { kind: "string", label: "text" } } };
  const doc = { kind: "json_encoded", label: "jsonb", value: { type: { kind: "struct", fields: [{ name: "tags", type: tags }] } } };
  const columns = [{ name: "docs", nullable: false, type: { kind: "array", label: "_jsonb", element: { type: doc } } }] as unknown as Analysis["columns"];
  assert.match(moduleTypes("", { ...analysis, columns }, "postgres", undefined, { allowNestedArrays: true }).row, /docs: \(\{ tags: NestedArray<string \| null> \}\)\[\] /);
});

test("an array of a type the format structures as an array, such as bit or lseg, is typed at any depth under allow_nested_arrays", () => {
  const float8 = { kind: "float", exponent_bits: 11, mantissa_bits: 52, label: "float8" };
  const bit = { kind: "array", size: { exact: 3 }, element: { type: { kind: "boolean" } }, label: "bit" };
  const lseg = { kind: "array", size: { exact: 2 }, element: { type: { kind: "struct", fields: [{ name: "x", type: float8 }, { name: "y", type: float8 }], label: "point" } }, label: "lseg" };
  const vector = { kind: "array", element: { type: { kind: "float", exponent_bits: 8, mantissa_bits: 23 } }, label: "public.vector" };
  const arrayOf = (label: string, type: object) => ({ kind: "array", label, element: { nullable: true, type } });
  const columns = [
    { name: "flags", nullable: false, type: arrayOf("_bit", bit) },
    { name: "segments", nullable: false, type: arrayOf("_lseg", lseg) },
    { name: "embeddings", nullable: false, type: arrayOf("public._vector", vector) },
    // A document holding a bit array, as Postgres writes it there: an array of each bit string's text.
    { name: "doc", nullable: false, type: { kind: "json_encoded", label: "jsonb", value: { type: { kind: "struct", fields: [{ name: "flags", type: arrayOf("_bit", bit) }] } } } },
    // `array[flags, flags]`: a level the statement builds over the column's array.
    { name: "stacked", nullable: false, type: { kind: "array", label: "_bit", element: { type: arrayOf("_bit", bit) } } },
  ];
  const whole = { ...analysis, columns } as unknown as Analysis;
  const nested = moduleTypes("", whole, "postgres", undefined, { allowNestedArrays: true });
  assert.match(nested.row, /flags: NestedArray<string \| null>;/);
  assert.match(nested.row, /segments: NestedArray<\{ x: number; y: number \}\[\] \| null>;/);
  assert.match(nested.row, /embeddings: NestedArray<number\[\] \| null>;/);
  assert.match(nested.row, /doc: \{ flags: NestedArray<string \| null> \}/);
  assert.match(nested.row, /stacked: NestedArray<string \| null>\[\] \}/);
});

test("reylo play types an array column as the type check does under allow_nested_arrays", () => {
  assert.match(playResult("", "postgres", { analysis }).element ?? "", /cells: \(number \| null\)\[\]/);
  assert.match(playResult("", "postgres", { analysis }, { allowNestedArrays: true }).element ?? "", /cells: NestedArray<number \| null>/);
});

test("an array column inside JSON a statement builds is typed at any depth under allow_nested_arrays", () => {
  // A document holding an int4 array column, as Postgres writes it there.
  const cells = { kind: "array", label: "_int4", element: { nullable: true, type: { kind: "integer", bits: 32, label: "int4" } } };
  const built = { ...analysis, columns: [{ name: "doc", nullable: false, type: { kind: "json_encoded", label: "jsonb", value: { type: { kind: "struct", fields: [{ name: "cells", type: cells }] } } } }] } as unknown as Analysis;
  assert.match(moduleTypes("", built, "postgres", undefined).row, /cells: \(number \| null\)\[\]/);
  const nested = moduleTypes("", built, "postgres", undefined, { allowNestedArrays: true });
  assert.match(nested.row, /cells: NestedArray<number \| null>/);
  assert.equal(reyloImport(nested.row), `import type { NestedArray, Query, QueryColumns } from "reylo";`);
});

test("an array of a domain over an array type holds whole arrays: one dimension at each level by default, any depth at both under allow_nested_arrays", () => {
  // `create domain ints as int4[]; create table d (x ints[] not null)`.
  const int4 = { kind: "integer", bits: 32, label: "int4" };
  const ints = { kind: "array", label: "public._ints", element: { nullable: true, type: { kind: "array", label: "public.ints", element: { nullable: true, type: int4 } } } };
  const whole = { ...analysis, columns: [{ name: "x", nullable: false, type: ints }], domains: { "public.ints": "_int4" } } as unknown as Analysis;
  assert.match(moduleTypes("", whole, "postgres", undefined).row, /x: \(\(number \| null\)\[\] \| null\)\[\]/);
  assert.match(moduleTypes("", whole, "postgres", undefined, { allowNestedArrays: true }).row, /x: NestedArray<NestedArray<number \| null> \| null>/);
  // A parameter writes each whole array as one element, so the level outside them is one dimension.
  const param = { ...whole, params: [{ name: "x", nullable: false, type: ints }] } as unknown as Analysis;
  assert.match(moduleTypes("", param, "postgres", undefined, { allowNestedArrays: true }).params, /x: NestedArray<number>\[\]/);
});

test("a Postgres array parameter is typed with one dimension by default, and at any depth under allow_nested_arrays, so it takes back what a column of its type returns", () => {
  const int4 = { kind: "integer", bits: 32, label: "int4" };
  const float8 = { kind: "float", exponent_bits: 11, mantissa_bits: 52, label: "float8" };
  const lseg = { kind: "array", size: { exact: 2 }, element: { type: { kind: "struct", fields: [{ name: "x", type: float8 }, { name: "y", type: float8 }], label: "point" } }, label: "lseg" };
  const withParams = {
    ...analysis,
    params: [
      { name: "cells", nullable: false, type: { kind: "array", label: "_int4", element: { type: int4 } } },
      { name: "segments", nullable: false, type: { kind: "array", label: "_lseg", element: { type: lseg } } },
    ],
  } as unknown as Analysis;
  const flat = moduleTypes("", withParams, "postgres", undefined);
  assert.match(flat.params, /cells: number\[\]; segments: \{ x: number; y: number \}\[\]\[\]/);
  const nested = moduleTypes("", withParams, "postgres", undefined, { allowNestedArrays: true });
  assert.match(nested.params, /cells: NestedArray<number>; segments: NestedArray<\{ x: number; y: number \}\[\]>/);
  assert.equal(reyloImport(`${nested.params} ${nested.row}`), `import type { NestedArray, Query, QueryColumns } from "reylo";`);
  // A JSON element may be an array itself, which a parameter writes whole, so a jsonb[] stays one level.
  const docs = { ...analysis, params: [{ name: "docs", nullable: false, type: { kind: "array", label: "_jsonb", element: { type: { kind: "json", label: "jsonb" } } } }] } as unknown as Analysis;
  assert.match(moduleTypes("", docs, "postgres", undefined, { allowNestedArrays: true }).params, /docs: JsonInput\[\]/);
  // A column of it too: `.run()` holds an array of JSON to one dimension under the flag.
  const column = { ...analysis, columns: [{ name: "docs", nullable: false, type: { kind: "array", label: "_jsonb", element: { nullable: true, type: { kind: "json", label: "jsonb" } } } }] } as unknown as Analysis;
  assert.match(moduleTypes("", column, "postgres", undefined, { allowNestedArrays: true }).row, /docs: Json\[\]/);
});

test("a list of IDs marks each element with its key, at any depth, optional or not, and unmarked under brand_ids: false", () => {
  const int = (bits: number, label: string) => ({ kind: "integer", bits, label });
  const arrayOf = (label: string, type: object) => ({ kind: "array", label, element: { type } });
  const ids = {
    params: [
      { name: "ids", type: arrayOf("_int4", int(32, "int4")), identity: "public.authors.id" },
      { name: "wide", type: arrayOf("_int8", int(64, "int8")), identity: "public.big.id", nullable: true },
      { name: "id", type: int(64, "int8"), identity: "public.big.id" },
    ],
    columns: [],
    cardinality: "many",
    kind: "select",
    diagnostics: [],
    rewritten: { sql: "select from big where id = any($1) or id = any($2) or id = $3", spans: [], order: [] },
  } as unknown as Analysis;
  const wide = 'Id<number | bigint | string, "public.big.id">';
  const author = 'Id<number, "public.authors.id">';
  assert.equal(moduleTypes("", ids, "postgres", undefined).params, `{ ids: ${author}[]; wide?: ${wide}[] | null; id: ${wide} }`);
  assert.equal(moduleTypes("", ids, "postgres", undefined, { allowNestedArrays: true }).params, `{ ids: NestedArray<${author}>; wide?: NestedArray<${wide}> | null; id: ${wide} }`);
  assert.equal(moduleTypes("", ids, "postgres", undefined, { brandIds: false }).params, "{ ids: number[]; wide?: (number | bigint | string)[] | null; id: number | bigint | string }");
});

test("Postgres: `.run()` returns the levels a statement writes under a cast to an array type, and a domain over an array as one element", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_cast_depth", "create domain int_list as int[]; create table lists (y int_list not null); insert into lists values ('{2}')");
  const root = mkdtempSync(join(tmpdir(), "reylo-cast-depth-"));
  try {
    writeFileSync(join(root, "package.json"), "{}");
    writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
    mkdirSync(join(root, "node_modules"));
    symlinkSync(join(DRIVERS, "postgres"), join(root, "node_modules", "postgres"));
    const run = async (name: string, sql: string, params?: object) => {
      const file = join(root, `${name}.sql`);
      writeFileSync(file, sql);
      const out = join(root, `${name}.mjs`);
      writeFileSync(out, (await sqlModule(file, sql)).code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
      return plain(await on(own.sql).run(await imported(out), params));
    };
    assert.deepEqual(await run("rows", "select array[array['a'], array['b']]::text[] as x from lists"), [{ x: [["a"], ["b"]] }]);
    assert.deepEqual(await run("written", "select array[(:pair)::text[]]::text[] as x from lists", { pair: ["a", "b"] }), [{ x: [["a", "b"]] }]);
    assert.deepEqual(await run("domain", "select array[y]::text[] as x from lists"), [{ x: ["{2}"] }]);
    assert.deepEqual(await run("domain_rows", "select array[array[y], array[y]]::text[] as x from lists"), [{ x: [["{2}"], ["{2}"]] }]);
    assert.deepEqual(await run("document", "select jsonb_build_object('rows', array[array[y], array[y]]::text[], 'item', array[y]::text[]) as x from lists"), [{ x: { rows: [["{2}"], ["{2}"]], item: ["{2}"] } }]);
  } finally {
    await closeSessions();
    await own.drop();
  }
});
