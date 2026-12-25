// Kysely's dialects over a Reylo handle.
import { MysqlAdapter, MysqlIntrospector, MysqlQueryCompiler, PostgresAdapter, PostgresIntrospector, PostgresQueryCompiler, SqliteAdapter, SqliteIntrospector, SqliteQueryCompiler, type CompiledQuery, type DatabaseConnection, type Dialect, type Driver, type QueryResult } from "kysely";
import { defineQuery } from "reylo";
import { documents, read, written, type Fields } from "./fields.ts";

/** What a `reylo()` returns, on any driver. */
export type Handle = { run(query: any, params?: any): any; transaction?(f: (tx: any) => any): any };
type Runner = Pick<Handle, "run">;
type Name = "postgres" | "mysql" | "sqlite";

/** The driver a handle runs on: `run` where it answers through a promise, `sync` alone where it answers at once. */
const driverOf = (db: Handle) => (db as { "~driver"?: { dialect: string; run?: unknown; sync?: unknown } })["~driver"];

/** The database of the handle's driver. */
export function dialectOf(db: Handle): Name {
  const dialect = driverOf(db)?.dialect;
  if (dialect && dialect in dialects) return dialect as Name;
  throw new TypeError(dialect ? `Better Auth has no ${dialect} database: pass a reylo() on Postgres, MySQL or SQLite.` : "This takes a Reylo handle, as reylo(pool) returns.");
}

const none = { rows: [] };
const ROLLBACK = Symbol();

class Connection implements DatabaseConnection {
  /** The handle, or its transaction while one is open. */
  on: Runner;
  readonly dialect: Name;
  readonly fields: Fields;
  readonly release: () => void;
  end?: { commit(): void; rollback(): void; readonly done: Promise<unknown> } | undefined;

  constructor(on: Runner, dialect: Name, fields: Fields, release: () => void) {
    this.on = on;
    this.dialect = dialect;
    this.fields = fields;
    this.release = release;
  }

  async send(on: Runner, sql: string, values: readonly unknown[] = [], cardinality: "many" | "none" = "many", json: readonly number[] = []): Promise<any[]> {
    const params = values.map((_, i) => `p${i + 1}`);
    const inputs = Object.fromEntries(json.map((i) => [params[i], { type: { kind: "json" } }]));
    // Better Auth hands Postgres an array as its JSON text, which it writes for node-postgres.
    const value = (v: unknown, i: number) => (json.includes(i) && typeof v === "string" ? JSON.parse(v) : written(v, this.dialect));
    return (await on.run(defineQuery({ dialect: this.dialect, sql, params, inputs, cardinality } as any), Object.fromEntries(values.map((v, i) => [params[i], value(v, i)])))) ?? [];
  }

  async executeQuery<R>({ sql, parameters, query }: CompiledQuery): Promise<QueryResult<R>> {
    const writes = query.kind === "InsertQueryNode" || query.kind === "UpdateQueryNode" || query.kind === "DeleteQueryNode";
    // Elsewhere a document is text to the database, and Better Auth writes it as that.
    const json = writes && this.dialect === "postgres" ? documents(query, this.fields) : [];
    if (!writes || (query as { returning?: unknown }).returning) return { rows: read(await this.send(this.on, sql, parameters, writes || /^\s*(?:select|with|pragma)\b/i.test(sql) ? "many" : "none", json), query, this.fields) };
    // Reylo answers with rows, and Better Auth counts the ones a write reached.
    if (this.dialect !== "mysql") return { rows: [], numAffectedRows: BigInt((await this.send(this.on, `${sql} returning 1 as n`, parameters, "many", json)).length) };
    const counted = async (on: Runner) => {
      await this.send(on, sql, parameters, "none");
      const [{ n, id }] = await this.send(on, "select row_count() as n, last_insert_id() as id");
      return { rows: [], numAffectedRows: BigInt(n), insertId: BigInt(id) };
    };
    // Both on one connection, which a pool gives for a transaction alone.
    return this.end ? counted(this.on) : (this.on as Required<Handle>).transaction(counted);
  }

