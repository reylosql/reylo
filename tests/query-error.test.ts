import { test } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { pathToFileURL } from "node:url";
import { defineQuery, mysqlErrors, postgresErrors, type MysqlClient, type MysqlCode, type MysqlNarrowing, type MysqlQueryError, type PostgresClient, type PostgresCondition, type PostgresNarrowing, type PostgresQueryError, type Query, type SqliteCode, type SqliteNarrowing, type SqliteQueryError } from "../src/index.ts";
import { readMysqlError, readPostgresError, readSqliteError } from "../src/query-error.ts";
import { queryErrorType } from "../src/module-types.ts";
import { MYSQL_CODES } from "../src/error-codes-mysql.ts";
import type { Analysis, Dialect } from "../src/engine.ts";
import { DRIVERS, MYSQL, ROOT, pgLive, mysqlLive, sqlserverLive, postgresDatabase, mysqlDatabase, sqlserverDatabase, driver, handWritten, languageServer } from "./helpers.ts";
import { pgPool } from "./stand-ins.ts";

// `.try()` and the database's error it reads from each driver's own (src/query-error.ts). The
// drivers' errors below are the ones each throws, measured on the real package (lab/driver-matrix
// checks them through `.try()` on every driver). Postgres and MySQL run on throwaway servers
// (REYLO_TEST_PG, REYLO_TEST_MYSQL), each test in a database of its own.

/** A driver's error: an Error with the driver's own fields. */
const thrown = (message: string, fields: Record<string, unknown> = {}, Class: new (message: string) => Error = Error) => Object.assign(new Class(message), fields);

/** What a read error holds, its message and its fields. */
function fields(error: unknown) {
  assert.ok(error instanceof Error);
  assert.equal(error.name, "QueryError");
  return { ...error, message: error.message };
}

const PG_NONE = { severity: "ERROR", detail: undefined, hint: undefined, position: undefined, where: undefined, schema: undefined, table: undefined, column: undefined, dataType: undefined, constraint: undefined };

test("Postgres: the error each driver throws reads as one, with the server's fields under one name each", async () => {
  const cases: [string, Error, Record<string, unknown> | undefined][] = [
    [
      "pg (and pg-promise, Neon's Pool and PGlite, whose class name is minified)",
      thrown(`duplicate key value violates unique constraint "t_email_key"`, { length: 183, name: "error", severity: "ERROR", code: "23505", detail: "Key (email)=(a) already exists.", schema: "rs_probe", table: "t", constraint: "t_email_key", file: "nbtinsert.c", line: "673", routine: "_bt_check_unique" }),
      { ...PG_NONE, message: `duplicate key value violates unique constraint "t_email_key"`, code: "23505", detail: "Key (email)=(a) already exists.", schema: "rs_probe", table: "t", constraint: "t_email_key" },
    ],
    [
      "postgres.js, which names the fields as the protocol does",
      thrown(`null value in column "email" of relation "t" violates not-null constraint`, { name: "PostgresError", severity_local: "ERROR", severity: "ERROR", code: "23502", detail: "Failing row contains (3, null, 1, null).", schema_name: "rs_probe", table_name: "t", column_name: "email", file: "execMain.c", line: "2219", routine: "ReportNotNullViolationError", query: "insert …" }),
      { ...PG_NONE, message: `null value in column "email" of relation "t" violates not-null constraint`, code: "23502", detail: "Failing row contains (3, null, 1, null).", schema: "rs_probe", table: "t", column: "email" },
    ],
    [
      "postgres.js 3 on a domain, whose type is `data type_name`",
      thrown(`value for domain rs_probe.positive violates check constraint "positive_check"`, { severity: "ERROR", code: "23514", schema_name: "rs_probe", "data type_name": "positive", constraint_name: "positive_check" }),
      { ...PG_NONE, message: `value for domain rs_probe.positive violates check constraint "positive_check"`, code: "23514", schema: "rs_probe", dataType: "positive", constraint: "positive_check" },
    ],
    [
      "postgres.js 4 on a domain, whose type is `data_type_name`",
      thrown(`value for domain rs_probe.positive violates check constraint "positive_check"`, { severity: "ERROR", code: "23514", schema_name: "rs_probe", data_type_name: "positive", constraint_name: "positive_check" }),
      { ...PG_NONE, message: `value for domain rs_probe.positive violates check constraint "positive_check"`, code: "23514", schema: "rs_probe", dataType: "positive", constraint: "positive_check" },
    ],
    [
      "Bun.sql, which keeps the SQLSTATE in errno and its own stack's column in column",
      thrown(`duplicate key value violates unique constraint "t_email_key"`, { name: "PostgresError", code: "ERR_POSTGRES_SERVER_ERROR", errno: "23505", detail: "Key (email)=(a) already exists.", severity: "ERROR", schema: "rs_probe", table: "t", constraint: "t_email_key", line: "673", column: 27 }),
      { ...PG_NONE, message: `duplicate key value violates unique constraint "t_email_key"`, code: "23505", detail: "Key (email)=(a) already exists.", schema: "rs_probe", table: "t", constraint: "t_email_key" },
    ],
    [
      "Bun.sql, where the server sent the column",
      thrown(`null value in column "email" of relation "t" violates not-null constraint`, { code: "ERR_POSTGRES_SERVER_ERROR", errno: "23502", severity: "ERROR", schema: "rs_probe", table: "t", column: "email", line: "2219" }),
      { ...PG_NONE, message: `null value in column "email" of relation "t" violates not-null constraint`, code: "23502", schema: "rs_probe", table: "t", column: "email" },
    ],
    [
      "Drizzle's driver, which names the fields as pg does, on a domain",
      thrown(`value for domain rs_probe.positive violates check constraint "positive_check"`, { name: "PgError", severityLocal: "ERROR", severity: "ERROR", code: "23514", schema: "rs_probe", dataType: "positive", constraint: "positive_check", file: "execExprInterp.c", line: "4209", routine: "ExecEvalConstraintCheck" }),
      { ...PG_NONE, message: `value for domain rs_probe.positive violates check constraint "positive_check"`, code: "23514", schema: "rs_probe", dataType: "positive", constraint: "positive_check" },
    ],
    [
      "a syntax error, its position a number",
      thrown(`syntax error at or near "selec"`, { name: "error", severity: "ERROR", code: "42601", position: "1" }),
      { ...PG_NONE, message: `syntax error at or near "selec"`, code: "42601", position: 1 },
    ],
    [
      "a code a function raised, which Postgres does not define",
      thrown("custom", { severity: "ERROR", code: "U0001", detail: "d", where: "PL/pgSQL function rs_probe.boom() line 1 at RAISE" }),
      { ...PG_NONE, message: "custom", code: "U0001", detail: "d", where: "PL/pgSQL function rs_probe.boom() line 1 at RAISE" },
    ],
    ["a refused connection", thrown("connect ECONNREFUSED 127.0.0.1:1", { errno: -61, code: "ECONNREFUSED", syscall: "connect" }), undefined],
    ["a broken pipe, whose code looks like a SQLSTATE", thrown("write EPIPE", { errno: -32, code: "EPIPE", syscall: "write" }), undefined],
    ["Bun.sql's refused connection", thrown("Failed to connect", { name: "PostgresError", code: "ERR_POSTGRES_CONNECTION_REFUSED" }), undefined],
    ["postgres.js's closed connection", thrown("write CONNECTION_CLOSED 127.0.0.1:5432", { code: "CONNECTION_CLOSED", errno: "CONNECTION_CLOSED" }), undefined],
  ];
  for (const [label, error, expected] of cases) {
    const read = await readPostgresError(error);
    if (expected === undefined) {
      assert.equal(read, undefined, label);
      continue;
    }
    assert.deepEqual(fields(read), expected, label);
    assert.equal(read!.cause, error, label);
  }
});

const MY_NONE = { key: undefined, constraint: undefined, table: undefined, column: undefined };

