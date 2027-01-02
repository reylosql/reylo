// Clauses a query takes with `.extend(...)`, and the count `count(query)` puts around one: the file's
// statement as written, inside a query of Reylo's that filters, sorts, pages or counts the rows it
// returns. The statement itself is never rewritten. A filter or a sort is a fragment of the app's own SQL, in the database's own dialect,
// written with the `where` or `orderBy` tag: a column taken from a query (`posts.$title`) is written
// as its name in the query around the statement, and every other value is bound as a parameter, so
// no value is ever written into the text. SQL Server and ClickHouse need each value's type, which the
// fragment writes after it (`${7}::int`), as a statement writes a parameter's. A filter only removes rows, so the file's types hold for every row the
// query around it returns.
//
// Each clause carries its own `assemble`, so an app that imports no clause bundles no SQL writer.
import * as mysql from "./mysql-values.ts";
import { writeFloat } from "./postgres-values.ts";
import type { Dialect } from "./definition.ts";
import { FRAGMENT, pieceOf, type Pieces } from "./piece.ts";
import { CLAUSE, isClause, MODULE } from "./query-internals.ts";
import { query as queryOf, type Query } from "./query.ts";
import * as sqlite from "./sqlite-values.ts";
import { columnNames, oneValue, type Param, type Statement, type Write } from "./statement.ts";
import { ParameterError } from "./values.ts";

// What marks a column, a fragment and a clause: registered symbols, which no JSON a request carries
// can hold, so a value the app binds is never read as SQL, and a query another copy of reylo built
// takes them too.
/** The key of a column's name. */
export const COLUMN: unique symbol = Symbol.for("reylo.column");

/**
 * A column of a query's rows, the query's `$` and the column's name, which a fragment writes as the column's name.
 *
 * @preview A new release may change it.
 */
export interface Column<K extends string = string, V = unknown> {
  readonly [COLUMN]: K;
  /** The column's type, for the type check alone. */
  readonly "~value"?: V;
}

/**
 * A fragment of SQL from the `sql` tag: its text, and between each piece a column, a value it binds, or another fragment.
 *
 * @preview A new release may change it.
 */
export interface Fragment<Need = any> {
  readonly [FRAGMENT]: { readonly strings: readonly string[]; readonly values: readonly unknown[] };
  /** The columns the fragment names, for the type check alone: a query whose rows lack one takes no clause of it. */
  readonly "~need"?: (row: Need) => void;
}

/** Where a clause goes in the query around the statement. */
export type Stage = "where" | "order" | "limit" | "offset" | "count";

/** What `.extend` hands a clause's `assemble`: each clause of the query, in the order they were given. */
export type ClauseBody = { readonly stage: Stage; readonly fragment?: Fragment; readonly n?: number; readonly assemble: Assemble };

/** The statement `q` with `clauses`: the one function every clause carries. */
export type Assemble = (q: Statement, clauses: readonly Clause[]) => Statement;

/**
 * A clause a query takes with `.extend(...)`: `where`, `orderBy`, `limit`, `offset`. `Need` is the
 * columns it names, which the query's rows must hold (any, for an annotation that takes every clause).
 *
 * @preview A new release may change it.
 */
export interface Clause<Need = any> {
  readonly [CLAUSE]: ClauseBody;
  readonly "~need"?: (row: Need) => void;
}

type Intersection<U> = (U extends unknown ? (u: U) => void : never) extends (i: infer I) => void ? I : never;

// A fragment that names no column needs nothing, which a union would take for everything.
type Named<N> = unknown extends N ? never : N;

/** The columns one value names: a column's `{ name: type }`, a nested fragment's own (each of a union of fragments chosen at run time), and none for any other value, one typed `any` included. */
type NeedOne<V> = 0 extends 1 & V ? never : V extends Column<infer K, infer T> ? { [k in K]: T } : V extends Fragment<infer N> ? Named<N> : never;

/** The columns a fragment's values name, each value read on its own, so that one typed `any` hides none of the others'. */
type NeedOf<Vs extends readonly unknown[]> = Intersection<{ [I in keyof Vs]: NeedOne<Vs[I]> }[number]>;

/**
 * A fragment of the app's own SQL, to keep or choose at run time and write inside a filter or a
 * sort: `const published = sql\`${posts.$published_at} is not null\``. A query's column (`$` and its
 * name) is written as its name, a fragment as its own SQL, and any other value is bound as a parameter.
 *
 * @preview A new release may change it.
 */
export function sql<const Vs extends readonly unknown[]>(strings: TemplateStringsArray, ...values: Vs): Fragment<NeedOf<Vs>> {
  if (!Array.isArray(strings)) throw new TypeError("sql, where and orderBy are tags: write where`${posts.$points} > ${7}`, and a fragment from sql inside one, as where`${fragment}`.");
  return { [FRAGMENT]: { strings: [...strings], values } };
}

