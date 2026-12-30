// reylo/better-auth: Better Auth on the app's Reylo handle, by the adapter API Better Auth gives
// (`createAdapterFactory`). Better Auth says what to store and find; this writes the SQL, and runs it
// on whichever driver the handle has. An app without Better Auth, an optional peer dependency, loads
// none of it.
//
// Better Auth joins tables itself where an adapter returns no joined rows, so each statement here
// reads or writes one table.
import type { BetterAuthOptions } from "better-auth";
import { createAdapterFactory, type AdapterFactoryCustomizeAdapterCreator, type CleanedWhere, type DBAdapter, type DBAdapterDebugLogOption } from "better-auth/adapters";
import type { Kind } from "./adapter.ts";
import { datesOf } from "./better-auth-dates.ts";
import { bind, DATABASES, join, runOn, Value, type Database, type Handle, type Row, type Run, type Sql } from "./better-auth-sql.ts";

export type { Handle } from "./better-auth-sql.ts";

export type Options = {
  /** Logs what Better Auth asks of the adapter. */
  readonly debugLogs?: DBAdapterDebugLogOption | undefined;
};

/** The types Better Auth keeps in a `jsonb` column on Postgres, and as text elsewhere. */
const DOCUMENTS = new Set<unknown>(["json", "string[]", "number[]"]);
const COMPARE: Record<string, string> = { eq: "=", ne: "<>", lt: "<", lte: "<=", gt: ">", gte: ">=" };

/**
 * Better Auth's database, on a Reylo handle:
 *
 * ```ts
 * export const auth = betterAuth({ database: reyloAdapter(db) });
 * ```
 *
 * It runs on Postgres, MySQL, SQLite and SQL Server. `npx auth generate` writes the tables Better
 * Auth needs to `reylo/auth.sql`, or to the file `--output` names.
 */
export function reyloAdapter(db: Handle, { debugLogs }: Options = {}): (auth: BetterAuthOptions) => DBAdapter<BetterAuthOptions> {
  const kind = (db as { "~kind"?: Pick<Kind, "driver" | "begin"> } | undefined)?.["~kind"];
  if (!kind) throw new TypeError("reyloAdapter() takes what reylo() returns: reyloAdapter(reylo(pool)).");
  const database = kind.driver.dialect as Database, postgres = database === "postgres";
  if (!DATABASES[database]) throw new TypeError(`Better Auth does not run on ${database}: pass a reylo() on Postgres, MySQL, SQLite or SQL Server.`);
  // Over HTTP (D1, `neon()`) none stays open. Nor on a SQLite client that answers at once: it has one
  // connection and keeps nothing waiting, so what another request writes while a sign-up is part-way
  // would be undone with it.
  const transacts = !!kind.begin;
  return (auth) => {
    const dates = datesOf(database, kind.driver.label, auth, runOn(database, db));
    /** The adapter on the handle, or on a transaction of it. */
    const on = (db: Handle, held: boolean): DBAdapter<BetterAuthOptions> =>
      createAdapterFactory({
        config: {
          adapterId: "reylo",
          adapterName: "Reylo",
          debugLogs,
          supportsBooleans: postgres,
          supportsJSON: postgres,
          supportsUUIDs: postgres,
          // Better Auth's work runs inside Reylo's own callback, so that a query a hook makes on `db`,
          // where that is the one connection the transaction holds, is refused and never left waiting.
          transaction: transacts && !held && (async (work) => (await dates.ready(), db.transaction!((tx) => work(on(tx, true))))),
          // A list comes as its JSON text, and a document as itself or, as on every other database, its text.
          customTransformInput: ({ data, fieldAttributes: { type } }) => (postgres && DOCUMENTS.has(type) && data !== null && data !== undefined ? new Value(typeof data === "string" ? JSON.parse(data) : data, true) : data),
          customTransformOutput({ data, fieldAttributes: { type } }) {
            if (type === "date" && typeof data === "string") return dates.read(data);
            return typeof data === "bigint" ? (Number.isSafeInteger(Number(data)) ? Number(data) : String(data)) : data;
          },
        },
        adapter: statements(database, db, dates),
      })(auth);
    return on(db, false);
  };
}