test("MySQL: the error each driver throws reads as one, named from MySQL's own list, with what its message names", async () => {
  const cases: [string, Error, Record<string, unknown> | undefined][] = [
    [
      "mysql2",
      thrown("Duplicate entry 'a' for key 't.email'", { code: "ER_DUP_ENTRY", errno: 1062, sqlState: "23000", sqlMessage: "Duplicate entry 'a' for key 't.email'", sql: "insert …" }),
      { ...MY_NONE, message: "Duplicate entry 'a' for key 't.email'", name: "ER_DUP_ENTRY", errno: 1062, sqlState: "23000", key: "t.email" },
    ],
    [
      "mariadb, whose message has a header of its own",
      thrown("(conn:111, no: 1452, SQLState: 23000) Cannot add or update a child row: a foreign key constraint fails (`rs_probe`.`t`, CONSTRAINT `t_pid` FOREIGN KEY (`pid`) REFERENCES `parent` (`id`))\nsql: insert … - parameters:[]", {
        name: "SqlError",
        sqlMessage: "Cannot add or update a child row: a foreign key constraint fails (`rs_probe`.`t`, CONSTRAINT `t_pid` FOREIGN KEY (`pid`) REFERENCES `parent` (`id`))",
        fatal: false,
        errno: 1452,
        sqlState: "23000",
        code: "ER_NO_REFERENCED_ROW_2",
      }),
      { ...MY_NONE, message: "Cannot add or update a child row: a foreign key constraint fails (`rs_probe`.`t`, CONSTRAINT `t_pid` FOREIGN KEY (`pid`) REFERENCES `parent` (`id`))", name: "ER_NO_REFERENCED_ROW_2", errno: 1452, sqlState: "23000", constraint: "t_pid", table: "t" },
    ],
    [
      "mariadb 2, which keeps the server's message in text",
      thrown("(conn=112, no: 1062, SQLState: 23000) Duplicate entry 'a' for key 't.email'\nsql: insert … - parameters:[]", { text: "Duplicate entry 'a' for key 't.email'", fatal: false, errno: 1062, sqlState: "23000", code: "ER_DUP_ENTRY" }),
      { ...MY_NONE, message: "Duplicate entry 'a' for key 't.email'", name: "ER_DUP_ENTRY", errno: 1062, sqlState: "23000", key: "t.email" },
    ],
    [
      "Bun.sql, which gives a name of its own",
      thrown("You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'selec 1' at line 1", { name: "MySQLError", code: "ERR_MYSQL_SYNTAX_ERROR", errno: 1064, sqlState: "42000" }),
      { ...MY_NONE, message: "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'selec 1' at line 1", name: "ER_PARSE_ERROR", errno: 1064, sqlState: "42000" },
    ],
    [
      "@planetscale/database, which writes the number and the state into the message",
      thrown("Duplicate entry 'taken' for key 'uniq.PRIMARY' (errno 1062) (sqlstate 23000) during query: insert into uniq (k) values ('taken')", { name: "DatabaseError", status: 400, body: { message: "…", code: "UNKNOWN" } }),
      { ...MY_NONE, message: "Duplicate entry 'taken' for key 'uniq.PRIMARY'", name: "ER_DUP_ENTRY", errno: 1062, sqlState: "23000", key: "uniq.PRIMARY" },
    ],
    [
      "@planetscale/database on PlanetScale itself, behind Vitess's prefix",
      thrown(`target: app.-.primary: vttablet: rpc error: code = AlreadyExists desc = Duplicate entry '1' for key 'users.PRIMARY' (errno 1062) (sqlstate 23000) (CallerID: planetscale-admin): Sql: "insert into users(id) values (:vtg1 /* INT64 */)", BindVars: {REDACTED}`, { name: "DatabaseError", status: 400, body: { code: "UNKNOWN" } }),
      { ...MY_NONE, message: "Duplicate entry '1' for key 'users.PRIMARY'", name: "ER_DUP_ENTRY", errno: 1062, sqlState: "23000", key: "users.PRIMARY" },
    ],
    [
      "a number a signal statement set, which MySQL does not define",
      thrown("custom", { errno: 5001, sqlState: "45000", sqlMessage: "custom" }),
      { ...MY_NONE, message: "custom", name: undefined, errno: 5001, sqlState: "45000" },
    ],
    ["a check", thrown("Check constraint 'n_positive' is violated.", { code: "ER_CHECK_CONSTRAINT_VIOLATED", errno: 3819, sqlState: "HY000", sqlMessage: "Check constraint 'n_positive' is violated." }), { ...MY_NONE, message: "Check constraint 'n_positive' is violated.", name: "ER_CHECK_CONSTRAINT_VIOLATED", errno: 3819, sqlState: "HY000", constraint: "n_positive" }],
    ["a null", thrown("Column 'email' cannot be null", { errno: 1048, sqlState: "23000", sqlMessage: "Column 'email' cannot be null" }), { ...MY_NONE, message: "Column 'email' cannot be null", name: "ER_BAD_NULL_ERROR", errno: 1048, sqlState: "23000", column: "email" }],
    ["a missing value", thrown("Field 'email' doesn't have a default value", { errno: 1364, sqlState: "HY000", sqlMessage: "Field 'email' doesn't have a default value" }), { ...MY_NONE, message: "Field 'email' doesn't have a default value", name: "ER_NO_DEFAULT_FOR_FIELD", errno: 1364, sqlState: "HY000", column: "email" }],
    ["a value too long", thrown("Data too long for column 'email' at row 1", { errno: 1406, sqlState: "22001", sqlMessage: "Data too long for column 'email' at row 1" }), { ...MY_NONE, message: "Data too long for column 'email' at row 1", name: "ER_DATA_TOO_LONG", errno: 1406, sqlState: "22001", column: "email" }],
    ["a value that holds the words of the message, which names its column last", thrown("Incorrect integer value: 'x' for column 'zz' for column 'n' at row 1", { errno: 1366, sqlState: "HY000", sqlMessage: "Incorrect integer value: 'x' for column 'zz' for column 'n' at row 1" }), { ...MY_NONE, message: "Incorrect integer value: 'x' for column 'zz' for column 'n' at row 1", name: "ER_TRUNCATED_WRONG_VALUE_FOR_FIELD", errno: 1366, sqlState: "HY000", column: "n" }],
    ["a cast out of range, which names no column", thrown("Out of range value for column '(null)' at row 1", { errno: 1264, sqlState: "22003", sqlMessage: "Out of range value for column '(null)' at row 1" }), { ...MY_NONE, message: "Out of range value for column '(null)' at row 1", name: "ER_WARN_DATA_OUT_OF_RANGE", errno: 1264, sqlState: "22003" }],
    ["mysql2's refused connection", thrown("connect ECONNREFUSED 127.0.0.1:1", { errno: -61, code: "ECONNREFUSED", syscall: "connect", fatal: true }), undefined],
    ["mariadb's refused connection, which has a state", thrown("connect ECONNREFUSED 127.0.0.1:1", { errno: -61, code: "ECONNREFUSED", fatal: true, sqlState: "HY000" }), undefined],
    ["mariadb's own error", thrown("(conn:-1, no: 45001, SQLState: 08S01) Cannot execute new commands: connection closed", { sqlMessage: "Cannot execute new commands: connection closed", fatal: true, errno: 45001, sqlState: "08S01", code: "ER_CONNECTION_ALREADY_CLOSED" }), undefined],
    ["mysql2's lost connection", thrown("Connection lost: The server closed the connection.", { code: "PROTOCOL_CONNECTION_LOST", fatal: true }), undefined],
  ];
  for (const [label, error, expected] of cases) {
    const read = await readMysqlError(error);
    if (expected === undefined) {
      assert.equal(read, undefined, label);
      continue;
    }
    // The error carries its number, and MySQL's list names it.
    const { name, ...rest } = expected as Record<string, unknown>;
    assert.deepEqual(fields(read), rest, label);
    assert.equal(mysqlErrors[read!.errno], name, label);
    assert.equal(read!.cause, error, label);
  }
});

const SQ_NONE = { table: undefined, columns: undefined, constraint: undefined };

