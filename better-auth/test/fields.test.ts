// Where a write's documents are among its parameters.
import { DummyDriver, Kysely, PostgresAdapter, PostgresIntrospector, PostgresQueryCompiler, sql } from "kysely";
import { expect, test } from "vitest";
import { documents } from "../src/fields.ts";

const db = new Kysely<any>({ dialect: { createAdapter: () => new PostgresAdapter(), createDriver: () => new DummyDriver(), createIntrospector: (db) => new PostgresIntrospector(db), createQueryCompiler: () => new PostgresQueryCompiler() } });
const fields = new Map([["t", new Map([["doc", "json"], ["n", "number"]])]]);
const at = (query: { compile(): { query: unknown; parameters: readonly unknown[] } }) => {
  const { query: node, parameters } = query.compile();
  return documents(node, fields).map((i) => parameters[i]);
};

test("finds each document a write stores, past an expression before it", () => {
  expect(at(db.insertInto("t").values([{ n: 1, doc: "a" }, { n: 2, doc: "b" }]))).toEqual(["a", "b"]);
  expect(at(db.insertInto("t").values({ n: sql`${1} + ${2}`, doc: "a" }))).toEqual(["a"]);
  expect(at(db.updateTable("t").set((eb: any) => ({ n: eb("n", "+", 5), doc: "a" })).where("n", "=", 3))).toEqual(["a"]);
  expect(at(db.updateTable("t").set({ doc: null, n: 1 }).where("doc", "=", "x"))).not.toContain("x");
  expect(at(db.insertInto("other").values({ doc: "a" }))).toEqual([]);
});