/** What each request of Better Auth's runs. */
function statements(database: Database, db: Handle, { ready, write }: ReturnType<typeof datesOf>): AdapterFactoryCustomizeAdapterCreator {
  const mysql = database === "mysql", sqlserver = database === "sqlserver";
  const [open, close] = DATABASES[database].quotes as unknown as [string, string];
  const name = (column: string) => open + column.replaceAll(close, close + close) + close;
  /** A table, with the schema it may be named in. */
  const tableOf = (model: string) => model.split(".").map(name).join(".");
  const top = sqlserver ? "top (1) " : "", first = sqlserver ? "" : " limit 1";

  const read = runOn(database, db, write);
  const run = Object.assign(async (sql: Sql) => (await ready(), read(sql)), { none: async (sql: Sql) => (await ready(), read.none(sql)) });
  /** Several statements on one connection, which what else the app runs on it waits for: MySQL's writes return no row. */
  const together = async <T>(f: (run: Run) => Promise<T>): Promise<T> => (await ready(), db.transaction!((tx) => f(runOn(database, tx, write))));

  function matches({ field, operator = "eq", value, mode }: CleanedWhere): Sql {
    const column = name(field), list: unknown[] = Array.isArray(value) ? value : [value];
    if (value === null && (operator === "eq" || operator === "ne")) return [`${column} is ${operator === "eq" ? "" : "not "}null`];
    const folds = mode === "insensitive" && !/^[lg]te?$/.test(operator) && list.every((v) => typeof v === "string");
    const left = folds ? `lower(${column})` : column, to = (v: unknown) => bind(folds ? (v as string).toLowerCase() : v);
    if (operator === "in" || operator === "not_in") {
      const not = operator === "in" ? "" : "not ";
      return list.length ? [`${left} ${not}in (`, ...join(list.map((v) => [to(v)]), ", "), ")"] : [`${not}1 = 0`];
    }
    if (operator in COMPARE) return [`${left} ${COMPARE[operator]} `, to(value)];
    // SQL Server reads a bracket in a pattern too.
    const text = String(value).replace(sqlserver ? /[!%_[]/g : /[!%_]/g, "!$&");
    return [`${left} like `, to(`${operator === "starts_with" ? "" : "%"}${text}${operator === "ends_with" ? "" : "%"}`), " escape '!'"];
  }
  /** What a row must match, after `before`: every `AND` clause, and one of the `OR` clauses where there are any. */
  function matching(where: CleanedWhere[] = [], before = " where "): Sql {
    const every = where.filter((w) => w.connector !== "OR").map(matches), any = where.filter((w) => w.connector === "OR").map(matches);
    if (any.length) every.push(["(", ...join(any, " or "), ")"]);
    return every.length ? [before, ...join(every, " and ")] : [];
  }

  const assigned = (values: Row): Sql[] => Object.entries(values).map(([column, value]) => [`${name(column)} = `, bind(value)]);
  /** The start of an update, or of a delete where nothing is set. */
  const writing = (table: string, set: Sql[] | undefined): Sql => (set ? [`update ${table} set `, ...join(set, ", ")] : [`delete from ${table}`]);

  /** Writes every row that matches, and says how many did. */
  async function writeAll(model: string, where: CleanedWhere[], set?: Sql[]): Promise<number> {
    const table = tableOf(model), written = [...writing(table, set), ...matching(where)];
    if (database === "sqlite") return (await run([...written, " returning 1 as n"])).length;
    const count = async (sql: Sql, on: Run = run) => Number((await on(sql))[0]!.n);
    if (database === "postgres") return count(["with written as (", ...written, " returning 1) select count(*) as n from written"]);
    if (sqlserver) return count([...written, "; select @@rowcount as n"]);
    return together(async (run) => {
      // MySQL may count the rows an update changed, and not the ones that held the values already.
      const n = await count([`select count(*) as n from ${table}`, ...matching(where), " for update"], run);
      if (n) await run.none(written);
      return n;
    });
  }

  return ({ schema, options, getFieldName }) => {
    const idOf = (model: string) => getFieldName({ model, field: "id" });
    const columnsOf = (model: string, select: string[] | undefined) => (select?.length ? select.map((field) => name(getFieldName({ model, field }))).join(", ") : "*");

    /** Writes one row that matches, and returns it: as an update leaves it, or as it was before a delete. It must match as it is written too, in case another request changed it in between. */
    async function writeOne(model: string, key: string, where: CleanedWhere[], set?: Sql[]): Promise<any> {
      const table = tableOf(model), id = idOf(key);
      if (!mysql) {
        const output = sqlserver ? ` output ${set ? "inserted" : "deleted"}.*` : "", returning = sqlserver ? "" : " returning *";
        return (await run([...writing(table, set), `${output} where ${name(id)} in (select ${top}${name(id)} from ${table}`, ...matching(where), `${first})`, ...matching(where, " and "), returning]))[0] ?? null;
      }
      return together(async (run) => {
        const [row] = await run([`select * from ${table}`, ...matching(where), " limit 1 for update"]);
        if (!row) return null;
        const its: Sql = [` where ${name(id)} = `, bind(row[id])];
        await run.none([...writing(table, set), ...its]);
        return set ? (await run([`select * from ${table}`, ...its]))[0] : row;
      });
    }

    return {
      async create({ model, modelKey = model, data }) {
        const table = tableOf(model), into = `insert into ${table} (${Object.keys(data).map(name).join(", ")})`;
        const values: Sql = [" values (", ...join(Object.values(data).map((value) => [bind(value)]), ", "), ")"];
        if (!mysql) return (await run([into, sqlserver ? " output inserted.*" : "", ...values, sqlserver ? "" : " returning *"]))[0] as any;
        return together(async (run) => {
          await run.none([into, ...values]);
          const id = idOf(modelKey), found = (sql: Sql) => run([`select * from ${table} where `, ...sql, " limit 2"]);
          if (data[id] !== undefined) return (await found([`${name(id)} = `, bind(data[id])]))[0] as any;
          if (options.advanced?.database?.generateId === "serial") return (await found([`${name(id)} = last_insert_id()`]))[0] as any;
          // The database made the id and doesn't say which, so the row is known by what is in it.
          const held = Object.entries(schema[modelKey]!.fields).flatMap(([field, { fieldName = field, type, unique }]) => (data[fieldName] === undefined || DOCUMENTS.has(type) ? [] : [{ unique: unique && data[fieldName] !== null, is: data[fieldName] === null ? [`${name(fieldName)} is null`] : assigned({ [fieldName]: data[fieldName] })[0]! }]));
          const one = held.find(({ unique }) => unique), rows = await found(join((one ? [one] : held).map(({ is }) => is), " and "));
          if (rows.length !== 1) throw new Error(`MySQL doesn't say which id it gave a new row of ${model}. Let Better Auth make the ids: leave out advanced.database.generateId, or set it to "serial".`);
          return rows[0] as any;
        });
      },
      async findOne({ model, modelKey = model, where, select }) {
        return ((await run([`select ${top}${columnsOf(modelKey, select)} from ${tableOf(model)}`, ...matching(where), first]))[0] as any) ?? null;
      },
      async findMany({ model, modelKey = model, where, select, sortBy, ...page }) {
        const [limit, offset] = [page.limit, page.offset ?? 0].map(Number) as [number, number];
        for (const n of [limit, offset]) if (!Number.isSafeInteger(n) || n < 0) throw new TypeError(`A limit and an offset are whole numbers, not ${n}.`);
        if (!limit) return [];
        // SQL Server pages rows that have an order alone.
        const sort = sortBy ?? (sqlserver ? { field: "id", direction: "asc" } : undefined);
        const order = sort ? ` order by ${name(getFieldName({ model: modelKey, field: sort.field }))} ${sort.direction === "desc" ? "desc" : "asc"}` : "";
        const paged = sqlserver ? ` offset ${offset} rows fetch next ${limit} rows only` : ` limit ${limit} offset ${offset}`;
        return (await run([`select ${columnsOf(modelKey, select)} from ${tableOf(model)}`, ...matching(where), order + paged])) as any[];
      },
      async count({ model, where }) {
        return Number((await run([`select count(*) as n from ${tableOf(model)}`, ...matching(where)]))[0]!.n);
      },
      // One row at most, and none where nothing says which.
      update: async ({ model, modelKey = model, where, update }) => (where.length ? writeOne(model, modelKey, where, assigned(update as Row)) : null),
      updateMany: ({ model, where, update }) => writeAll(model, where, assigned(update)),
      incrementOne: ({ model, modelKey = model, where, increment, set = {} }) => writeOne(model, modelKey, where, [...assigned(set), ...Object.entries(increment).map(([column, by]): Sql => [`${name(column)} = ${name(column)} + `, bind(by)])]),
      async delete({ model, where }) {
        if (where.length) await run.none([`delete from ${tableOf(model)}`, ...matching(where)]);
      },
      deleteMany: ({ model, where }) => writeAll(model, where),
      consumeOne: ({ model, modelKey = model, where }) => writeOne(model, modelKey, where),
      // Loaded where it is asked for, by `npx auth generate` alone.
      createSchema: async ({ file }) => (await import("./better-auth-schema.ts")).schemaFile(database, options, file),
    };
  };
}