test("SQLite: the error each driver throws reads as one, its most specific code named and numbered, with what its message names", () => {
  const cases: [string, Error, Record<string, unknown> | undefined][] = [
    ["better-sqlite3, which names the extended code", thrown("UNIQUE constraint failed: t.id", { code: "SQLITE_CONSTRAINT_PRIMARYKEY" }), { ...SQ_NONE, message: "UNIQUE constraint failed: t.id", code: "SQLITE_CONSTRAINT_PRIMARYKEY", errcode: 1555, table: "t", columns: ["id"] }],
    ["bun:sqlite and Bun.sql, which name and number it", thrown("UNIQUE constraint failed: t.email", { name: "SQLiteError", code: "SQLITE_CONSTRAINT_UNIQUE", errno: 2067, byteOffset: -1 }), { ...SQ_NONE, message: "UNIQUE constraint failed: t.email", code: "SQLITE_CONSTRAINT_UNIQUE", errcode: 2067, table: "t", columns: ["email"] }],
    ["node:sqlite, which numbers it", thrown("UNIQUE constraint failed: index 't_lower'", { code: "ERR_SQLITE_ERROR", errcode: 2067, errstr: "constraint failed" }), { ...SQ_NONE, message: "UNIQUE constraint failed: index 't_lower'", code: "SQLITE_CONSTRAINT_UNIQUE", errcode: 2067, constraint: "t_lower" }],
    ["a unique constraint of two columns", thrown("UNIQUE constraint failed: t.a, t.b", { code: "ERR_SQLITE_ERROR", errcode: 2067 }), { ...SQ_NONE, message: "UNIQUE constraint failed: t.a, t.b", code: "SQLITE_CONSTRAINT_UNIQUE", errcode: 2067, table: "t", columns: ["a", "b"] }],
    ["a null", thrown("NOT NULL constraint failed: t.email", { code: "ERR_SQLITE_ERROR", errcode: 1299 }), { ...SQ_NONE, message: "NOT NULL constraint failed: t.email", code: "SQLITE_CONSTRAINT_NOTNULL", errcode: 1299, table: "t", columns: ["email"] }],
    ["a named check", thrown("CHECK constraint failed: n_positive", { code: "ERR_SQLITE_ERROR", errcode: 275 }), { ...SQ_NONE, message: "CHECK constraint failed: n_positive", code: "SQLITE_CONSTRAINT_CHECK", errcode: 275, constraint: "n_positive" }],
    ["a check with no name, which SQLite names by its expression", thrown("CHECK constraint failed: m < 5", { code: "ERR_SQLITE_ERROR", errcode: 275 }), { ...SQ_NONE, message: "CHECK constraint failed: m < 5", code: "SQLITE_CONSTRAINT_CHECK", errcode: 275, constraint: "m < 5" }],
    ["a value a strict table refuses", thrown("cannot store TEXT value in INTEGER column s.x", { code: "ERR_SQLITE_ERROR", errcode: 3091 }), { ...SQ_NONE, message: "cannot store TEXT value in INTEGER column s.x", code: "SQLITE_CONSTRAINT_DATATYPE", errcode: 3091, table: "s", columns: ["x"] }],
    ["a trigger's raise()", thrown("custom", { code: "ERR_SQLITE_ERROR", errcode: 1811 }), { ...SQ_NONE, message: "custom", code: "SQLITE_CONSTRAINT_TRIGGER", errcode: 1811 }],
    ["a foreign key, which SQLite does not name", thrown("FOREIGN KEY constraint failed", { code: "SQLITE_CONSTRAINT_FOREIGNKEY" }), { ...SQ_NONE, message: "FOREIGN KEY constraint failed", code: "SQLITE_CONSTRAINT_FOREIGNKEY", errcode: 787 }],
    ["a syntax error", thrown(`near "selec": syntax error`, { code: "ERR_SQLITE_ERROR", errcode: 1, errstr: "SQL logic error" }), { ...SQ_NONE, message: `near "selec": syntax error`, code: "SQLITE_ERROR", errcode: 1 }],
    [
      "libsql 0.17 and later, which name the primary code and the extended one beside it, and start the message with the code",
      thrown("SQLITE_CONSTRAINT: CHECK constraint failed: n_positive", { code: "SQLITE_CONSTRAINT", extendedCode: "SQLITE_CONSTRAINT_CHECK", rawCode: 275, name: "LibsqlError" }),
      { ...SQ_NONE, message: "CHECK constraint failed: n_positive", code: "SQLITE_CONSTRAINT_CHECK", errcode: 275, constraint: "n_positive" },
    ],
    ["libsql before 0.17, which names the extended code", thrown("SQLITE_CONSTRAINT_FOREIGNKEY: FOREIGN KEY constraint failed", { code: "SQLITE_CONSTRAINT_FOREIGNKEY", rawCode: 787, name: "LibsqlError" }), { ...SQ_NONE, message: "FOREIGN KEY constraint failed", code: "SQLITE_CONSTRAINT_FOREIGNKEY", errcode: 787 }],
    ["sqlite3 and the sqlite package, which give only the primary code", thrown("SQLITE_CONSTRAINT: UNIQUE constraint failed: index 't_lower'", { errno: 19, code: "SQLITE_CONSTRAINT" }), { ...SQ_NONE, message: "UNIQUE constraint failed: index 't_lower'", code: "SQLITE_CONSTRAINT", errcode: 19, constraint: "t_lower" }],
    ["D1, which writes the codes into the message", thrown("D1_ERROR: NOT NULL constraint failed: t.email: SQLITE_CONSTRAINT (extended: SQLITE_CONSTRAINT_NOTNULL)"), { ...SQ_NONE, message: "NOT NULL constraint failed: t.email", code: "SQLITE_CONSTRAINT_NOTNULL", errcode: 1299, table: "t", columns: ["email"] }],
    ["a Durable Object, which writes them there too", thrown(`near "selec": syntax error at offset 0: SQLITE_ERROR`), { ...SQ_NONE, message: `near "selec": syntax error at offset 0`, code: "SQLITE_ERROR", errcode: 1 }],
    ["Turso's engine from 0.8, which gives no code", thrown("step failed: NOT NULL constraint failed: t.email", { code: "GenericFailure" }), { ...SQ_NONE, message: "NOT NULL constraint failed: t.email", code: undefined, errcode: undefined }],
    ["Turso's engine before 0.8, which gives the primary code's number", thrown("step failed: Runtime error: UNIQUE constraint failed: uniq.k (19)", { code: "GenericFailure" }), { ...SQ_NONE, message: "UNIQUE constraint failed: uniq.k", code: "SQLITE_CONSTRAINT", errcode: 19, table: "uniq", columns: ["k"] }],
    ["SQLite Wasm, which writes the code's name and number before the message and keeps the number", thrown("SQLITE_CONSTRAINT_UNIQUE: sqlite3 result code 2067: UNIQUE constraint failed: t.email", { name: "SQLite3Error", resultCode: 2067 }), { ...SQ_NONE, message: "UNIQUE constraint failed: t.email", code: "SQLITE_CONSTRAINT_UNIQUE", errcode: 2067, table: "t", columns: ["email"] }],
    ["SQLite Wasm's syntax error", thrown(`SQLITE_ERROR: sqlite3 result code 1: near "selec": syntax error`, { name: "SQLite3Error", resultCode: 1 }), { ...SQ_NONE, message: `near "selec": syntax error`, code: "SQLITE_ERROR", errcode: 1 }],
    ["sql.js from 1.17.0, which names the extended code and keeps its number", thrown("UNIQUE constraint failed: t.email", { code: "SQLITE_CONSTRAINT_UNIQUE", errcode: 2067 }), { ...SQ_NONE, message: "UNIQUE constraint failed: t.email", code: "SQLITE_CONSTRAINT_UNIQUE", errcode: 2067, table: "t", columns: ["email"] }],
    ["sql.js's syntax error", thrown(`near "selec": syntax error`, { code: "SQLITE_ERROR", errcode: 1 }), { ...SQ_NONE, message: `near "selec": syntax error`, code: "SQLITE_ERROR", errcode: 1 }],
    ["better-sqlite3's closed database", thrown("The database connection is not open", {}, TypeError), undefined],
    ["SQLite Wasm's own error, which numbers itself SQLITE_ERROR", thrown("DB has been closed.", { name: "SQLite3Error", resultCode: 1 }), undefined],
    ["node:sqlite's closed database", thrown("database is not open", { code: "ERR_INVALID_STATE" }), undefined],
    ["D1's lost connection", thrown("D1_ERROR: Network connection lost."), undefined],
    ["Turso's own error", thrown("database is closed", { code: "GenericFailure" }), undefined],
  ];
  for (const [label, error, expected] of cases) {
    const read = readSqliteError(error);
    if (expected === undefined) {
      assert.equal(read, undefined, label);
      continue;
    }
    assert.deepEqual(fields(read), expected, label);
    assert.equal(read!.cause, error, label);
  }
});

