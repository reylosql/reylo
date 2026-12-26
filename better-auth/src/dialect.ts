// Kysely's dialects over a Reylo handle: Kysely writes each of Better Auth's statements, and the
// handle runs it on whichever driver it has.
import { AliasNode, IdentifierNode, MssqlAdapter, MssqlIntrospector, MssqlQueryCompiler, MysqlAdapter, MysqlIntrospector, MysqlQueryCompiler, PostgresAdapter, PostgresIntrospector, PostgresQueryCompiler, RawNode, SelectionNode, SelectQueryNode, SqliteAdapter, SqliteIntrospector, SqliteQueryCompiler, type CompiledQuery, type DatabaseConnection, type Dialect, type Driver, type QueryResult } from "kysely";
import { defineQuery } from "reylo";
import { documents, driverZone, read, refuseZoneless, written, type Fields } from "./fields.ts";

/** What a `reylo()` returns, on any driver. */
export type Handle = { run(query: any, params?: any): any; transaction?(f: (tx: any) => any): any };
type Runner = Pick<Handle, "run">;

/** What a handle keeps for this package: its driver's adapter and its client (reylo's src/adapter.ts). */
type On = readonly [kind: { driver: { dialect: string; label: string; run?: unknown }; begin?: unknown; say?: (client: any, sql: string) => unknown }, client: any];

/** SQL Server's compiler, with its placeholders under the names Reylo binds. */
class SqlserverQueryCompiler extends MssqlQueryCompiler {
  protected override getCurrentParameterPlaceholder(): string {
    return `@p_${this.numParameters}`;
  }
}

/** Kysely runs one statement at a time on SQLite, for a client with one connection that answers at once. Any other client, over HTTP or with an order of its own, needs no turn: on a Worker, a request that ends while it holds one would keep every later request waiting. */
class SqliteClientAdapter extends SqliteAdapter {
  override get supportsMultipleConnections(): boolean {
    return true;
  }
}

/** Each database by Reylo's name: Better Auth's name for it, and Kysely's parts. */
const DATABASES = {
  postgres: { type: "postgres", createAdapter: () => new PostgresAdapter(), createQueryCompiler: () => new PostgresQueryCompiler(), createIntrospector: (db) => new PostgresIntrospector(db) },
  mysql: { type: "mysql", createAdapter: () => new MysqlAdapter(), createQueryCompiler: () => new MysqlQueryCompiler(), createIntrospector: (db) => new MysqlIntrospector(db) },
  sqlite: { type: "sqlite", createAdapter: () => new SqliteAdapter(), createQueryCompiler: () => new SqliteQueryCompiler(), createIntrospector: (db) => new SqliteIntrospector(db) },
  sqlserver: { type: "mssql", createAdapter: () => new MssqlAdapter(), createQueryCompiler: () => new SqlserverQueryCompiler(), createIntrospector: (db) => new MssqlIntrospector(db) },
} satisfies Record<string, Omit<Dialect, "createDriver"> & { type: "postgres" | "mysql" | "sqlite" | "mssql" }>;
export type Database = keyof typeof DATABASES;

/** The database a handle runs on, and what its driver can do. */
export type Target = {
  readonly database: Database;
  readonly type: (typeof DATABASES)[Database]["type"];
  /** Whether a transaction can stay open while Better Auth works: not over HTTP (D1, `neon()`), nor in a Durable Object, whose transactions take no promise. */
  readonly transacts: boolean;
  /** A statement of a transaction's own, on a client that answers at once. Reylo's transactions take no promise there, so these are opened in SQL. */
  readonly say?: ((sql: string) => unknown) | undefined;
  /** Whether Better Auth may have run on the driver's client itself and left dates in the zone the driver writes one in. */
  readonly mysql2: boolean;
  /** The time zone of a date whose text names none, once it is known. */
  zone?: string | undefined;
};

export function targetOf(db: Handle): Target {
  const on = (db as { "~on"?: On } | undefined)?.["~on"];
  if (!on) throw new TypeError("reyloAdapter() takes what reylo() returns: reyloAdapter(reylo(pool)).");
  const [{ driver, begin, say }, client] = on, database = driver.dialect as Database;
  if (!DATABASES[database]) throw new TypeError(`Better Auth does not run on ${driver.dialect}: pass a reylo() on Postgres, MySQL, SQLite or SQL Server.`);
  return { database, type: DATABASES[database].type, transacts: !!(driver.run ? begin : say), say: say && ((sql) => say(client, sql)), mysql2: driver.label.includes("mysql2") };
}