/**
 * Keeps the rows the filter holds true for: `.extend(where\`${posts.$points} > ${7}\`)`, written as
 * `sql` writes a fragment. Several are joined with `and`.
 *
 * @preview A new release may change it.
 */
export function where<const Vs extends readonly unknown[]>(strings: TemplateStringsArray, ...values: Vs): Clause<NeedOf<Vs>> {
  return { [CLAUSE]: { stage: "where", fragment: sql(strings, ...values) as Fragment, assemble } };
}

/**
 * Sorts the rows: `.extend(orderBy\`${posts.$published_at} desc nulls last\`)`, written as `sql`
 * writes a fragment. Several sort in the order they are given.
 *
 * @preview A new release may change it.
 */
export function orderBy<const Vs extends readonly unknown[]>(strings: TemplateStringsArray, ...values: Vs): Clause<NeedOf<Vs>> {
  return { [CLAUSE]: { stage: "order", fragment: sql(strings, ...values) as Fragment, assemble } };
}

/**
 * Returns `n` rows at most.
 *
 * @preview A new release may change it.
 */
export function limit(n: number): Clause {
  return { [CLAUSE]: { stage: "limit", n, assemble } };
}

/**
 * Leaves out the first `n` rows.
 *
 * @preview A new release may change it.
 */
export function offset(n: number): Clause {
  return { [CLAUSE]: { stage: "offset", n, assemble } };
}

/**
 * Counts the rows a query returns, as a query of one number: `await db.run(count(posts.extend(where\`…\`)), params)`.
 * The count keeps the query's filters and leaves out its sorts, which change no count. It takes a
 * query that returns any number of rows, and refuses one that pages them: count the query before
 * `limit()` and `offset()`.
 *
 * @preview A new release may change it.
 */
export function count<Params, Row, D extends Dialect, E>(query: Query<Params, Row, "many", D, E>): Query<Params, number, "one", D, E> {
  // A clause given beside the query, as a count was once given beside its clauses, would count no
  // filter at all. Any other argument is a callback's, as `queries.map(count)` passes an index.
  for (let i = 1; i < arguments.length; i++) {
    if (isClause(arguments[i])) throw new TypeError("count() takes the query alone, with its clauses given to .extend() first: count(posts.extend(where`…`)).");
  }
  const q = (query as { readonly [MODULE]?: Statement } | null | undefined)?.[MODULE];
  if (!q) throw new TypeError("count() takes a query and counts the rows it returns: count(posts), or count(posts.extend(where`…`)).");
  return queryOf(assemble(q, [{ [CLAUSE]: { stage: "count", assemble } }]), query.raw) as never;
}

const isColumn = (v: unknown): v is Column => v !== null && typeof v === "object" && COLUMN in v;

// What comes in order: a filter and a sort read the same rows whichever comes first, a page takes
// them sorted and filtered, and a count counts them.
const RANK: Record<Stage, number> = { where: 0, order: 0, limit: 1, offset: 1, count: 2 };
const NAME: Record<Stage, string> = { where: "A filter", order: "A sort", limit: "limit()", offset: "offset()", count: "count()" };

// Which fragments contribute SQL the engine hasn't read. A count drops the sorts, not the filters.
function fragmentStage(clause: Clause, counting: boolean) {
  const stage = clause[CLAUSE].stage;
  return stage === "where" || (stage === "order" && !counting) ? stage : undefined;
}