test("try resolves to the value or to the database's error, and rejects with every other error, as run does", async () => {
  const unique = thrown(`duplicate key value violates unique constraint "users_email_key"`, { severity: "ERROR", code: "23505", table: "users", constraint: "users_email_key" });
  const refused = thrown("connect ECONNREFUSED 127.0.0.1:1", { errno: -61, code: "ECONNREFUSED" });
  const answering = (rows: unknown[]) => (pgPool(async () => ({ rows })));
  const failing = (error: Error) => (pgPool(async () => Promise.reject(error)));
  const many = defineQuery<{ id: number }, { id: number }, "many", "postgres">({ dialect: "postgres", ...handWritten("select id from users where id = :id", "postgres"), cardinality: "many" });
  const one = defineQuery<{ id: number }, { id: number }, "one", "postgres">({ dialect: "postgres", ...handWritten("select id from users where id = :id", "postgres"), cardinality: "one", source: "get_user.sql" });

  const ok = await many.try(answering([{ id: 1 }]), { id: 1 });
  assert.deepEqual(ok, { value: [{ id: 1 }] });
  assert.ok(!("error" in ok));
  const failed = await many.try(failing(unique), { id: 1 });
  assert.ok(failed.error);
  assert.equal(failed.error.code, "23505");
  assert.ok(!("condition" in failed.error), "the condition name is postgresErrors[code], never on the error");
  assert.equal(postgresErrors[failed.error.code], "unique_violation");
  assert.equal(failed.error.constraint, "users_email_key");
  assert.equal(failed.error.cause, unique);
  assert.ok(!("value" in failed));
  // A refused connection, and a row count the analysis got wrong, are not the database's.
  await assert.rejects(many.try(failing(refused), { id: 1 }), (e) => e === refused);
  await assert.rejects(one.try(answering([]), { id: 1 }), /^Error: get_user\.sql: Expected exactly one row, got 0$/);
  // A value Reylo refuses rejects with Reylo's own error, and never reaches the client.
  await assert.rejects(many.try(answering([]), 1 as never), /The parameters must be an object/);
});

test("trySync returns the value or the database's error on a synchronous SQLite client, and throws every other error", () => {
  const db = new DatabaseSync(":memory:");
  db.exec("create table users (id integer primary key, email text unique not null)");
  const insert = defineQuery<{ email: string | null }, never, "none", "sqlite">({ dialect: "sqlite", ...handWritten("insert into users (email) values (:email)", "sqlite"), cardinality: "none" });
  const get = defineQuery<{ id: number }, { id: number }, "one", "sqlite">({ dialect: "sqlite", ...handWritten("select id from users where id = :id", "sqlite"), cardinality: "one" });
  try {
    assert.deepEqual(insert.trySync(db, { email: "a" }), { value: undefined });
    const unique = insert.trySync(db, { email: "a" });
    assert.ok(unique.error);
    assert.deepEqual(fields(unique.error), { message: "UNIQUE constraint failed: users.email", code: "SQLITE_CONSTRAINT_UNIQUE", errcode: 2067, table: "users", columns: ["email"], constraint: undefined });
    assert.equal(insert.trySync(db, { email: null }).error?.code, "SQLITE_CONSTRAINT_NOTNULL");
    assert.deepEqual(get.trySync(db, { id: 1 }), { value: { id: 1 } });
    assert.throws(() => get.trySync(db, { id: 2 }), /^Error: Expected exactly one row, got 0$/);
    // A closed database is the driver's own error.
    db.close();
    const fresh = defineQuery<{}, { n: number }, "one", "sqlite">({ dialect: "sqlite", sql: "select 1 as n", params: [], cardinality: "one" });
    assert.throws(() => fresh.trySync(db), /database is not open/);
  } finally {
    if (db.isOpen) db.close();
  }
});

test("Postgres: try reads each constraint, the syntax error's position and a function's own code, on pg and postgres.js", { skip: pgLive }, async () => {
  const pg = driver("pg");
  const own = await postgresDatabase("reylo_try");
  const url = new URL(own.url);
  const sql = own.sql;
  const client = new pg.Client({ connectionString: url.href });
  await client.connect();
  try {
    await sql.unsafe(`
      create domain positive as int check (value > 0);
      create table parents (id int primary key);
      create table users (id int primary key, email text not null constraint users_email_key unique, age positive, parent int references parents (id), constraint adult check (age >= 18));
      create function boom() returns int language plpgsql as $$ begin raise exception 'custom' using errcode = 'U0001'; end $$;
      insert into users (id, email, age) values (1, 'a', 20);
    `);
    const write = (statement: string) => defineQuery({ dialect: "postgres", sql: statement, params: [] });
    const cases: [string, Record<string, unknown>][] = [
      ["insert into users (id, email, age) values (2, 'a', 20)", { code: "23505", schema: "public", table: "users", column: undefined, constraint: "users_email_key", detail: "Key (email)=(a) already exists." }],
      ["insert into users (id, email, age) values (3, null, 20)", { code: "23502", schema: "public", table: "users", column: "email", constraint: undefined }],
      ["insert into users (id, email, age, parent) values (4, 'b', 20, 9)", { code: "23503", table: "users", constraint: "users_parent_fkey" }],
      ["insert into users (id, email, age) values (5, 'c', 17)", { code: "23514", table: "users", constraint: "adult" }],
      ["insert into users (id, email, age) values (6, 'd', -1)", { code: "23514", dataType: "positive", constraint: "positive_check" }],
      // `frm` reads as the column's alias, so the error is at `users`.
      ["select 1 frm users", { code: "42601", position: 14 }],
      ["select boom()", { code: "U0001", where: "PL/pgSQL function boom() line 1 at RAISE" }],
    ];
    for (const [statement, expected] of cases) {
      for (const [driver, db] of [["postgres.js", sql], ["pg", client]] as const) {
        const result = await write(statement).try(db);
        assert.ok(result.error, `${driver}: ${statement}`);
        assert.equal(result.error.severity, "ERROR");
        assert.deepEqual(Object.fromEntries(Object.keys(expected).map((k) => [k, (result.error as unknown as Record<string, unknown>)[k]])), expected, `${driver}: ${statement}`);
      }
    }
  } finally {
    await client.end();
    await own.drop();
  }
});