/** Kysely's dialect on `db`. `held` says that `db` is a transaction already, so that one opened inside it is part of it. */
export const dialectOn = (target: Target, db: Handle, fields: Fields = new Map(), held = false): Dialect => ({
  ...DATABASES[target.database],
  ...(target.database === "sqlite" && !target.say && { createAdapter: () => new SqliteClientAdapter() }),
  createDriver: () => new ReyloDriver(target, db, fields, held),
});

/** Kysely's dialect on an empty database, for the statements that would fill it. */
export const dialectEmpty = (database: Database): Dialect => ({ ...DATABASES[database], createDriver: () => new Empty() });

/** Each placeholder's place in a statement Kysely wrote, past its names and its strings, for a driver that writes the values into the text. */
const marksOf = (sql: string) => [...sql.matchAll(/'(?:[^']|'')*'|"(?:[^"]|"")*"|`(?:[^`]|``)*`|(\?|\$\d+|@p_\d+)/g)].flatMap((m) => (m[1] ? [[m.index, m.index + m[0].length] as const] : []));

const ROLLBACK = Symbol();

/** Whether SQLite has undone the transaction by itself, as on a full disk: it then takes a `begin`, which it refuses inside one. */
function undone(say: (sql: string) => unknown): boolean {
  try {
    say("begin");
    say("rollback");
  } catch (error) {
    return !/within a transaction/.test((error as Error)?.message);
  }
  return true;
}

class Connection implements DatabaseConnection {
  /** The handle, or its transaction while one is open. */
  on: Runner;
  end?: { commit(): unknown; rollback(): unknown } | undefined;
  /** The error SQLite undid the transaction with. */
  lost?: { readonly cause: unknown } | undefined;
  readonly driver: ReyloDriver;

  constructor(driver: ReyloDriver) {
    this.driver = driver;
    this.on = driver.db;
  }

  async executeQuery<R>(compiled: CompiledQuery): Promise<QueryResult<R>> {
    const { say } = this.driver.target;
    // Outside the transaction, what follows would commit by itself.
    if (this.lost) throw new Error("SQLite rolled this transaction back when a statement in it failed.", this.lost);
    try {
      return (await this.#run(compiled)) as QueryResult<R>;
    } catch (error) {
      if (say && this.end && undone(say)) this.lost = { cause: error };
      throw error;
    }
  }

  async #run({ sql, parameters, query }: CompiledQuery): Promise<QueryResult<any>> {
    const { driver } = this, { target } = driver, { database } = target;
    const kind = query.kind, writes = kind === "InsertQueryNode" || kind === "UpdateQueryNode" || kind === "DeleteQueryNode";
    // Postgres alone tells a document from its text, which is what Better Auth writes elsewhere.
    const json = writes && database === "postgres" ? documents(query, driver.fields) : [];
    const { returning, output } = query as { returning?: unknown; output?: unknown };
    if (!writes || returning || output) {
      const rows = await driver.send(this.on, sql, parameters, writes || /^\s*(?:select|with|pragma)\b/i.test(sql) ? "many" : "none", json);
      return { rows: read(rows, query, driver.fields, target.zone) };
    }
    // Reylo answers with rows, and Better Auth counts the ones a write reached.
    if (database !== "mysql") {
      const counted = { postgres: `with "written" as (${sql} returning 1) select count(*)::int as "n" from "written"`, sqlite: `${sql} returning 1 as "n"`, sqlserver: `${sql}; select @@rowcount as "n"` }[database];
      const rows = await driver.send(this.on, counted, parameters, "many", json);
      return { rows: [], numAffectedRows: BigInt(database === "sqlite" ? rows.length : rows[0].n) };
    }
    const counted = async (on: Runner) => {
      if (kind === "UpdateQueryNode") {
        // Unless the client asks otherwise, MySQL counts the rows an update changed, and none that held the values already. So the rows it matches are counted, as they stand rather than as the transaction first saw them, and locked until it ends.
        const { table, where } = query as { table?: any; where?: any };
        const count = SelectionNode.create(AliasNode.create(RawNode.createWithSql("count(*)"), IdentifierNode.create("n")));
        const matched = new MysqlQueryCompiler().compileQuery({ ...SelectQueryNode.createFrom([table]), selections: [count], ...(where && { where }) }, { queryId: "" });
        const numAffectedRows = BigInt((await driver.send(on, `${matched.sql} for update`, matched.parameters))[0].n);
        if (numAffectedRows) await driver.send(on, sql, parameters, "none");
        return { rows: [], numAffectedRows };
      }
      await driver.send(on, sql, parameters, "none");
      const [{ n, id }] = await driver.send(on, "select row_count() as n, last_insert_id() as id");
      return { rows: [], numAffectedRows: BigInt(n), insertId: BigInt(id) };
    };
    // All on one connection, which a pool gives for a transaction alone.
    return this.end || driver.held ? counted(this.on) : driver.db.transaction!(counted);
  }

