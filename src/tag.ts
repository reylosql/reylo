// The tag of Reylo's own MySQL and SQLite drivers (src/mysql.ts, src/sqlite.ts), which have none of
// their own: a statement written in place, whose values are bound and never written into its text.
// It takes what postgres.js's tag takes, since on Postgres the tag is postgres.js's.
//
// A helper, `sql(…)` around a value, writes what its place calls for, and that place is read from
// the words right before it alone. Anywhere else it is refused rather than guessed at.

import type { AbortSignal } from "./definition.ts";
import { PIECE, pieceOf, type Pieces } from "./piece.ts";

/** A name to write quoted, or a value the words before it say how to write. */
export class Helper {
  readonly first: unknown;
  readonly columns: readonly string[];
  constructor(first: unknown, columns: readonly string[]) {
    this.first = first;
    this.columns = columns;
  }
}

/** Part of a statement, written in place: its text, and the values between. */
export class Piece implements Pieces {
  readonly strings: readonly string[];
  readonly args: readonly unknown[];
  constructor(strings: readonly string[], args: readonly unknown[]) {
    this.strings = strings;
    this.args = args;
    // Set here, and not as a field, whose computed name a bundler keeps the class for.
    Object.defineProperty(this, PIECE, { value: true });
  }
}

/** How a statement runs, as its own methods ask. */
export type How = { values?: boolean; signal?: AbortSignal | undefined };

/** A statement written in place, which runs once, when it is first awaited. Inside another one it is a piece of it, and never runs. */
export class Pending<T> extends Piece implements PromiseLike<T> {
  readonly #run: (statement: Piece, how: How) => Promise<T>;
  readonly #how: How = {};
  #result: Promise<T> | undefined;
  constructor(strings: readonly string[], args: readonly unknown[], run: (statement: Piece, how: How) => Promise<T>) {
    super(strings, args);
    this.#run = run;
  }
  #begin = (): Promise<T> => (this.#result ??= this.#run(this, this.#how));
  then<A = T, B = never>(ok?: ((value: T) => A | PromiseLike<A>) | null, no?: ((reason: any) => B | PromiseLike<B>) | null): Promise<A | B> {
    return this.#begin().then(ok, no);
  }
  catch<B = never>(no?: ((reason: any) => B | PromiseLike<B>) | null): Promise<T | B> {
    return this.#begin().catch(no);
  }
  finally(done?: (() => void) | null): Promise<T> {
    return this.#begin().finally(done);
  }
  /** Each row as a list of its values, in the order the statement selects them. */
  values(): this {
    this.#how.values = true;
    return this;
  }
  /** Stops the statement when `signal` aborts, and rejects with its reason. */
  signal(signal: AbortSignal | undefined): this {
    this.#how.signal = signal;
    return this;
  }
  /** Runs the statement now, without waiting for it to be awaited. */
  execute(): this {
    void this.#begin();
    return this;
  }
  /** How it was asked to run. */
  static how = (statement: Pending<unknown>): How => statement.#how;
  /** Whether it has been sent. */
  static ran = (statement: Pending<unknown>): boolean => statement.#result !== undefined;
  get [Symbol.toStringTag](): string {
    return "Query";
  }
}

/** Whether a call of the tag is a statement written in place, and not a helper around a value. */
export const isTemplate = (first: unknown): first is TemplateStringsArray => Array.isArray(first) && Array.isArray((first as { raw?: unknown }).raw);

export type Written = { text: string; readonly values: unknown[]; /** Where each value's `?` stands in the text. */ readonly marks: [start: number, end: number][]; readonly quote: (name: string) => string };

/** The statement's text, a `?` for each value, and the values in their order. `quote` writes a name as the database does. */
export function write(statement: Pieces, quote: (name: string) => string): Written {
  const to: Written = { text: "", values: [], marks: [], quote };
  piece(statement, to);
  return to;
}

function piece({ strings, args }: Pieces, to: Written): void {
  strings.forEach((string, i) => {
    if (i) part(args[i - 1], to);
    to.text += string;
  });
}

function part(value: unknown, to: Written): void {
  const own = pieceOf(value);
  if (own) piece(own, to);
  else if (value instanceof Helper) helper(value, to);
  else if (Array.isArray(value) && value.length && value.every(pieceOf)) value.forEach((v, i) => (i && (to.text += " "), piece(pieceOf(v)!, to)));
  else bind(value, to);
}

function bind(value: unknown, to: Written): void {
  if (value === undefined) throw new TypeError("A value written into sql`…` is undefined. Pass null for NULL.");
  if (Array.isArray(value)) throw new TypeError("An array written into sql`…` goes through sql(…), as in `where id in ${sql(ids)}`, or through JSON.stringify() for a JSON column.");
  if (value instanceof Date && Number.isNaN(+value)) throw new TypeError("A Date written into sql`…` is invalid, and is no value of the database's.");
  if (value instanceof Helper || pieceOf(value)) return part(value, to);
  to.marks.push([to.text.length, to.text.length + 1]);
  to.text += "?";
  to.values.push(value);
}