// The statement `q` with `clauses`: the clauses it already holds, from an earlier `.extend`, and
// these after them, all in one query around the statement they were first given to.
function assemble(q: Statement, given: readonly Clause[]): Statement {
  const query = q.composed?.base ?? q;
  const clauses = [...(q.composed?.clauses ?? []), ...given];
  const where = query.source ? `${query.source}: ` : "";
  // A query a clause can't go around is the code's error; a clause it can't take may be a request's.
  const refuse = (why: string): never => {
    throw new TypeError(`${where}${why}`);
  };
  const reject = (why: string): never => {
    throw new ParameterError(`${where}${why}`);
  };
  // A count is one number, which has no rows left to filter, sort, page or count again.
  const counts = given.some((c) => c[CLAUSE].stage === "count");
  if (q.composed?.clauses.some((c) => c[CLAUSE].stage === "count")) {
    refuse(counts ? "count() takes a query that returns a list of rows, and this one is a count already." : "A count takes no clauses: give them to the query it counts, as count(posts.extend(where`…`)).");
  }
  // What the query around the statement needs of it, whether it filters, sorts, pages or counts its rows.
  const subject = counts ? "count() takes a query" : "A query takes clauses";
  const { dialect, count, outer } = query;
  const tsql = dialect === "sqlserver", clickhouse = dialect === "clickhouse", typed = tsql || clickhouse;
  // The rows the clauses filter are the statement's, so its cardinality is theirs.
  if (count !== undefined) refuse(`${subject} where it returns a list of rows, and this statement returns ${count === 0 ? "none" : "one row at most"}.`);
  // The engine says what about a query a query around it would undo, for a statement it read as a
  // query; a module without it holds another statement, or was built before reylo said.
  if (outer === undefined) refuse(`${subject} where Reylo read its statement as a query, and this one is not. A query defined by hand passes outer: {} with defineQuery, where its statement ends with no order by, no limit and no lock.`);
  if (outer!.limit) refuse(`${counts ? subject : "A query takes limit() and offset()"} where its statement doesn't page its rows itself, and this one ends with its own limit: leave the limit out of the file.`);
  if (outer!.order) refuse(`${subject} where its statement doesn't sort its rows itself, and this one ends with its own order by, which a query around it need not keep: ${outer!.picks ? "put the statement in a from of its own, since its distinct on keeps rows by that order" : "leave the order by out of the file"}.`);
  if (outer!.lock) refuse(`${subject} where its statement locks no rows, and this one locks the rows it reads, every one before ${counts ? "the count counts" : "the clauses filter"} them.`);
  if (outer!.writes) refuse(`${subject} where its statement only reads, and this one writes in its with, which a database takes only at the top of a statement.`);
  if (oneValue(query)) refuse(`${subject} over its columns, and this statement returns one value per row, a column it gives no name: name it with \`as\`.`);
  if (!query.row) refuse(`${subject} over its columns, and a query defined by hand without its columns names none.`);
  // A query around the statement reads its columns by name, which a database refuses (MySQL, SQL
  // Server) or reads as ambiguous (Postgres) where two share one. MySQL, SQL Server and SQLite compare
  // column names without regard to case, SQLite its ASCII letters alone, and SQLite renames the second.
  const names = new Set<string>();
  const seen = new Map<string, string>();
  const fold = (name: string) => (dialect === "postgres" || clickhouse ? name : dialect === "sqlite" ? name.replace(/[A-Z]/g, (c) => c.toLowerCase()) : name.toLowerCase());
  for (const name of columnNames(query)) {
    if (tsql && !name) refuse(`${subject} over its columns by name, and it returns one with none: name it with \`as\`.`);
    const folded = fold(name);
    const first = seen.get(folded);
    if (first !== undefined) refuse(`${subject} over its columns by name, and it returns two named "${first}"${first === name ? "" : ` and "${name}"`}: name one with \`as\`.`);
    seen.set(folded, name);
    names.add(name);
  }
  // The clauses go in the query's order, so one given after a later stage would go before it: a
  // filter or a sort after the page.
  let last: Stage = "where";
  const once = new Set<Stage>();
  for (const c of clauses) {
    const stage = c[CLAUSE].stage;
    if (RANK[stage] < RANK[last]) reject(`${NAME[stage]} can't come after ${NAME[last]}: a query filters and sorts its rows, then pages them, so give it before.`);
    if (stage !== "where" && stage !== "order") {
      if (once.has(stage)) reject(`A query takes one ${NAME[stage]}.`);
      once.add(stage);
    }
    if (RANK[stage] > RANK[last]) last = stage;
  }
  const counting = once.has("count");
  // The query a count goes around is the code's, so one that pages is the code's error.
  if (counting && (once.has("limit") || once.has("offset"))) refuse("count() counts the rows a query's filters keep, and takes a query with no limit() or offset(): count the query before it pages them.");
  const quote = (n: string) =>
    dialect === "mysql" ? `\`${n.replaceAll("`", "``")}\`` : tsql ? `[${n.replaceAll("]", "]]")}]` : `"${clickhouse ? n.replace(/["\\]/g, "\\$&") : n.replaceAll('"', '""')}"`;
  // The statement up to its last token, where the engine found one followed by semicolons or
  // comments: a semicolon can't stand inside the parentheses around it, and SQLite reads a block
  // comment left open to the end of the text. Where it doesn't (a query defined by hand), a semicolon
  // that ends the text is one all the same: a string or a name can't end it, and one in a comment
  // ends nothing.
  const inner = outer!.end === undefined ? beforeSemicolons(query.sql) : query.sql.slice(0, outer!.end);
  // A count is a number on every driver: Postgres and MySQL count in a 64-bit integer, which their
  // drivers read as a bigint, so it is read as a double, exact far past any count of rows. ClickHouse's
  // is read as the UInt64 it is, which the result names.
  const counted = dialect === "postgres" ? "count(*)::float8" : dialect === "mysql" ? "cast(count(*) as double)" : tsql ? "cast(count_big(*) as float)" : "count(*)";
  const params: Param[] = [...query.params];
  // The type of each value on a database that is told it.
  const declare = params.map((_, i) => query.declare?.[i]);
  // A value, bound under a name no other value of the statement's has, which an error about it
  // names: the SQL it writes is a stand-in, which the placeholder replaces once the text is whole, so
  // that each placeholder's mark is its own and never a `?` or a `$1` inside a column's name.
  const taken = new Set(params.map((p) => (typeof p === "number" ? "" : p[0])));
  // The cast written around each bound value's placeholder, in the order they stand in the text.
  const casts: (readonly [string, string] | undefined)[] = [];
  const bind = (v: unknown, name: string, write: Write | undefined, cast?: readonly [string, string], type?: string): string => {
    casts.push(cast);
    // ClickHouse's placeholder is the name itself, which holds no point.
    const named = (n = "") => (clickhouse ? `with.${name}${n}`.replaceAll(".", "_") : `with.${name}${n}`);
    let bound = named();
    for (let n = 2; taken.has(bound); n++) bound = named(`.${n}`);
    taken.add(bound);
    params.push([bound, 1, write, v]);
    declare.push(type);
    return STAND_IN;
  };
  // How each database's drivers bind a value with no type of its own, and a whole number.
  const writeAny = dialect === "postgres" ? writeFloat : dialect === "mysql" ? mysql.writeAny : sqlite.writeValue;
  const writeWhole = dialect === "postgres" || typed ? undefined : dialect === "mysql" ? mysql.writeInteger : sqlite.writeInteger;
  // A fragment's text read as its database reads it: a value written inside a string, a quoted name
  // or a comment would be text there, which a driver that writes values into the statement writes
  // in as SQL, so it is refused, as is a fragment that leaves one open. One that ends in a line
  // comment ends its line, so the comment takes in none of the SQL written after it.
  const closed = (fragment: string, stage: string): string => {
    const read = readText(fragment, dialect);
    for (let at = fragment.indexOf(STAND_IN); at !== -1; at = fragment.indexOf(STAND_IN, at + 1)) {
      if (!read.code[at]) reject(`A ${stage} binds a value inside a string, a quoted name or a comment, where it would be text: write the value outside the quotes, as \`like \${"%" + text + "%"}${tsql ? "::nvarchar(200)" : clickhouse ? "::String" : ""}\`.`);
    }
    if (read.end === "open") reject(`A ${stage} leaves a string, a quoted name or a comment open: close it within the fragment.`);
    return read.end === "line" ? `${fragment}\n` : fragment;
  };
  // The refusal of the first value with no type, said once each fragment is read: one in quotes is told of the quotes.
  let untyped: string | undefined;
  // A fragment's SQL: its text as written, a column as its name, a nested fragment as its own SQL,
  // and any other value bound. A value left undefined is the app's to leave out with its clause.
  const write = ({ strings, args }: Pieces, stage: string): string => {
    let out = strings[0] ?? "";
    args.forEach((v, i) => {
      const piece = pieceOf(v);
      let after = strings[i + 1] ?? "";
      if (isColumn(v)) {
        if (!names.has(v[COLUMN])) reject(`A ${stage} names the column "${v[COLUMN]}", which this query doesn't return: it returns ${[...names].map((n) => `"${n}"`).join(", ")}.`);
        out += `reylo_query.${quote(v[COLUMN])}`;
      } else if (piece) out += closed(write(piece, stage), stage);
      else if (v === undefined) reject(`A ${stage} binds undefined at its value ${i + 1}: give the clause only where its value is defined.`);
      // A clause or a query is no value: a condition or a sort nests as a sql fragment, and a subquery is SQL the fragment writes.
      else if (isClause(v)) reject(`A ${stage} holds a clause at its value ${i + 1}: nest a condition or a sort as a sql fragment, sql\`…\`, rather than as a where or an orderBy.`);
      else if (v !== null && typeof v === "object" && MODULE in v) reject(`A ${stage} holds a query at its value ${i + 1}: a clause binds values, so write a subquery as SQL in the fragment.`);
      // A fragment's value has no SQL type of its own, so it goes to the driver as it is: a Date,
      // a decimal or an object reaches each driver as one of its own choosing (node:sqlite reads an
      // object as its named parameters), so the app writes the text it means. A value whose class
      // is a codec's type (a Temporal value, a decimal library's) names its type, and binds as a
      // parameter of that type takes it, through the codecs' run time its module passes.
      else {
        const binding = query.codecRuntime?.bindingOf?.(v, dialect);
        if (typed) {
          const type = typeAt(after);
          if (!type) untyped ??= `A ${stage} binds its value ${i + 1} with no type, which ${tsql ? "SQL Server" : "ClickHouse"} is told of every value: write the type after it, as \`\${value}::${tsql ? "nvarchar(200)" : "String"}\`.`;
          else after = after.slice(type[0].length);
          // The driver writes the value as its type takes it.
          out += bind(v, `${stage}.${i + 1}`, typeof binding === "object" ? query.codecRuntime!.writerOf(binding, dialect) : undefined, undefined, type?.[1]);
        } else if (typeof binding === "object") out += bind(v, `${stage}.${i + 1}`, query.codecRuntime!.writerOf(binding, dialect), binding.cast);
        else {
          const what = binding ?? unbindable(v, dialect);
          if (what) reject(`A ${stage} binds ${what} at its value ${i + 1}: a clause binds a string, a number, a bigint, a boolean, null or bytes${dialect === "postgres" ? ", or an array of them," : ""} as one value, and a value of a type js.codecs gives (a Temporal value, a decimal library's) where the query returns or takes one and its database has a column of that type. Bind its text, as JSON.stringify(value), date.toISOString() or decimal.toString(), and cast it in the fragment where the database needs a type.`);
          out += bind(v, `${stage}.${i + 1}`, writeAny);
        }
      }
      out += after;
    });
    return out;
  };
  const own = (fragment: Fragment, stage: string) => closed(write(pieceOf(fragment)!, stage), stage);
  const rows = (n: number | undefined, what: string): number => {
    if (typeof n !== "number" || !Number.isSafeInteger(n) || n < 0) reject(`${what} takes a whole number of rows, 0 or more; got ${typeof n === "string" ? JSON.stringify(n) : String(n)}.`);
    // -0 is 0, which a driver that writes values into the text writes as `-0e0`.
    return n! + 0;
  };
  // The page is bound, as a statement's own `limit :n` is, so that every page is one statement,
  // which a driver prepares once.
  const page = (stage: "limit" | "offset") => {
    const clause = clauses.find((c) => c[CLAUSE].stage === stage);
    return clause && rows(clause[CLAUSE].n, `${stage}()`);
  };
  const [limited, offsetted] = [page("limit"), page("offset")];
  const bindRows = (n: number, stage: "limit" | "offset") => bind(n, stage, writeWhole, undefined, tsql ? "bigint" : clickhouse ? "UInt64" : undefined);
  // SQL Server takes a limit alone as a `top`, and fetches no 0 rows after an offset, so that a page of none skips none.
  const top = tsql && limited !== undefined && (offsetted === undefined || limited === 0);
  const opening = `select ${counting ? `${counted} as count` : top ? `top (${bindRows(limited, "limit")}) *` : "*"} from (\n`;
  let text = "\n) reylo_query";
  const filters = clauses.filter((c) => fragmentStage(c, counting) === "where").map((c) => `(${own(c[CLAUSE].fragment!, "filter")})`);
  if (filters.length) text += ` where ${filters.join(" and ")}`;
  // A sort leaves the count of the rows as it is, so a count takes none. A value that is a whole
  // sort key is the same for every row, so it sorts nothing: the database's own analysis refuses one
  // in a statement, and a clause does too.
  const sorts = clauses
    .filter((c) => fragmentStage(c, counting) === "order")
    .map((c) => {
      const sort = own(c[CLAUSE].fragment!, "sort");
      if (sortKeys(sort, dialect).some((key) => key === STAND_IN)) reject("A sort binds a value as a whole sort key, which is the same for every row and sorts nothing: sort by a column, or choose a sql fragment by the value.");
      return sort;
    });
  if (untyped !== undefined) refuse(untyped);
  if (sorts.length) text += ` order by ${(tsql ? unrepeated(sorts, [...names]) : sorts).join(", ")}`;
  if (tsql) {
    if (offsetted !== undefined && !top) text += `${sorts.length ? "" : " order by (select null)"} offset ${bindRows(offsetted, "offset")} rows${limited === undefined ? "" : ` fetch next ${bindRows(limited, "limit")} rows only`}`;
  } else {
    if (limited !== undefined) text += ` limit ${bindRows(limited, "limit")}`;
    else if (offsetted !== undefined && (dialect === "mysql" || dialect === "sqlite")) text += dialect === "mysql" ? " limit 18446744073709551615" : " limit -1";
    if (offsetted !== undefined) text += ` offset ${bindRows(offsetted, "offset")}`;
  }
  // SQL Server takes a `with` only at the start of a statement, so the query around it goes after its own.
  const start = outer!.with ?? 0;
  let written = inner.slice(0, start);
  // Each stand-in as the dialect's placeholder, inside the cast its value takes, its mark at its
  // place in the text, which a driver that takes the statement in pieces or writes values into it reads.
  const added: (readonly [number, number])[] = [];
  const put = (sql: string): void =>
    sql.split(STAND_IN).forEach((piece, i) => {
      if (i) {
        const n = query.params.length + added.length, [before, after] = casts[added.length] ?? ["", ""];
        const placeholder = dialect === "postgres" ? `$${n + 1}` : tsql ? `@p_${n + 1}` : clickhouse ? `{${(params[n] as readonly [string])[0]}:${declare[n] as string}}` : "?";
        written += before;
        added.push([written.length, written.length + placeholder.length]);
        written += placeholder + after;
      }
      written += piece;
    });
  put(opening);
  const shift = written.length - start;
  written += inner.slice(start);
  put(text);
  const marks = [...(query.marks ?? []).map(([from, to]) => (from < start ? ([from, to] as const) : ([from + shift, to + shift] as const))), ...added];
  // Only a filter or a sort holds SQL the engine hasn't read. A query's order is its sort's now, which may tie.
  const { readOnly, ordered: _, ...rest } = query;
  const composed: Statement = {
    ...rest,
    sql: written,
    params,
    ...(typed && { declare }),
    // A statement with no parameters needs no marks of its own for the clauses' to hold.
    marks: query.marks === undefined && query.params.length ? undefined : marks,
    ...(readOnly && !filters.length && !sorts.length && { readOnly }),
    // SQLite names a column as its table does, but inside a query as the statement writes it, whose letters can differ in case.
    composed: { base: query, clauses, ...(dialect === "sqlite" && !counting && { name: (name: string) => seen.get(fold(name)) ?? name }) },
  };
  if (!counting) return composed;
  // A count is one row of one number: none of the statement's columns, or what reads them.
  return { ...composed, row: (v) => v[0], names: ["count"], read: [(v) => Number(v)], columns: clickhouse ? ["UInt64"] : undefined, oids: undefined, live: undefined, key: undefined, count: 1 };
}

/** The type written after a value, `::nvarchar(200)` or `::Array(Nullable(String))`, as a statement's own cast is read (engine/core/src/structured.rs, `plain_type_at`), with the text up to its end. */
function typeAt(text: string): readonly [written: string, type: string] | undefined {
  const name = /^\s*::\s*(double\s+precision|character\s+varying|[a-z_]\w*(?:\s+unsigned\b)?)/i.exec(text);
  if (!name) return undefined;
  const start = name[0].length;
  let end = start;
  // Its arguments, to the parenthesis that closes them, past the quotes of a time zone or a label.
  if (/^\s*\(/.test(text.slice(start))) {
    let depth = 0;
    for (const { 0: token, index } of text.slice(start).matchAll(/'(?:[^'\\]|\\[^])*'|[()]/g)) {
      if (token === "(") depth++;
      else if (token === ")" && --depth === 0) {
        end = start + index + 1;
        break;
      }
    }
  }
  return [text.slice(0, end), name[1]! + text.slice(start, end).trim()];
}

/** The text before the semicolons and whitespace that end it, read back from its end once; the text itself where none of them is a semicolon. */
function beforeSemicolons(text: string): string {
  let cut = text.length;
  for (let at = text.length; at > 0; at--) {
    const c = text.charCodeAt(at - 1);
    if (c === 59) cut = at - 1;
    else if (c !== 32 && (c < 9 || c > 13)) break;
  }
  return text.slice(0, cut);
}

// What a bound value's SQL is until the text is whole: a character no statement's text holds.
const STAND_IN = "\u0000";

/**
 * What a clause can't bind as one value, named for its error, or undefined for one it can: a string,
 * a finite number, a bigint, a boolean, null or bytes on every dialect, and on Postgres an array of
 * them, nested for more than one dimension, which its drivers write as an array. Bytes are read by their tag rather than by `instanceof`, so
 * that bytes made in another realm (Jest's environment, a vm context) are bytes: a Buffer's tag is
 * Uint8Array's.
 */
function unbindable(v: unknown, dialect: Dialect): string | undefined {
  // A number that isn't finite is no value SQLite holds, and a driver writes it as its own choice.
  if (typeof v === "number" && !Number.isFinite(v)) return `${v}`;
  if (v === null || ["string", "number", "bigint", "boolean"].includes(typeof v)) return undefined;
  if (typeof v !== "object") return typeof v === "undefined" ? "undefined" : `a ${typeof v}`;
  if (Object.prototype.toString.call(v) === "[object Uint8Array]") return undefined;
  // A Postgres array may nest, for a column of more than one dimension, but holds no empty one.
  if (Array.isArray(v)) return dialect !== "postgres" ? "an array" : v.some((e) => (Array.isArray(e) && !e.length) || unbindable(e, dialect)) ? "an array holding a value it can't bind" : undefined;
  if (v instanceof Date) return "a Date";
  const temporal = /^\[object (Temporal\.\w+)\]$/.exec(Object.prototype.toString.call(v));
  return temporal ? `a ${temporal[1]}` : "an object";
}

/** What a reading of SQL text found: which characters are code, the comments, and whether it ends in code, in a line comment, or inside a string, a quoted name or a block comment. */
export type Reading = { readonly code: Uint8Array; readonly comments: readonly (readonly [number, number])[]; readonly end: "code" | "line" | "open" };

/**
 * `text` read as `dialect` reads its strings, quoted names and comments, the rules of
 * engine/core/src/lexical.rs, which engine/core/tests/lexical.json holds this to. MySQL's text is
 * read each way a session's sql_mode reads it (a backslash in a string as an escape or as itself, a
 * double quote as a string's or a name's), and a character is code only where every reading has it
 * so: a clause can't know the session's mode.
 */
export function readText(text: string, dialect: Dialect): Reading {
  if (dialect !== "mysql") return readMode(text, dialect, false);
  const readings = [readMode(text, "mysql", true), readMode(text, "mysql", false), readMode(text, "mysql", true, true)];
  const ends = readings.map((r) => r.end);
  return {
    code: readings[0]!.code.map((c, i) => readings.every((r) => r.code[i]) ? c : 0),
    comments: readings[0]!.comments,
    end: ends.includes("open") ? "open" : ends.includes("line") ? "line" : "code",
  };
}

/** `text` read as `dialect` reads it, a backslash in a MySQL string escaping the next character where `escapes` (no NO_BACKSLASH_ESCAPES), and a MySQL double quote opening a name rather than a string where `ansiQuotes`. */
export function readMode(text: string, dialect: Dialect, escapes: boolean, ansiQuotes = false): Reading {
  const code = new Uint8Array(text.length);
  const comments: [number, number][] = [];
  const word = (c: string | undefined) => c !== undefined && /[\p{L}\p{N}_$]/u.test(c);
  const clickhouse = dialect === "clickhouse", nests = dialect === "postgres" || dialect === "sqlserver" || clickhouse;
  let i = 0;
  // Past a quote that opens at `i`: a doubled quote stays inside, and a backslash escapes the next character where `slash`. False where it never closes.
  const quoted = (q: string, slash: boolean): boolean => {
    for (i++; i < text.length; i++) {
      if (slash && text[i] === "\\") i++;
      else if (text[i] === q) {
        if (text[i + 1] !== q) return ++i > 0;
        i++;
      }
    }
    return false;
  };
  const open = (): Reading => ({ code, comments, end: "open" });
  while (i < text.length) {
    const c = text[i]!;
    const start = i;
    // `--` begins a comment on MySQL only before an ASCII space or control character, which a value's
    // placeholder never is; `#` begins one there too, and on ClickHouse before a space or a `!`, as `//` does.
    if (
      (c === "-" && text[i + 1] === "-" && (dialect !== "mysql" || /[\t\n\v\f\r \x01-\x1f\x7f]/.test(text[i + 2] ?? " "))) ||
      (c === "#" && (dialect === "mysql" || (clickhouse && /[ !]/.test(text[i + 1] ?? "")))) ||
      (clickhouse && c === "/" && text[i + 1] === "/")
    ) {
      while (i < text.length && text[i] !== "\n" && !((dialect === "postgres" || dialect === "sqlserver") && text[i] === "\r")) i++;
      comments.push([start, i]);
      if (i === text.length) return { code, comments, end: "line" };
    } else if (dialect === "mysql" && (text.startsWith("/*!", i) || text.startsWith("/*M!", i))) {
      // MySQL and MariaDB run what such a comment holds as SQL, so it is read as code.
      code[i++] = 1;
    } else if (c === "/" && text[i + 1] === "*") {
      // MySQL and SQLite end a block comment at the first `*/`, and the others nest one in another.
      let depth = 1;
      for (i += 2; i < text.length && depth > 0; ) {
        if (text[i] === "*" && text[i + 1] === "/") (depth--, (i += 2));
        else if (nests && text[i] === "/" && text[i + 1] === "*") (depth++, (i += 2));
        else i++;
      }
      comments.push([start, i]);
      if (depth > 0) return open();
    } else if (c === "'") {
      // A Postgres string escapes with a backslash only as E'…'.
      const slash = dialect === "mysql" ? escapes : clickhouse || (dialect === "postgres" && (text[i - 1] === "e" || text[i - 1] === "E") && !word(text[i - 2]));
      if (!quoted("'", slash)) return open();
    } else if (c === '"') {
      if (!quoted('"', clickhouse || (dialect === "mysql" && escapes && !ansiQuotes))) return open();
    } else if (c === "`" && dialect !== "postgres" && dialect !== "sqlserver") {
      if (!quoted("`", clickhouse)) return open();
    } else if (c === "[" && dialect === "sqlserver") {
      if (!quoted("]", false)) return open();
    } else if (clickhouse && (c === "‘" || c === "“")) {
      const close = text.indexOf(c === "‘" ? "’" : "”", i + 1);
      if (close === -1) return open();
      i = close + 1;
    } else if (c === "[" && dialect === "sqlite") {
      const close = text.indexOf("]", i + 1);
      if (close === -1) return open();
      i = close + 1;
    } else {
      const tag = c !== "$" || word(text[i - 1]) ? null : dialect === "postgres" ? /^\$(?:[\p{L}_][\p{L}\p{N}_]*)?\$/u.exec(text.slice(i)) : clickhouse ? /^\$\w*\$/.exec(text.slice(i)) : null;
      const close = tag ? text.indexOf(tag[0], i + tag[0].length) : -1;
      if (close !== -1) i = close + tag![0].length;
      // A ClickHouse heredoc is one only where its tag closes it.
      else if (tag && !clickhouse) return open();
      else code[i++] = 1;
    }
  }
  return { code, comments, end: "code" };
}

/** A sort's items, split at its commas outside parentheses, each as written and with the text of its code alone. */
function sortItems(sort: string, dialect: Dialect): { text: string; code: string }[] {
  const { code } = readText(sort, dialect);
  const items = [{ text: "", code: "" }];
  let depth = 0;
  for (let i = 0; i < sort.length; i++) {
    const c = sort[i]!, item = items.at(-1)!;
    if (code[i] && c === "," && depth === 0) {
      items.push({ text: "", code: "" });
      continue;
    }
    item.text += c;
    if (!code[i]) continue;
    if (c === "(") depth++;
    else if (c === ")") depth--;
    item.code += c;
  }
  return items;
}

/** A sort's keys, each without its direction and where its NULLs sort, and without what isn't code. */
export const sortKeys = (sort: string, dialect: Dialect): string[] => sortItems(sort, dialect).map(({ code }) => code.replace(/(\s+(asc|desc))?(\s+nulls\s+(first|last))?\s*$/i, "").trim());

/** SQL Server's sorts, without one that sorts by what an earlier one does already, which it refuses and which would sort nothing more. */
function unrepeated(sorts: readonly string[], columns: readonly string[]): string[] {
  const seen = new Set<string>();
  return sorts.flatMap((sort) => sortItems(sort, "sqlserver")).flatMap(({ text }) => {
    // Two that bind a value may bind two.
    if (!text.includes(STAND_IN) && seen.size === seen.add(sortsBy(text, columns)).size) return [];
    return [text.trimStart()];
  });
}

/** What the item of a T-SQL sort sorts by, one text for each way to write it, as the server compares two: the column it is, by its name or its number, else its expression without its comments, its direction and the parentheses around it. engine/core/tests/sqlserver-sorts.json holds it and Rust's (rust/reylo-build/src/clauses.rs, `sorts_by`) to the same answers. */
export function sortsBy(item: string, columns: readonly string[]): string {
  let text = "", at = 0;
  for (const [from, to] of readText(item, "sqlserver").comments) {
    text += `${item.slice(at, from)} `;
    at = to;
  }
  const words = (text + item.slice(at)).match(/'(?:[^']|'')*'|\[(?:[^\]]|\]\])*\]|"(?:[^"]|"")*"|[\p{L}\p{N}_$#@]+|\S/gu) ?? [];
  if (words.length > 1 && /^(?:asc|desc)$/i.test(words.at(-1)!)) words.pop();
  // In a subquery, whose tables have columns of their own, a name may be another's.
  const alone = !words.some((word) => /^select$/i.test(word));
  const by: string[] = [];
  words.forEach((word, i) => {
    const name = word[0] === "[" ? word.slice(1, -1).replaceAll("]]", "]") : word[0] === '"' ? word.slice(1, -1).replaceAll('""', '"') : word;
    const column = alone && words[i + 1] !== "(" ? (columns.find((c) => c === name) ?? columns.find((c) => c.toLowerCase() === name.toLowerCase())) : undefined;
    if (column === undefined) by.push(alone && !/^['["]/.test(word) ? word.toLowerCase() : word);
    else {
      if (by.at(-1) === ".") by.length -= 2;
      by.push(`[${column}]`);
    }
  });
  for (let depth = 0; by[0] === "(" && by.findIndex((word) => (depth += word === "(" ? 1 : word === ")" ? -1 : 0) === 0) === by.length - 1; depth = 0) {
    by.shift();
    by.pop();
  }
  const counted = by.length === 1 ? columns[Number(by[0]) - 1] : undefined;
  return counted === undefined ? by.join(" ") : `[${counted}]`;
}
