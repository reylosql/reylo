// mysql2 and mariadb through query(), for a server that takes no prepared statement (Cloudflare
// Hyperdrive answers one with "Hyperdrive does not currently support MySQL COM_STMT_PREPARE
// messages"), and for mariadb 2, which has no execute(). Reylo writes each value into the statement
// itself, at the places the engine found its placeholders (`marks`), and sends the text with no
// values, so a driver's own escaping and placeholder scan decide nothing.
//
// A place is a placeholder only for a session that reads the text's strings as the build did: under
// NO_BACKSLASH_ESCAPES a backslash escapes nothing, and under ANSI_QUOTES a double-quoted word is a
// name. So where the statement's reading turns on either (`sqlMode`), a session of another mode is
// refused rather than given a value at a place it reads as inside a string. A string is quoted with
// each quote doubled, which every sql_mode reads the same way, and a backslash in it is escaped as
// the session reads it. The mode is read on the connection the statement then runs on, rather than
// from the server's status flag, which can be stale after a stored routine changes it.
//
// A character outside ASCII is written only where both the driver and the session take the text as
// UTF-8, whose bytes for one are never a quote's or a backslash's: SJIS writes ¥ as 0x5c, and
// Node's latin1 keeps a character's low byte.
import { answer, isMariadb, isMysql2, isPool, MARIADB, mariadbOptions, mariadbRows, MYSQL2, mysql2Rows, promised, settings } from "./drivers-mysql.ts";
import type { AnyClient, Marks } from "./definition.ts";
import { sent, take, type Bound, type Driver, type Statement } from "./statement.ts";

type Q = Statement<"mysql">;

const refuse = (why: string): never => {
  throw new Error(`Reylo writes this statement's values into its text, since this server or driver binds none, and ${why}`);
};

/** The text a value is written as a string literal with, where it is one. */
const textOf = (v: unknown): string | undefined => (typeof v === "string" ? v : v !== null && typeof v === "object" && !(v instanceof Uint8Array || v instanceof Date) ? JSON.stringify(v) : undefined);

/**
 * A value as the literal the server reads as what a prepared statement binds for it: a number that
 * is no safe integer as a DOUBLE (`1.5e0`), never the DECIMAL `1.5` is, and a quoted literal in
 * parentheses, one expression as a bound value is, since MySQL joins quoted strings that stand side
 * by side, a comment between them too (`select :v 'label'`). A number stays bare, as LIMIT takes it.
 */