/** The places a helper goes, by the text right before it. */
const PLACES = /* @__PURE__ */ (() => {
  const name = String.raw`(?:[\w$]+|"[^"]+"|\`[^\`]+\`)`;
  return {
    insert: new RegExp(String.raw`\b(?:insert|replace)\b[\w\s]*\binto\s+${name}(?:\s*\.\s*${name})?\s*$`, "i"),
    values: /\bvalues\s*$/i,
    set: /\b(?:set|on\s+duplicate\s+key\s+update)\s*$/i,
    in: /\bin\s*$/i,
    listed: /\bin\s*\(\s*$/i,
  } as const;
})();

/** A helper's value by its key. An undefined one is refused, as in postgres.js: a misspelled key would write NULL. */
function given(of: any, key: string): unknown {
  if (of[key] === undefined) throw new TypeError(`The value of "${key}" given to sql(…) is undefined. Pass null for NULL.`);
  return of[key];
}

function helper({ first, columns }: Helper, to: Written): void {
  const list = (items: readonly unknown[], each: (item: any) => void) => items.forEach((item, i) => (i && (to.text += ", "), each(item)));
  const name = (n: string) => void (to.text += String(n).split(".").map(to.quote).join("."));
  // The words right before it, and no more: a name is 64 characters at most.
  const before = to.text.slice(-400), place = (Object.keys(PLACES) as (keyof typeof PLACES)[]).find((p) => PLACES[p].test(before));
  const rows = Array.isArray(first) ? first : [first];
  const keyed = rows.length > 0 && rows.every((r) => typeof r === "object" && r !== null && !Array.isArray(r) && !(r instanceof Date) && !(r instanceof Uint8Array) && !(r instanceof Piece));
  const names = () => (columns.length ? columns : Object.keys(rows[0] as object));
  const row = (r: any, keys: readonly string[]) => {
    to.text += "(";
    list(keys, (key) => bind(given(r, key), to));
    to.text += ")";
  };
  // It would be read as names, which are true of every row.
  if (place === "listed" && Array.isArray(first)) throw new TypeError("After `in`, sql(…) writes its own parentheses: `where id in ${sql(ids)}`.");
  if (place === "in") {
    if (!Array.isArray(first)) throw new TypeError("After `in`, sql(…) takes an array.");
    to.text += "(";
    if (!first.length) to.text += "null";
    list(first, (v) => bind(v, to));
    to.text += ")";
  } else if (keyed && place === "insert") {
    const keys = names();
    to.text += "(";
    list(keys, name);
    to.text += ") values ";
    list(rows, (r) => row(r, keys));
  } else if (keyed && place === "values") list(rows, (r) => row(r, names()));
  else if (place === "values" && rows.length && rows.every(Array.isArray)) list(rows, (r: unknown[]) => row(r, Object.keys(r)));
  else if (keyed && place === "set" && !Array.isArray(first)) {
    const keys = names();
    if (!keys.length) throw new TypeError("sql(…) after `set` was given nothing to set.");
    list(keys, (key) => {
      name(key);
      to.text += " = ";
      bind(given(first, key), to);
    });
  } else if (typeof first === "string") list([first, ...columns], name);
  else if (rows.length && rows.every((r) => typeof r === "string") && (!place || place === "listed")) list(rows, name);
  else throw new TypeError("sql(…) takes a name, or a value right after `insert into t`, `values`, `set` or `in`.");
}

/** A result's rows, with what the statement did beside them. */
export type Rows<Row> = Row[] & {
  /** How many rows it returned, or wrote where it returns none. */
  readonly count: number;
  /** Each column of the result, in order: its name, the database's own type of it, and the table it comes from, where it comes from one. */
  readonly columns: readonly { readonly name: string; readonly type: number | string | null; readonly table?: string | null | undefined }[];
};

/** What a tag's helper takes, on every database. */
export interface Helpers {
  /** A table's or a column's name, quoted. */
  (name: string, ...names: string[]): Helper;
  /** An object or a list of them after `insert into t`, `values` or `set`, or a list of values after `in`. */
  (value: object, ...columns: string[]): Helper;
}

/**
 * The driver's own client, made callable: a call of it is the tag's, `own` holds what Reylo adds,
 * and everything else is the client's, so that code written for the driver runs on it unchanged.
 * `through` is given each method of the client's, where calls of it are the connection's to order.
 */
export function callable<T extends object>(client: T, tag: (...args: any[]) => unknown, own: Record<PropertyKey, unknown>, through: (key: PropertyKey, method: (...args: any[]) => any) => (...args: any[]) => unknown = (_, method) => method): any {
  const bound = new Map<PropertyKey, { from: unknown; to: unknown }>();
  return new Proxy(tag, {
    get(_, key) {
      if (Object.hasOwn(own, key)) return own[key];
      const value = Reflect.get(client, key, client);
      if (typeof value !== "function" || key === "constructor") return value;
      // A driver's method reads its own private state, which only the client itself has.
      const kept = bound.get(key);
      if (kept?.from === value) return kept.to;
      // A function of a driver's may hold others, as postgres.js's typed() holds the app's own types.
      // What ends a scope is found by its symbol, and Node 24 takes no bound function there.
      const to = Object.assign(through(key, typeof key === "symbol" ? (...args: any[]) => value.apply(client, args) : value.bind(client)), value);
      bound.set(key, { from: value, to });
      return to;
    },
    set: (_, key, value) => (Object.hasOwn(own, key) ? Reflect.set(own, key, value) : Reflect.set(client, key, value, client)),
    has: (_, key) => Object.hasOwn(own, key) || Reflect.has(client, key),
    defineProperty: (_, key, property) => Reflect.defineProperty(own, key, property),
    getPrototypeOf: () => Reflect.getPrototypeOf(client),
  });
}