test("Postgres: { savepoint: true } leaves the transaction usable after the error try returns or run throws, on every client that holds one, and refuses a pool", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_savepoint");
  const sql = own.sql;
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  const pool = new pg.Pool({ connectionString: own.url, max: 2 });
  const postgres3 = driver("postgres-3")(own.url, { max: 1, onnotice: () => {} });
  const { PGlite } = driver("@electric-sql/pglite");
  const lite = new PGlite();
  const knex = driver("knex")({ client: "pg", connection: own.url, pool: { min: 0, max: 1 } });
  await client.connect();
  const setup = "create table members (team int, member int, primary key (team, member)); create table activity (team int, member int)";
  try {
    await sql.unsafe(setup);
    await lite.exec(setup);
    const add = defineQuery<{ team: number; member: number }, never, "none", "postgres">({ dialect: "postgres", ...handWritten("insert into members (team, member) values (:team, :member)", "postgres"), cardinality: "none" });
    const record = defineQuery<{ team: number; member: number }, never, "none", "postgres">({ dialect: "postgres", ...handWritten("insert into activity (team, member) values (:team, :member)", "postgres"), cardinality: "none" });
    const count = defineQuery<{}, number, "one", "postgres">({ dialect: "postgres", sql: "select count(*)::int as n from activity", params: [], cardinality: "one", value: true });
    // One invite: a duplicate member is an outcome the transaction carries on after.
    const invite = async (tx: PostgresClient, team: number) => {
      assert.deepEqual(await add.try(tx, { team, member: 1 }, { savepoint: true }), { value: undefined });
      const again = await add.try(tx, { team, member: 1 }, { savepoint: true });
      assert.equal(again.error?.code, "23505");
      assert.equal(again.error?.constraint, "members_pkey");
      await assert.rejects(add.run(tx, { team, member: 1 }, { savepoint: true }), (e: any) => (e.code ?? e.errno) === "23505" || e.cause?.code === "23505");
      await record.run(tx, { team, member: 1 });
    };
    const transactions: [string, () => Promise<unknown>][] = [
      ["pg", async () => {
        await client.query("begin");
        await invite(client, 1);
        await client.query("commit");
      }],
      // postgres.js rejects begin() with any statement that failed in the transaction, unless it failed in a savepoint().
      ["postgres.js 4", () => sql.begin((tx: PostgresClient) => invite(tx, 2))],
      ["postgres.js 3", () => postgres3.begin((tx: PostgresClient) => invite(tx, 3))],
      ["postgres.js, in a savepoint of its own", () => sql.begin((tx: any) => tx.savepoint((sp: PostgresClient) => invite(sp, 4)))],
      ["Drizzle over postgres.js", () => driver("drizzle-orm/postgres-js").drizzle({ client: sql }).transaction((tx: PostgresClient) => invite(tx, 5))],
      ["Drizzle over pg", () => driver("drizzle-orm/node-postgres").drizzle({ client: pool }).transaction((tx: PostgresClient) => invite(tx, 6))],
      ["Knex over pg", () => knex.transaction((trx: PostgresClient) => invite(trx, 7))],
    ];
    for (const [label, run] of transactions) {
      await run().catch((error) => assert.fail(`${label}: ${error.stack}`));
    }
    assert.equal(await count.run(sql), transactions.length);
    await lite.transaction((tx: PostgresClient) => invite(tx, 8));
    assert.equal(await count.run(lite), 1);
    // Calls started at once on one transaction take their savepoints in turn: a rollback undoes
    // every statement since its savepoint, so one inside another's would undo that one's write.
    const members = defineQuery<{ team: number }, number, "one", "postgres">({ dialect: "postgres", ...handWritten("select count(*)::int as n from members where team = :team", "postgres"), cardinality: "one", value: true });
    const many = async (tx: PostgresClient, team: number) => {
      await add.run(tx, { team, member: 1 });
      const results = await Promise.all([1, 2, 3, 1, 4, 5].map((member) => add.try(tx, { team, member }, { savepoint: true })));
      assert.deepEqual(results.map((r) => r.error?.code ?? "added"), ["23505", "added", "added", "23505", "added", "added"]);
    };
    await client.query("begin");
    await many(client, 20);
    await client.query("commit");
    await sql.begin((tx: PostgresClient) => many(tx, 21));
    for (const team of [20, 21]) assert.equal(await members.run(sql, { team }), 5);
    // A call waiting for its turn stops waiting once its signal aborts, and sends nothing.
    const slow = defineQuery<{}, never, "none", "postgres">({ dialect: "postgres", sql: "select pg_sleep(0.6)", params: [], cardinality: "none" });
    await client.query("begin");
    const started = Date.now();
    const running = slow.try(client, {}, { savepoint: true });
    await assert.rejects(add.try(client, { team: 30, member: 1 }, { savepoint: true, signal: AbortSignal.timeout(50) }), (e) => e instanceof Error && e.name === "TimeoutError");
    assert.ok(Date.now() - started < 400, "rejected while the call ahead still ran");
    assert.deepEqual(await running, { value: undefined });
    await client.query("commit");
    assert.equal(await members.run(sql, { team: 30 }), 0);
    // A savepoint the transaction can't take, as one an earlier error aborted, is never the statement's error.
    for (const [label, begin] of [["pg", (f: (tx: PostgresClient) => Promise<void>) => client.query("begin").then(() => f(client)).finally(() => client.query("rollback"))], ["postgres.js", (f: (tx: PostgresClient) => Promise<void>) => sql.begin(f).catch(() => {})]] as const) {
      await begin(async (tx) => {
        assert.ok((await add.try(tx, { team: 1, member: 1 })).error);
        await assert.rejects(add.try(tx, { team: 1, member: 2 }, { savepoint: true }), { name: "SavepointError", message: /^The savepoint before the statement failed: current transaction is aborted/ }, label);
      });
    }
    // Outside a transaction there is no savepoint to take: a pool runs each statement on its own.
    for (const [label, db] of [["pg's Pool", pool], ["postgres.js's sql", sql], ["a Knex instance", knex], ["a pg Client outside a transaction", client]] as const) {
      for (const method of ["try", "run"] as const) {
        await assert.rejects((add[method] as Function)(db, { team: 9, member: 1 }, { savepoint: true }), { name: "SavepointError", message: /needs a transaction/ }, `${label}: ${method}`);
      }
    }
    assert.equal(await count.run(sql), transactions.length);
  } finally {
    await client.end();
    await pool.end();
    await postgres3.end();
    await knex.destroy();
    await lite.close();
    await own.drop();
  }
});

test("the option savepoint takes a boolean, on every database but ClickHouse, which has no transactions", async () => {
  const pg = defineQuery<{}, never, "none", "postgres">({ dialect: "postgres", sql: "select 1", params: [], cardinality: "none" });
  const lite = defineQuery<{}, never, "none", "sqlite">({ dialect: "sqlite", sql: "select 1", params: [], cardinality: "none" });
  const house = defineQuery<{}, never, "none", "clickhouse">({ dialect: "clickhouse", sql: "select 1", params: [], cardinality: "none" });
  const never = pgPool(async () => assert.fail("nothing is sent"));
  // @ts-expect-error ClickHouse has no transactions.
  await assert.rejects(house.try({} as never, {}, { savepoint: true }), /The option savepoint needs a transaction, and ClickHouse has none\./);
  // @ts-expect-error A boolean.
  await assert.rejects(pg.try(never, {}, { savepoint: "yes" }), /The option savepoint takes a boolean; got string\./);
  await assert.rejects(pg.run(never, {}, { other: true } as never), /The options after the parameters take signal and savepoint; got "other"\./);
  // The synchronous methods take a savepoint and no signal.
  const db = new DatabaseSync(":memory:");
  // @ts-expect-error No signal.
  assert.throws(() => lite.runSync(db, {}, { signal: new AbortController().signal }), /\.runSync\(\) takes no signal: only \.run\(\) and \.try\(\) do\./);
  assert.throws(() => lite.trySync(db, {}, { other: true } as never), /The options after the parameters take savepoint alone; got "other"\./);
  db.exec("begin");
  assert.deepEqual(lite.trySync(db, {}, { savepoint: true }), { value: undefined });
  db.close();
  // An option among the parameters of a statement that takes none of its name is refused, never run without its savepoint.
  await assert.rejects(pg.try(never, { savepoint: true } as never), /The statement takes no parameter named savepoint: pass it in the options after the parameters, as \.run\(db, \{\}, \{ savepoint: true \}\)\./);
  assert.throws(() => lite.trySync(new DatabaseSync(":memory:"), { savepoint: true } as never), /The statement takes no parameter named savepoint/);
  // On Postgres, which never ends a transaction on an error, a rollback to the savepoint that fails is the call's error, never the statement's.
  const sent: string[] = [];
  const check = Object.assign(new Error('new row for relation "m" violates check constraint "m_a_check"'), { severity: "ERROR", code: "23514", constraint: "m_a_check" });
  const failing = pgPool(async (text: string) => {
    sent.push(text.split(" ").slice(0, 3).join(" "));
    if (text.startsWith("savepoint")) return { rows: [] };
    if (text.startsWith("rollback")) throw new Error("Connection terminated");
    throw check;
  });
  await assert.rejects(pg.try(failing, {}, { savepoint: true }), (e: any) => e.name === "SavepointError" && /failed \(new row for relation "m" violates check constraint "m_a_check"\) failed too: Connection terminated/.test(e.message));
  assert.deepEqual(sent.map((t) => t.split(" ")[0]), ["savepoint", "select", "rollback"]);
  // The function .bindClient() returns takes none.
  await assert.rejects((pg.bindClient(never) as (...a: unknown[]) => Promise<unknown>)({}, { savepoint: true }), /takes the parameters alone/);
});