  // biome-ignore lint: Kysely asks for a generator.
  async *streamQuery(): AsyncGenerator<never> {
    throw new Error("Better Auth streams no query.");
  }
}

class ReyloDriver implements Driver {
  readonly #db: Handle;
  readonly #dialect: Name;
  readonly #fields: Fields;
  /** Whether `db` answers at once, on the app's one connection. Its own transactions take no promise, so these are opened in SQL, one at a time. */
  readonly #sync: boolean;
  #last: Promise<void> = Promise.resolve();

  constructor(db: Handle, dialect: Name, fields: Fields) {
    this.#db = db;
    this.#dialect = dialect;
    this.#fields = fields;
    this.#sync = !driverOf(db)?.run;
  }

  async init() {}
  async destroy() {}

  async acquireConnection() {
    let release = () => {};
    if (this.#sync) {
      const before = this.#last;
      this.#last = new Promise((resolve) => (release = resolve));
      await before;
    }
    return new Connection(this.#db, this.#dialect, this.#fields, release);
  }

  async releaseConnection(c: DatabaseConnection) {
    (c as Connection).release();
  }

  async beginTransaction(connection: DatabaseConnection) {
    const c = connection as Connection;
    if (this.#sync) {
      await c.send(this.#db, "begin immediate", [], "none");
      const say = (sql: string) => void (c.end = { ...c.end!, done: c.send(this.#db, sql, [], "none") });
      c.end = { commit: () => say("commit"), rollback: () => say("rollback"), done: Promise.resolve() };
      return;
    }
    await new Promise<void>((began, failed) => {
      const done: Promise<unknown> = this.#db.transaction!((tx) => {
        c.on = tx;
        return new Promise<void>((commit, reject) => {
          c.end = { commit, rollback: () => reject(ROLLBACK), get done() { return done; } };
          began();
        });
      });
      done.catch(failed);
    });
  }

  async commitTransaction(connection: DatabaseConnection) {
    const c = connection as Connection, end = c.end!;
    end.commit();
    await c.end!.done;
    this.#ended(c);
  }

  async rollbackTransaction(connection: DatabaseConnection) {
    const c = connection as Connection;
    // A commit that failed has ended it already.
    if (!c.end) return;
    c.end.rollback();
    const { done } = c.end;
    this.#ended(c);
    await done.catch((error) => {
      if (error !== ROLLBACK) throw error;
    });
  }

  #ended(c: Connection) {
    c.on = this.#db;
    c.end = undefined;
  }
}

/** A connection to an empty database, for the statements that would fill it. */
class Empty implements Driver {
  async init() {}
  async destroy() {}
  async beginTransaction() {}
  async commitTransaction() {}
  async rollbackTransaction() {}
  async releaseConnection() {}
  async acquireConnection(): Promise<DatabaseConnection> {
    // An empty Postgres database has its public schema.
    return { executeQuery: async ({ sql }: CompiledQuery) => (/^select "nspname" from "pg_catalog"\."pg_namespace"/.test(sql) ? { rows: [{ nspname: "public" }] } : none), async *streamQuery() {} } as unknown as DatabaseConnection;
  }
}

type Parts = Omit<Dialect, "createDriver">;
const of = (name: Name, parts: Parts) => ({
  type: name,
  over: (db: Handle, fields: Fields = new Map()): Dialect => ({ ...parts, createDriver: () => new ReyloDriver(db, name, fields) }),
  empty: (): Dialect => ({ ...parts, createDriver: () => new Empty() }),
});

export const dialects = {
  postgres: of("postgres", { createAdapter: () => new PostgresAdapter(), createQueryCompiler: () => new PostgresQueryCompiler(), createIntrospector: (db) => new PostgresIntrospector(db) }),
  mysql: of("mysql", { createAdapter: () => new MysqlAdapter(), createQueryCompiler: () => new MysqlQueryCompiler(), createIntrospector: (db) => new MysqlIntrospector(db) }),
  sqlite: of("sqlite", { createAdapter: () => new SqliteAdapter(), createQueryCompiler: () => new SqliteQueryCompiler(), createIntrospector: (db) => new SqliteIntrospector(db) }),
};
