// Better Auth takes and gives a date as a Date, and a JSON document as its value or, for
// node-postgres, its text. Reylo takes a date's text and a document's value, on every driver. Which
// columns hold either is in Better Auth's own tables.
import { initGetModelName } from "@better-auth/core/db/adapter";
import type { BetterAuthOptions } from "better-auth";
import { getAuthTables } from "better-auth/db";

/** Each table's columns by the type Better Auth gives them, under the names the database has for both. */
export type Fields = ReadonlyMap<string, ReadonlyMap<string, unknown>>;

export function fieldsOf(auth: BetterAuthOptions, usePlural = false): Fields {
  const schema = getAuthTables(auth), nameOf = initGetModelName({ usePlural, schema });
  return new Map(Object.keys(schema).map((key) => [nameOf(key).split(".").at(-1)!, new Map(Object.entries(schema[key]!.fields).map(([name, field]) => [field.fieldName ?? name, field.type]))]));
}

/** The table a statement reads or writes, past the aliases and the subquery a join puts it in. */
function tableOf(node: any): string {
  if (!node) return "";
  return node.kind === "TableNode" ? node.table.identifier.name : tableOf(node.into ?? node.table ?? node.from?.froms[0] ?? node.node);
}

/** The places among a write's parameters of the JSON documents it stores. */
export function documents(query: any, fields: Fields): number[] {
  const own = fields.get(tableOf(query));
  const stored: [string, any][] =
    query.kind === "InsertQueryNode"
      ? (query.values?.values ?? []).flatMap((row: any) => row.values.map((value: unknown, i: number) => [query.columns[i].column.name, row.kind === "PrimitiveValueListNode" ? { kind: "ValueNode" } : value]))
      : (query.updates ?? []).map((u: any) => [u.column.column?.name, u.value]);
  let place = 0;
  const found: number[] = [];
  for (const [name, value] of stored) {
    // Past a value that is no parameter, the places are no longer known.
    if (value.kind !== "ValueNode" || value.immediate) break;
    if (own?.get(name) === "json") found.push(place);
    place++;
  }
  return found;
}

/** `rows` with each date read. A joined table's columns are under names Better Auth gives them. MySQL's text has no zone, and holds UTC as `written` wrote it. */
export function read(rows: any[], query: unknown, fields: Fields): any[] {
  if (!rows.length) return rows;
  const own = fields.get(tableOf(query));
  const dates = Object.keys(rows[0]).filter((name) => own?.get(name) === "date" || [...fields].some(([table, columns]) => name.startsWith(`_joined_${table}_`) && columns.get(name.slice(table.length + 9)) === "date"));
  for (const row of dates.length ? rows : []) for (const name of dates) if (typeof row[name] === "string") row[name] = new Date(/(?:Z|[+-]\d\d(?::?\d\d)?)$/.test(row[name]) ? row[name] : `${row[name]}Z`);
  return rows;
}

/** A Date as the database takes its text, in UTC. */
export const written = (v: unknown, dialect: string): unknown => (!(v instanceof Date) ? v : dialect === "mysql" ? v.toISOString().slice(0, -1).replace("T", " ") : v.toISOString());