test("SQLite: { savepoint: true } undoes what a failed statement wrote, leaves the statement's error where the database ended the transaction, and on one connection outside a transaction is a transaction of its own", async () => {
  const Database = driver("better-sqlite3");
  const sqlite3 = driver("sqlite3");
  const { createClient } = driver("@libsql/client");
  const dir = mkdtempSync(join(tmpdir(), "reylo-savepoint-"));
  const setup = "create table m (a integer primary key)";
  const write = (sql: string) => defineQuery<{}, never, "none", "sqlite">({ dialect: "sqlite", sql, params: [], cardinality: "none" });
  const count = defineQuery<{}, number, "one", "sqlite">({ dialect: "sqlite", sql: "select count(*) as n from m", params: [], cardinality: "one", value: true, columns: [["n", "int"]] });
  // `or fail` keeps the rows a statement wrote before its error, which the savepoint takes back.
  const partial = write("insert or fail into m values (10), (1)");
  const one = write("insert into m values (1)");
  const ending = write("insert or rollback into m values (1)");
  const other = write("insert into m values (7)");
  const async3 = new sqlite3.Database(":memory:");
  const exec3 = (text: string) => new Promise<void>((resolve, reject) => async3.exec(text, (e: Error | null) => (e ? reject(e) : resolve())));
  for (const [label, db, exec, sync] of [
    ["node:sqlite", new DatabaseSync(":memory:"), undefined, true],
    ["better-sqlite3", new Database(":memory:"), undefined, true],
    ["sqlite3", async3, exec3, false],
  ] as const) {
    const run = async (text: string) => (exec ? await exec(text) : (db as any).exec(text));
    await run(setup);
    await run("begin");
    assert.deepEqual(await one.try(db, {}, { savepoint: true }), { value: undefined }, label);
    const failed = sync ? partial.trySync(db as never, {}, { savepoint: true }) : await partial.try(db, {}, { savepoint: true });
    assert.equal(failed.error?.code?.startsWith("SQLITE_CONSTRAINT"), true, label);
    assert.equal(await count.run(db), 1, `${label}: the row before the error is gone`);
    assert.ok((await partial.try(db)).error, label);
    assert.equal(await count.run(db), 2, `${label}: without a savepoint, it stays`);
    // The database rolled the whole transaction back, the savepoint with it: the error stands.
    assert.ok((await ending.try(db, {}, { savepoint: true })).error, label);
    assert.equal(await count.run(db), 0, label);
    // Outside a transaction the savepoint is a transaction of its own, which keeps its statement and nothing of a failed one.
    assert.deepEqual(await one.try(db, {}, { savepoint: true }), { value: undefined }, label);
    assert.ok((await partial.try(db, {}, { savepoint: true })).error, label);
    assert.equal(await count.run(db), 1, label);
    if (sync) {
      // A client that answers at once holds the savepoint's statements together, so a write sent beside them stays.
      const [dup] = await Promise.all([one.try(db, {}, { savepoint: true }), other.run(db)]);
      assert.ok(dup.error, label);
      assert.equal(await count.run(db), 2, `${label}: the write beside it stays`);
      (db as any).close();
    }
  }
  // Outside a transaction the release commits, so a deferred foreign key fails there: the error is the statement's, and no transaction is left open.
  await exec3("pragma foreign_keys = on; create table child (id integer references m (a) deferrable initially deferred)");
  const orphan = write("insert into child values (99)");
  assert.equal((await orphan.try(async3, {}, { savepoint: true })).error?.code?.startsWith("SQLITE_CONSTRAINT"), true);
  await exec3("begin; commit");
  const nodeDb = new DatabaseSync(":memory:");
  nodeDb.exec(`${setup}; pragma foreign_keys = on; create table child (id integer references m (a) deferrable initially deferred)`);
  assert.equal(orphan.trySync(nodeDb, {}, { savepoint: true }).error?.code?.startsWith("SQLITE_CONSTRAINT"), true);
  assert.equal(nodeDb.isTransaction, false);
  nodeDb.close();
  await new Promise((resolve) => async3.close(resolve));
  // A commit a reader on another connection holds up is the statement's error, and leaves no transaction for a later write to be lost in.
  const file = join(dir, "busy.db");
  const writer = new DatabaseSync(file, { timeout: 0 });
  writer.exec(setup);
  const reader = new DatabaseSync(file);
  reader.exec("begin; select * from m");
  assert.equal(one.trySync(writer, {}, { savepoint: true }).error?.code, "SQLITE_BUSY");
  assert.equal((await one.try(writer, {}, { savepoint: true })).error?.code, "SQLITE_BUSY");
  assert.equal(writer.isTransaction, false);
  reader.close();
  writer.close();
  // A Knex pool lends one connection for the whole of it, whatever else checks one out meanwhile.
  const knex = driver("knex")({ client: "better-sqlite3", connection: { filename: join(dir, "k.db") }, useNullAsDefault: true, pool: { min: 0, max: 2 } });
  try {
    await knex.raw(setup);
    const results = await Promise.all([one.try(knex, {}, { savepoint: true }), one.try(knex, {}, { savepoint: true }), knex.raw("select 1"), other.try(knex, {}, { savepoint: true })]);
    assert.deepEqual([results[0], results[1]].map((r) => r.error?.code ?? "added").sort(), ["SQLITE_CONSTRAINT_PRIMARYKEY", "added"]);
    assert.equal(results[3].error, undefined);
    assert.equal(await count.run(knex), 2);
    await knex.transaction(async (trx: any) => assert.ok((await partial.try(trx, {}, { savepoint: true })).error));
    assert.equal(await count.run(knex), 2);
  } finally {
    await knex.destroy();
  }
  // libSQL's client runs each statement on its own outside a transaction, so its savepoint is gone by the next.
  const client = createClient({ url: pathToFileURL(join(dir, "l.db")).href });
  try {
    await client.execute(setup);
    for (const method of ["try", "run"] as const) {
      await assert.rejects((one[method] as Function)(client, {}, { savepoint: true }), { name: "SavepointError", message: /needs a transaction/ }, method);
    }
    assert.equal(await count.run(client), 0);
    const tx = await client.transaction("write");
    assert.deepEqual(await one.try(tx, {}, { savepoint: true }), { value: undefined });
    assert.ok((await partial.try(tx, {}, { savepoint: true })).error);
    await tx.commit();
    assert.equal(await count.run(client), 1);
  } finally {
    client.close();
  }
});

test("MySQL: { savepoint: true } runs in a transaction's savepoint on mysql2 and mariadb, and refuses a pool and a connection outside a transaction, where MySQL keeps no savepoint", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_savepoint", "create table m (a int primary key)");
  const mysql = driver("mysql2/promise");
  const mariadb = driver("mariadb");
  const u = new URL(own.url);
  const options = { host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) };
  const conn = await mysql.createConnection(options);
  const pool = mysql.createPool({ ...options, connectionLimit: 2 });
  const maria = await mariadb.createConnection({ ...options, allowPublicKeyRetrieval: true });
  const write = (sql: string) => defineQuery<{}, never, "none", "mysql">({ dialect: "mysql", ...handWritten(sql, "mysql"), cardinality: "none" });
  try {
    for (const [label, db] of [["mysql2", conn], ["mariadb", maria]] as const) {
      await db.query("delete from m");
      await db.query("begin");
      assert.deepEqual(await write("insert into m values (1)").try(db, {}, { savepoint: true }), { value: undefined }, label);
      assert.equal((await write("insert into m values (2), (1)").try(db, {}, { savepoint: true })).error?.errno, 1062, label);
      await write("insert into m values (3)").run(db, {}, { savepoint: true });
      await db.query("commit");
      // DDL commits the transaction, and its savepoint with it: the statement ran, so the error is never returned as its own.
      await db.query("begin");
      await assert.rejects(write(`create table ddl_${label} (a int)`).try(db, {}, { savepoint: true }), { name: "SavepointError", message: /^The statement ran, and releasing its savepoint failed/ }, label);
      const [rows] = label === "mysql2" ? await db.query("select a from m order by a") : [await db.query("select a from m order by a")];
      assert.deepEqual([...rows].map((r: any) => r.a), [1, 3], label);
    }
    for (const [label, db] of [["a pool", pool], ["a connection outside a transaction", conn]] as const) {
      await assert.rejects(write("insert into m values (9)").try(db, {}, { savepoint: true }), { name: "SavepointError", message: /needs a transaction/ }, label);
    }
    const [rows] = await conn.query("select count(*) as n from m where a = 9");
    assert.equal(rows[0].n, 0, "the refused statement never ran");
  } finally {
    await conn.end();
    await pool.end();
    await maria.end();
    await own.drop();
  }
});