  // biome-ignore lint: Kysely asks for a generator.
  async *streamQuery(): AsyncGenerator<never> {
    throw new Error("Better Auth streams no query.");
  }
}

class ReyloDriver implements Driver {
  readonly target: Target;
  readonly db: Handle;
  readonly fields: Fields;
  readonly held: boolean;

  constructor(target: Target, db: Handle, fields: Fields, held: boolean) {
    this.target = target;
    this.db = db;
    this.fields = fields;
    this.held = held;
  }

  /** A statement's rows, on the handle or a transaction of it. `json` holds the places of the documents among its values. */
  async send(on: Runner, sql: string, values: readonly unknown[] = [], cardinality: "many" | "none" = "many", json: readonly number[] = []): Promise<any[]> {
    const { target } = this, dialect = target.database;
    const params = values.map((_, i) => `p${i + 1}`);
    const inputs = Object.fromEntries(json.map((i) => [params[i], { type: { kind: "json" } }]));
    // Better Auth hands Postgres an array as its JSON text, which it writes for node-postgres.
    const value = (v: unknown, i: number) => (json.includes(i) && typeof v === "string" ? JSON.parse(v) : written(v, target));
    return (await on.run(defineQuery({ dialect, sql, params, inputs, cardinality, marks: marksOf(sql) } as any), Object.fromEntries(values.map((v, i) => [params[i], value(v, i)])))) ?? [];
  }

  async init() {
    const { target } = this, ask = (sql: string, values: unknown[]) => this.send(this.db, sql, values);
    if (target.zone) return;
    // Settled before the first statement, so that nothing is written and then refused.
    if (target.database === "postgres") await refuseZoneless(ask, this.fields);
    target.zone = target.mysql2 ? await driverZone(ask) : "Z";
  }

  async destroy() {}

  async acquireConnection() {
    return new Connection(this);
  }

  async releaseConnection() {}

  async beginTransaction(connection: DatabaseConnection) {
    const c = connection as Connection, { say } = this.target;
    if (this.held) return;
    if (say) {
      say("begin immediate");
      c.end = { commit: () => say("commit"), rollback: () => say("rollback") };
      return;
    }
    await new Promise<void>((began, failed) => {
      const done: Promise<unknown> = this.db.transaction!((tx) => {
        c.on = tx;
        return new Promise((commit, undo) => {
          c.end = {
            commit: () => (commit(undefined), done),
            rollback: () => (undo(ROLLBACK), done.catch((error) => {
              if (error !== ROLLBACK) throw error;
            })),
          };
          began();
        });
      });
      done.catch(failed);
    });
  }

  commitTransaction(c: DatabaseConnection) {
    return this.#end(c as Connection, "commit");
  }

  rollbackTransaction(c: DatabaseConnection) {
    return this.#end(c as Connection, "rollback");
  }

  /** Ends the transaction, unless a commit that failed or SQLite itself has ended it already. */
  async #end(c: Connection, how: "commit" | "rollback") {
    const { end, lost } = c, { say } = this.target;
    if (how === "commit" && lost) throw new Error("SQLite rolled this transaction back when a statement in it failed.", lost);
    try {
      if (!say) c.end = undefined;
      if (!lost) await end?.[how]();
    } catch (error) {
      if (say && how === "commit" && undone(say)) c.lost = { cause: error };
      throw error;
    }
    c.end = c.lost = undefined;
    c.on = this.db;
  }
}

class Empty implements Driver {
  async init() {}
  async destroy() {}
  async beginTransaction() {}
  async commitTransaction() {}
  async rollbackTransaction() {}
  async releaseConnection() {}
  async acquireConnection(): Promise<DatabaseConnection> {
    // An empty Postgres database has its public schema, and an empty SQL Server one has dbo.
    const schema = (sql: string) => (/"pg_namespace"/.test(sql) ? [{ nspname: "public" }] : /schema_name\(\)/i.test(sql) ? [{ schema: "dbo" }] : []);
    return { executeQuery: async ({ sql }: CompiledQuery) => ({ rows: schema(sql) }), async *streamQuery() {} } as unknown as DatabaseConnection;
  }
}
