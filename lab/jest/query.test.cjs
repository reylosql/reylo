// CommonJS: Jest's own require() loads the .sql file.
const { DatabaseSync } = require("node:sqlite");
const { join } = require("node:path");
const { reylo } = require("reylo/adapters/node-sqlite");
const query = require("./query.sql").default;

test("a .sql file required by a CommonJS test runs", () => {
  const db = new DatabaseSync(join(__dirname, "lab.db"));
  expect(query.cardinality).toBe("maybeOne");
  expect(reylo(db).run(query, { id: 1 })).toEqual({ id: 1, name: "ada", email: "ada@example.com" });
  expect(reylo(db).run(query, { id: 99 })).toBe(null);
});