test("SQL Server: { savepoint: true } runs in a transaction's savepoint, leaves the statement's error where XACT_ABORT ended the transaction, and refuses a pool", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_savepoint", "create table m (a int primary key)");
  const write = (sql: string) => defineQuery<{}, never, "none", "sqlserver">({ dialect: "sqlserver", sql, params: [], cardinality: "none" });
  const count = async () => (await db.pool.request().query("select count(*) as n from m")).recordset[0].n;
  try {
    await assert.rejects(write("insert into m values (9)").try(db.pool, {}, { savepoint: true }), { name: "SavepointError", message: /needs a transaction/ });
    const tx = new db.mssql.Transaction(db.pool);
    await tx.begin();
    assert.deepEqual(await write("insert into m values (1)").try(tx, {}, { savepoint: true }), { value: undefined });
    assert.equal((await write("insert into m values (2); insert into m values (1)").try(tx, {}, { savepoint: true })).error?.number, 2627);
    await write("insert into m values (3)").run(tx, {}, { savepoint: true });
    await tx.commit();
    assert.deepEqual((await db.pool.request().query("select a from m order by a")).recordset.map((r: any) => r.a), [1, 3]);
    // With XACT_ABORT on, the error rolls the whole transaction back, and the savepoint with it.
    const aborting = new db.mssql.Transaction(db.pool);
    await aborting.begin();
    await new db.mssql.Request(aborting).batch("set xact_abort on");
    assert.equal((await write("insert into m values (1)").try(aborting, {}, { savepoint: true })).error?.number, 2627);
    await aborting.rollback().catch(() => {});
    assert.equal(await count(), 2);
  } finally {
    await db.drop();
  }
});

test("MySQL: try reads each constraint and a signal's own number, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const mysql = createRequire(join(DRIVERS, "mysql2", "package.json"))("mysql2/promise");
  const mariadb = createRequire(join(DRIVERS, "mariadb", "package.json"))("mariadb");
  const server = new URL(MYSQL!);
  const options = { host: server.hostname, port: Number(server.port), user: decodeURIComponent(server.username) || "root", password: decodeURIComponent(server.password) };
  const name = `reylo_try_${process.pid}`;
  const admin = await mysql.createConnection(options);
  await admin.query(`drop database if exists ${name}`);
  await admin.query(`create database ${name}`);
  const db = await mysql.createConnection({ ...options, database: name, multipleStatements: true });
  const maria = await mariadb.createConnection({ ...options, database: name, allowPublicKeyRetrieval: true });
  try {
    await db.query(`
      create table parents (id int primary key);
      create table users (id int primary key, email varchar(10) not null unique, age int, parent int, constraint adult check (age >= 18), constraint users_parent foreign key (parent) references parents (id));
      create procedure boom() signal sqlstate '45000' set mysql_errno = 5001, message_text = 'custom';
      insert into users (id, email, age) values (1, 'a', 20);
    `);
    const write = (statement: string) => defineQuery({ dialect: "mysql", sql: statement, params: [] });
    const cases: [string, Record<string, unknown>][] = [
      ["insert into users (id, email, age) values (2, 'a', 20)", { code: "ER_DUP_ENTRY", errno: 1062, sqlState: "23000", key: "users.email" }],
      ["insert into users (id, email, age) values (1, 'z', 20)", { code: "ER_DUP_ENTRY", key: "users.PRIMARY" }],
      ["insert into users (id, email, age) values (3, null, 20)", { code: "ER_BAD_NULL_ERROR", column: "email" }],
      ["insert into users (id, age) values (3, 20)", { code: "ER_NO_DEFAULT_FOR_FIELD", column: "email" }],
      ["insert into users (id, email, age, parent) values (4, 'b', 20, 9)", { code: "ER_NO_REFERENCED_ROW_2", errno: 1452, table: "users", constraint: "users_parent" }],
      ["insert into users (id, email, age) values (5, 'c', 17)", { code: "ER_CHECK_CONSTRAINT_VIOLATED", errno: 3819, constraint: "adult" }],
      ["insert into users (id, email, age) values (6, 'abcdefghijklmnop', 20)", { code: "ER_DATA_TOO_LONG", column: "email" }],
      ["selec 1", { code: "ER_PARSE_ERROR", errno: 1064, sqlState: "42000" }],
      ["call boom()", { code: undefined, errno: 5001, sqlState: "45000", message: "custom" }],
    ];
    for (const [statement, expected] of cases) {
      for (const [driver, client] of [["mysql2", db], ["mariadb", maria]] as const) {
        const result = await write(statement).try(client);
        assert.ok(result.error, `${driver}: ${statement}`);
        const { code, ...fields } = expected;
        assert.deepEqual(Object.fromEntries(Object.keys(fields).map((k) => [k, (result.error as unknown as Record<string, unknown>)[k]])), fields, `${driver}: ${statement}`);
        assert.equal(mysqlErrors[result.error.errno], code, `${driver}: ${statement}`);
        assert.ok(!("code" in result.error), "the name is mysqlErrors[errno], never on the error");
      }
    }
  } finally {
    await maria.end();
    await db.end();
    await admin.query(`drop database if exists ${name}`);
    await admin.end();
  }
});

test("a hover names each dialect's error type, as the module's QueryError or the dialect's own, and never lists the codes the database defines", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-query-error-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  mkdirSync(join(root, "node_modules"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  const compilerOptions = { target: "esnext", module: "nodenext", lib: ["esnext"], types: [], strict: true, noEmit: true, skipLibCheck: true, allowArbitraryExtensions: true };
  writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions, include: ["main.ts"] }));
  // Each module declares its query as the content mapper does (src/mapper-server.ts), with the
  // QueryError the mapper writes: narrowed where the statement runs only the database's own code,
  // the dialect's whole type where it may run a user's.
  const modules: [name: string, dialect: Dialect, errors: Analysis["errors"], named: string][] = [
    ["pg_select", "postgres", {}, "QueryError"],
    ["pg_insert", "postgres", { "23505": { constraint: ["users_email_key", "users_pkey"], table: ["users"] } }, "QueryError"],
    ["pg_audited", "postgres", undefined, "PostgresQueryError"],
    ["my_insert", "mysql", { ER_DUP_ENTRY: { key: ["users.email"] } }, "QueryError"],
    ["my_audited", "mysql", undefined, "MysqlQueryError"],
    ["lite_insert", "sqlite", { SQLITE_CONSTRAINT_UNIQUE: { table: ["users"], columns: ["email", "slug, lang"] } }, "QueryError"],
    ["lite_audited", "sqlite", undefined, "SqliteQueryError"],
  ];
  for (const [name, dialect, errors] of modules) {
    const text = `import type { Query } from "reylo";\nexport type QueryError = ${queryErrorType(dialect, errors)};\ndeclare const query: Query<{ id: number }, { id: number }, "many", ${JSON.stringify(dialect)}, QueryError>;\nexport default query;\n`;
    writeFileSync(join(root, `${name}.d.sql.ts`), text);
  }
  const main = [
    ...modules.map(([name]) => `import ${name} from "./${name}.sql";`),
    ...modules.map(([name]) => `export const ${name}_error = (await ${name}.try(null!, { id: 1 })).error;`),
    // Every code but the one the narrowing lists.
    `export const pg_other = pg_insert_error?.code === "23505" ? undefined : pg_insert_error;`,
    `export const lite_other = lite_insert_error?.code === "SQLITE_CONSTRAINT_UNIQUE" ? undefined : lite_insert_error;`,
    // A narrowed field, which a hover names by itself, as the docs show it.
    `export const pg_named = pg_insert_error?.code === "23505" ? pg_insert_error.constraint : undefined;`,
    `export const my_named = my_insert_error?.errno === 1062 ? my_insert_error.key : undefined;`,
    `export const lite_named = lite_insert_error?.code === "SQLITE_CONSTRAINT_UNIQUE" ? lite_insert_error.columns : undefined;`,
  ].join("\n");
  writeFileSync(join(root, "main.ts"), main);
  const at = (needle: string) => {
    const before = main.slice(0, main.indexOf(needle)).split("\n");
    return { line: before.length - 1, character: before.at(-1)!.length };
  };
  const lsp = languageServer(root);
  try {
    await lsp.request("initialize", { processId: process.pid, rootUri: pathToFileURL(root).href, capabilities: { textDocument: { hover: { contentFormat: ["markdown"] } } } });
    lsp.notify("initialized", {});
    const uri = pathToFileURL(join(root, "main.ts")).href;
    lsp.notify("textDocument/didOpen", { textDocument: { uri, languageId: "typescript", version: 1, text: main } });
    const hover = async (needle: string): Promise<string> => (await lsp.request("textDocument/hover", { textDocument: { uri }, position: at(needle) }))?.contents?.value ?? "";
    // A list TypeScript cuts short reads `... 204 more ...`.
    const listsNoCodes = (text: string) => assert.ok(text !== "" && !text.includes(" more ...") && text.length < 600, text);
    for (const [name, dialect, , named] of modules) {
      const query = await hover(`${name} from`);
      listsNoCodes(query);
      assert.ok(query.includes(`"many", ${JSON.stringify(dialect)}, ${named}>`), query);
      const error = await hover(`${name}_error =`);
      listsNoCodes(error);
      assert.ok(error.includes(`${named} | undefined`), error);
    }
    const pgOther = await hover("pg_other =");
    listsNoCodes(pgOther);
    assert.ok(pgOther.includes("Readonly<PostgresErrorFields> & PostgresOtherCode<"), pgOther);
    listsNoCodes(await hover("lite_other ="));
    assert.match(await hover("constraint : undefined"), /^\(property\) constraint: "users_email_key" \| "users_pkey" \| undefined$/m);
    assert.match(await hover("key : undefined"), /^\(property\) key: "users\.email" \| undefined$/m);
    assert.match(await hover("columns : undefined"), /^\(property\) columns: readonly \["email"\] \| readonly \["slug", "lang"\] \| undefined$/m);
  } finally {
    await lsp.close();
  }
});

