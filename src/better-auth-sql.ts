// The statements reylo/better-auth writes (src/better-auth.ts): their parts, and what runs one.
import { defineQuery } from "./query.ts";

/** What a `reylo()` returns, on any driver. */
export type Handle = { run(query: any, params?: any): any; transaction?(f: (tx: any) => any): any };

/** Each database Better Auth runs on: how it quotes a name, and what stands for a value. */
export const DATABASES = {
  postgres: { quotes: '""', at: (i: number) => `$${i}` },
  mysql: { quotes: "``", at: () => "?" },
  sqlite: { quotes: '""', at: () => "?" },
  sqlserver: { quotes: "[]", at: (i: number) => `@p_${i}` },
};
export type Database = keyof typeof DATABASES;

/** A value in a statement, and whether it is a document for a Postgres `jsonb` column: a driver can't tell one from an array or a text. */
export class Value {
  readonly of: unknown;
  readonly document: boolean;
  constructor(of: unknown, document = false) {
    this.of = of;
    this.document = document;
  }
}
/** A statement: its text, and each value in its place. */
export type Sql = (string | Value)[];
export const bind = (value: unknown): Value => (value instanceof Value ? value : new Value(value));
export const join = (all: Sql[], by: string): Sql => all.flatMap((sql, i) => (i ? [by, ...sql] : sql));

export type Row = Record<string, any>;
/** A statement's rows, and what one that returns none does. */
export type Run = { (sql: Sql): Promise<Row[]>; none(sql: Sql): Promise<void> };

/** What runs a statement on the handle, with each Date in it as `write` gives it. */
export function runOn(database: Database, on: Handle, write: (date: Date) => unknown = (date) => date): Run {
  const send = async (parts: Sql, cardinality: "many" | "none") => {
    // Where each value stands, for a driver that writes the values into the text.
    const params: string[] = [], marks: [number, number][] = [], inputs: Row = {}, values: Row = {};
    let sql = "";
    for (const part of parts) {
      if (typeof part === "string") sql += part;
      else {
        const param = `p${params.length + 1}`, mark = DATABASES[database].at(params.push(param));
        marks.push([sql.length, sql.length + mark.length]);
        sql += mark;
        values[param] = part.of instanceof Date ? write(part.of) : part.of;
        if (part.document) inputs[param] = { type: { kind: "json" } };
      }
    }
    return on.run(defineQuery({ dialect: database, sql, params, inputs, cardinality, marks } as any), values);
  };
  return Object.assign(async (sql: Sql) => (await send(sql, "many")) as Row[], { none: async (sql: Sql) => void (await send(sql, "none")) });
}