function literal(v: unknown, conn: AnyClient, escapes: boolean): string {
  switch (typeof v) {
    case "boolean":
      return v ? "TRUE" : "FALSE";
    case "bigint":
      return String(v);
    case "number":
      if (!Number.isFinite(v)) return refuse(`MySQL has no number ${v}.`);
      return Object.is(v, -0) ? "-0e0" : Number.isSafeInteger(v) || String(v).includes("e") ? String(v) : `${v}e0`;
  }
  if (v === null || v === undefined) return "NULL";
  if (typeof (v as { pipe?: unknown }).pipe === "function") return refuse("a statement's text can't hold a stream. Pass its bytes.");
  // `_binary`, since MySQL reads two bare hex literals in a bitwise operator as numbers.
  if (v instanceof Uint8Array) return `(_binary X'${Array.from(v, (b) => b.toString(16).padStart(2, "0")).join("")}')`;
  // In the connection's time zone, as a prepared statement binds one; its text holds no quote or backslash.
  if (v instanceof Date) return `(${conn.escape(v)})`;
  const quoted = textOf(v)!.replace(/'/g, "''");
  return `('${escapes ? quoted.replace(/\\/g, "\\\\") : quoted}')`;
}

/** Whether a character beside a placeholder could continue the literal written there (`?e1`, `?abc`), which a space keeps apart. */
const joins = (c: string | undefined) => c !== undefined && /[\w$'"`.]|[^\x00-\x7f]/.test(c);

/** `text` with the placeholder at each mark replaced by its value's literal. */
export function inlined(text: string, marks: Marks, values: unknown[], write: (v: unknown) => string): string {
  if (marks.length !== values.length) return refuse(`it has ${marks.length} placeholders for ${values.length} values.`);
  let out = "", at = 0;
  marks.forEach(([start, end], i) => {
    if (text.slice(start, end) !== "?") return refuse(`it holds ${JSON.stringify(text.slice(start, end))} at ${start}, not a placeholder ?.`);
    out += text.slice(at, start) + (joins(text[start - 1]) ? " " : "") + write(values[i]) + (joins(text[end]) ? " " : "");
    at = end;
  });
  return out + text.slice(at);
}

/** How a sql_mode reads the two things that decide a statement's strings. */
const mode = (escapes: boolean, ansi: boolean) => `${escapes ? "without" : "with"} NO_BACKSLASH_ESCAPES and ${ansi ? "with" : "without"} ANSI_QUOTES`;

/** What a driver's half of this is: a pool's connection taken and given back, a statement's first row as an array, and a statement run. */
type Client<T> = { readonly pool: boolean; readonly lends?: boolean; take(): Promise<AnyClient>; give(conn: AnyClient): unknown; ask(conn: AnyClient, sql: string): Promise<unknown[]>; run(conn: AnyClient, sql: string): Promise<T> };

/** The last run on each connection that has yet to give the driver its statement, having first to ask the session how it reads one. */
const handing = /* @__PURE__ */ new WeakMap<object, Promise<void>>();

async function written<T>(c: AnyClient, text: string, sqlMode: Q["sqlMode"], bound: Pick<Bound, "values" | "marks">, { pool, lends, take, give, ask, run }: Client<T>): Promise<T> {
  const { values, marks = values.length ? undefined : [] } = bound;
  if (!marks) return refuse("a query defined by hand needs `marks` there, the place of each placeholder in its text, which a build step writes.");
  const wide = values.some((v) => /[^\x00-\x7f]/.test(textOf(v) ?? ""));
  // Without a backslash or a character outside ASCII in a value, every session reads the values alike.
  const reads = values.length > 0 && (sqlMode !== undefined || wide || values.some((v) => textOf(v)?.includes("\\")));
  const key = c.connection ?? c, before = pool ? undefined : handing.get(key);
  // The statement goes to the driver before anything is awaited, so that the app's next call on the connection follows it.
  if (!before && !reads && !lends && !values.some((v) => v instanceof Date)) return run(c, inlined(text, marks, values, (v) => literal(v, c, true)));
  let end = () => {};
  const mine = new Promise<void>((resolve) => (end = resolve));
  const handed = () => {
    if (handing.get(key) === mine) handing.delete(key);
    end();
  };
  if (!pool) handing.set(key, mine);
  let conn = c;
  try {
    await before;
    if (pool) conn = await take();
    let escapes = true;
    if (reads) {
      const [flags, charset, zhong] = await ask(conn, `select @@session.sql_mode, @@session.character_set_client${wide ? ", hex(_binary '中')" : ""}`);
      escapes = !String(flags).includes("NO_BACKSLASH_ESCAPES");
      const ansi = String(flags).includes("ANSI_QUOTES"), built = sqlMode;
      if (built && (built.backslashEscapes !== escapes || built.ansiQuotes !== ansi)) return refuse(`it was built on a session whose sql_mode is ${mode(built.backslashEscapes, built.ansiQuotes)}, and this one's is ${mode(escapes, ansi)}, which reads the statement's strings otherwise. Give both one sql_mode.`);
      if (wide && !(String(charset).startsWith("utf8") && String(zhong).toUpperCase() === "E4B8AD")) return refuse(`this connection does not write its text in UTF-8 (the session reads ${charset}), so a character outside ASCII in a value could reach the server as a quote or a backslash. Connect with utf8mb4, and leave the session's charset as it is.`);
    }
    const running = run(conn, inlined(text, marks, values, (v) => literal(v, conn, escapes)));
    handed();
    return await running;
  } finally {
    handed();
    if (pool && conn !== c) await give(conn);
  }
}

type Cast = { type: string; string(encoding: string): string | null; buffer(): Uint8Array | null };
/** mysql2's text protocol, where every value is text: a DOUBLE by Number(), since mysql2 reads one digit by digit and misses the nearest for some, and a VECTOR as its bytes, since it reads a NULL one as []. */
export const castText = (f: Cast, next: () => unknown): unknown => {
  if (f.type === "DOUBLE" || f.type === "FLOAT") {
    const text = f.string("ascii");
    return text === null ? null : Number(text);
  }
  return /DECIMAL|JSON/.test(f.type) ? f.string("utf8") : f.type === "GEOMETRY" || f.type === "VECTOR" ? f.buffer() : next();
};

/** `disableEval`: mysql2's compiled parser refuses some column names, and a value written into the text names a column with no alias. */
export const PLAIN = { disableEval: true, namedPlaceholders: false };
const onMysql2 = (m: AnyClient) => ({
  pool: isPool(m),
  take: () => m.getConnection(),
  give: (conn: AnyClient) => conn.release(),
  ask: async (conn: AnyClient, sql: string) => (await conn.query({ sql, ...MYSQL2, ...PLAIN, typeCast: true }))[0][0],
});

/** Of a query's options: the statement as it was before its values went into it, for a log. */
export const WRITTEN: unique symbol = Symbol("reylo.written");
/** `answer`, whose error names the statement as it was before its values went into it: an app logs `error.sql`. */
const asWritten = (answer: Promise<any>, sql: string, text: string): Promise<any> =>
  answer.catch((error) => {
    if (error?.sql === sql) error.sql = text;
    throw error;
  });
export const unformatted = (m: AnyClient): void => {
  if (typeof settings(m)?.queryFormat === "function") refuse("the app's queryFormat would rewrite it. Connect without a queryFormat.");
};

/** Text MySQL reads as something other than SQL: strings, quoted names and comments. A backslash before a quote ends a string under one sql_mode and not under another, so a string that holds one never matches. */
const QUOTED = /'(?:[^'\\]|\\[^'"]|'')*'|"(?:[^"\\]|\\[^'"]|"")*"|`(?:[^`]|``)*`|--(?=[\s\x00-\x1f]|$)[^\n]*|#[^\n]*|\/\*[^]*?\*\/|[^'"`#/-]+|\/(?!\*)|-/y;

/** Each stretch of a statement's text that is SQL, up to the first MySQL may read either way. */
function* sql(text: string): Generator<readonly [start: number, end: number]> {
  for (let at = 0; at < text.length; ) {
    QUOTED.lastIndex = at;
    const token = QUOTED.exec(text)?.[0];
    if (token === undefined) return;
    if (token.length === 1 || !/^['"`#]|^--|^\/\*/.test(token)) yield [at, at + token.length];
    at += token.length;
  }
}
/** Refuses a statement written in place whose value stands inside a string, a quoted name or a comment, where its literal could end what it stands in. A server that prepares the statement refuses it itself. */
export function outside(text: string, marks: Marks): void {
  const plain = [...sql(text)];
  if (!marks.every(([start]) => plain.some(([from, to]) => start >= from && start < to))) throw new TypeError("A value stands inside a string, a quoted name or a comment of the statement, or after a string that holds a backslash and a quote. Take the value out of the quotes.");
}
/** Where a statement another tool wrote has its placeholders. */
export const placeholders = (text: string): Marks => [...sql(text)].flatMap(([from, to]) => Array.from(text.slice(from, to).matchAll(/\?/g), ({ index }) => [from + index, from + index + 1] as const));

/** Runs a statement on mysql2 with each value written into its text at its mark, for a server that prepares none. A `typeCast` asks for each value as Reylo reads one, and none for mysql2's own. */
export function onMysql2Text(m: AnyClient, text: string, marks: Marks, values: unknown[], { typeCast, ...options }: { readonly typeCast?: unknown }): Promise<any> {
  unformatted(m);
  outside(text, marks);
  return written(m, text, undefined, { values, marks }, { ...onMysql2(m), run: (conn, sql) => asWritten(conn.query({ sql, ...PLAIN, ...options, typeCast: typeCast ? castText : castDouble, [WRITTEN]: { sql: text, values } }), sql, text) });
}
/** mysql2's own reading of a value, but for a DOUBLE. */
export const castDouble = (f: Cast, next: () => unknown): unknown => (f.type === "DOUBLE" || f.type === "FLOAT" ? castText(f, next) : next());
/** A statement's text with its values in it, as `on`'s session reads them. */
export const textWith = (on: AnyClient, text: string, sqlMode: Q["sqlMode"], bound: Pick<Bound, "values" | "marks">): Promise<string> => written(on, text, sqlMode, bound, { ...onMysql2(on), run: async (_, sql) => sql });

/** mysql2's pools and connections, from its promise and its callback API. */
export const mysql2Text: Driver<"mysql"> = {
  dialect: "mysql",
  label: "a mysql2 pool or connection",
  is: isMysql2,
  run(c, q, bound) {
    const m = promised(c);
    unformatted(m);
    const signal = take(q, bound, true);
    return written(m, sent(q, bound.text), q.sqlMode, bound, {
      ...onMysql2(m),
      run: async (conn, sql) => {
        const [rows, fields] = await asWritten(conn.query({ sql, ...MYSQL2, ...PLAIN, typeCast: castText, ...(signal && { signal }), [WRITTEN]: { sql: sent(q, bound.text), values: bound.values } }), sql, sent(q, bound.text));
        return mysql2Rows(q, rows, fields, true);
      },
    });
  },
};

/** mariadb's pools and connections, from its promise and its callback API. */
export const mariadbText: Driver<"mysql"> = {
  dialect: "mysql",
  label: "a mariadb pool or connection",
  is: isMariadb,
  run: (c, q, bound) =>
    written(c, sent(q, bound.text), q.sqlMode, bound, {
      pool: isPool(c),
      // mariadb 2's callback pool names no column of a result, and a connection of its does.
      lends: isPool(c) && typeof c.execute !== "function",
      take: () => answer((done) => c.getConnection(done)),
      give: (conn) => answer((done) => conn.release(done)),
      ask: async (conn, sql) => (await answer((done) => conn.query({ sql, ...MARIADB }, undefined, done)))[0],
      run: async (conn, sql) => mariadbRows(q, await answer((done) => conn.query(mariadbOptions(conn, q, sql), undefined, done)), false),
    }),
};