// The types alone: never run, checked by the type check.
export async function types(pg: Query<{}, { id: number }, "one", "postgres">, my: Query<{}, never, "none", "mysql">, lite: Query<{}, never, "none", "sqlite">, pgDb: PostgresClient, myDb: MysqlClient, liteDb: DatabaseSync) {
  const a = await pg.try(pgDb);
  if (a.error) {
    a.value satisfies undefined;
    postgresErrors[a.error.code] satisfies PostgresCondition | undefined;
    // A code any function may raise compares.
    if (a.error.code === "23505" || a.error.code === "P0001" || a.error.code === "U0001") {}
  } else {
    a.value.id satisfies number;
    a.error satisfies undefined;
  }
  // Either field can be read first.
  const id: number | undefined = a.value?.id;
  void id;
  const b = await my.try(myDb);
  if (b.error) {
    mysqlErrors[b.error.errno] satisfies MysqlCode | undefined;
    b.error.errno satisfies number;
  }
  // A statement that runs only the server's own code: a code Postgres defines, and the names its
  // writes reach.
  const narrowed = null as unknown as PostgresQueryError<{ "23505": { constraint: "users_email_key" | "users_pkey"; table: "users" } }>;
  if (narrowed.code === "23505") {
    narrowed.constraint satisfies "users_email_key" | "users_pkey" | undefined;
    // @ts-expect-error: no such constraint
    if (narrowed.constraint === "posts_pkey") {}
  } else {
    narrowed.constraint satisfies string | undefined;
  }
  // @ts-expect-error: a code Postgres does not define, which only a user's code raises
  if (narrowed.code === "U0001") {}
  const myNarrowed = null as unknown as MysqlQueryError<{ 1062: { key: "users.PRIMARY" | "users.email" } }>;
  if (myNarrowed.errno === 1062) {
    myNarrowed.key satisfies "users.PRIMARY" | "users.email" | undefined;
    // @ts-expect-error: no such key
    if (myNarrowed.key === "posts.PRIMARY") {}
  } else {
    myNarrowed.key satisfies string | undefined;
  }
  // A number only a newer MySQL than 8.4 sends compares: 9.7's ER_SERVER_OFFLINE_MODE_REASON, and 9.0's 6401, which 9.7 retired.
  if (myNarrowed.errno === 6400 || myNarrowed.errno === 6401) {}
  // @ts-expect-error: a number no MySQL Reylo supports sends a client, where the statement runs no trigger and no stored function
  if (myNarrowed.errno === 45001) {}
  const liteNarrowed = null as unknown as SqliteQueryError<{ SQLITE_CONSTRAINT_UNIQUE: { table: "posts"; columns: readonly ["email"] | readonly ["slug", "lang"] } }>;
  if (liteNarrowed.code === "SQLITE_CONSTRAINT_UNIQUE") {
    liteNarrowed.columns satisfies readonly ["email"] | readonly ["slug", "lang"] | undefined;
    // @ts-expect-error: no such table
    if (liteNarrowed.table === "users") {}
  }
  // A narrowing inferred back from a narrowed error, for which TypeScript compares the type's
  // parameter generically: each narrowing must stay one type there, not one per code the database
  // defines, which made "a union type that is too complex to represent".
  const pgNarrowing = <N extends PostgresNarrowing | undefined>(e: PostgresQueryError<N>) => e as unknown as N;
  pgNarrowing(narrowed) satisfies { "23505": { constraint: "users_email_key" | "users_pkey"; table: "users" } };
  const myNarrowing = <N extends MysqlNarrowing | undefined>(e: MysqlQueryError<N>) => e as unknown as N;
  myNarrowing(myNarrowed) satisfies { 1062: { key: "users.PRIMARY" | "users.email" } };
  const liteNarrowing = <N extends SqliteNarrowing | undefined>(e: SqliteQueryError<N>) => e as unknown as N;
  liteNarrowing(liteNarrowed) satisfies { SQLITE_CONSTRAINT_UNIQUE: { table: "posts"; columns: readonly ["email"] | readonly ["slug", "lang"] } };
  // A narrowed error is still the dialect's error.
  narrowed satisfies PostgresQueryError;
  myNarrowed satisfies MysqlQueryError;
  liteNarrowed satisfies SqliteQueryError;
  const c = lite.trySync(liteDb);
  if (c.error) {
    c.error.code satisfies SqliteCode | undefined;
    // @ts-expect-error: no such result code
    if (c.error.code === "SQLITE_CONSTRAINT_UNIQ") {}
  }
}

test("every MySQL message of the shared list names what the oracle reads", async () => {
  // oracle/src/errors.rs reads the same list, so the two readers can't drift apart.
  const cases: { errno: number; message: string; names: Record<string, string> }[] = JSON.parse(readFileSync(join(import.meta.dirname, "mysql-error-names.json"), "utf8"));
  for (const { errno, message, names } of cases) {
    const error = (await readMysqlError(thrown(message, { errno, sqlState: "HY000", sqlMessage: message }))) as unknown as Record<string, unknown>;
    const read = Object.fromEntries(["key", "constraint", "table", "column"].filter((f) => error[f] !== undefined).map((f) => [f, error[f]]));
    assert.deepEqual(read, names, message);
  }
});

test("every name the MySQL engine narrows an error by is on MySQL's list, so the type check keys its narrowing by that error's number", () => {
  const source = readFileSync(join(ROOT, "engine", "mysql", "src", "errors.rs"), "utf8");
  const names = new Set([...source.matchAll(/['"]((?:ER|WARN)_[A-Z0-9_]+)['"]/g)].map((m) => m[1]!));
  assert.ok(names.size >= 12, `read ${names.size} names`);
  // The type check reads them against the list the engine's own is (MYSQL_CODES).
  const listed = new Set(MYSQL_CODES.flatMap(([, n]) => n as readonly string[]));
  for (const name of names) assert.ok(listed.has(name), `${name} is not in src/error-codes-mysql.ts`);
  // Every release's numbers are named, one a later release retired too.
  for (const errno of [1062, 6400, 6401]) assert.ok(mysqlErrors[errno], `mysqlErrors[${errno}]`);
  assert.equal(queryErrorType("mysql", { ER_DUP_ENTRY: { key: ["users.email"] } }), `import("reylo").MysqlQueryError<{\n  1062: { key: "users.email" };\n}>`);
  assert.throws(() => queryErrorType("mysql", { ER_NOT_A_NAME: { key: ["users.email"] } }), /narrows a MySQL error named ER_NOT_A_NAME, which src\/error-codes-mysql\.ts doesn't list/);
});
