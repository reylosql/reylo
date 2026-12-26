// Better Auth takes and gives a date as a Date, and a JSON document as its value or, for
// node-postgres, its text. Reylo takes a date's text and a document's value, on every driver. Which
// columns hold either is in Better Auth's own tables.
import type { BetterAuthOptions } from "better-auth";
import { initGetModelName } from "better-auth/adapters";
import { getAuthTables } from "better-auth/db";
import type { Target } from "./dialect.ts";

/** Each table's columns by the type Better Auth gives them, under the names the database has for both. */
export type Fields = ReadonlyMap<string, ReadonlyMap<string, unknown>>;

export function fieldsOf(auth: BetterAuthOptions): Fields {
  const schema = getAuthTables(auth), nameOf = initGetModelName({ usePlural: false, schema });
  return new Map(Object.keys(schema).map((key) => [nameOf(key).split(".").at(-1)!, new Map(Object.entries(schema[key]!.fields).map(([name, field]) => [field.fieldName ?? name, field.type]))]));
}

/** The table a statement reads or writes, past the aliases and the subquery a join puts it in. */
function tableOf(node: any): string {
  if (!node) return "";
  return node.kind === "TableNode" ? node.table.identifier.name : tableOf(node.into ?? node.table ?? node.from?.froms[0] ?? node.node);
}

/** The types Better Auth keeps in a jsonb column. */
const DOCUMENTS = new Set<unknown>(["json", "string[]", "number[]"]);

/** How many parameters an expression binds. */
const bound = (node: any): number => (!node || typeof node !== "object" ? 0 : node.kind === "ValueNode" ? +!node.immediate : node.kind === "PrimitiveValueListNode" ? node.values.length : Object.values(node).reduce<number>((n, child) => n + bound(child), 0));

/** The places among a write's parameters of the JSON documents it stores. */
export function documents(query: any, fields: Fields): number[] {
  const own = fields.get(tableOf(query)), found: number[] = [];
  let place = 0;
  const store = (column: string | undefined, value: any) => {
    if (DOCUMENTS.has(own?.get(column!)) && (value.kind === "PrimitiveValueListNode" || value.kind === "ValueNode") && !value.immediate) found.push(place);
    place += value.kind === "PrimitiveValueListNode" ? 1 : bound(value);
  };
  for (const row of query.values?.values ?? []) row.values.forEach((value: any, i: number) => store(query.columns[i].column.name, row.kind === "PrimitiveValueListNode" ? row : value));
  for (const { column, value } of query.updates ?? []) store(column.column?.name, value);
  return found;
}

/**
 * The zone a MySQL driver writes a Date in, by its own settings (mysql2's `timezone`, the app's zone
 * by default): the one Better Auth's dates are in where it has run on the driver's client itself.
 * The driver is asked for the text of two dates half a year apart, so that a zone with a summer
 * time is told from a fixed one.
 */
export async function driverZone(ask: (sql: string, values: unknown[]) => Promise<Record<string, string>>): Promise<string> {
  const dates = [0, 6].map((month) => new Date(Date.UTC(2026, month, 15, 12)));
  const texts = Object.values(await ask("select cast(? as datetime) as a, cast(? as datetime) as b", dates));
  const minutes = texts.map((text, i) => (+new Date(`${text.replace(" ", "T")}Z`) - +dates[i]!) / 60_000);
  if (dates.every((date, i) => minutes[i] === -date.getTimezoneOffset())) return "local";
  const [offset] = minutes as [number, number];
  if (minutes[1] !== offset) throw new TypeError(`Better Auth's dates can't be told on this MySQL client, which writes them in a time zone of its own with a summer time: set its timezone to "local", "Z" or an offset.`);
  const size = Math.abs(offset), two = (n: number) => String(n).padStart(2, "0");
  return offset ? `${offset < 0 ? "-" : "+"}${two(Math.floor(size / 60))}:${two(size % 60)}` : "Z";
}

/** `rows` as Better Auth reads them: a date as a Date, and an integer past 32 bits as a number. A joined table's columns are under names Better Auth gives them. */
export function read(rows: any[], query: unknown, fields: Fields, target: Target): any[] {
  if (!rows.length) return rows;
  const own = fields.get(tableOf(query));
  const dates = new Set(Object.keys(rows[0]).filter((name) => own?.get(name) === "date" || [...fields].some(([table, columns]) => name.startsWith(`_joined_${table}_`) && columns.get(name.slice(table.length + 9)) === "date")));
  for (const row of rows) {
    for (const [name, value] of Object.entries(row)) {
      if (typeof value === "string" && dates.has(name)) row[name] = dateOf(value, name, target);
      else if (typeof value === "bigint") row[name] = Number.isSafeInteger(Number(value)) ? Number(value) : String(value);
    }
  }
  return rows;
}

/** A date from its text, in the target's zone where it names none. */
function dateOf(text: string, column: string, { database, zone }: Target): Date {
  const iso = text.replace(" ", "T");
  if (/T.*(?:Z|[+-]\d\d(?::?\d\d)?)$/.test(iso)) return new Date(iso);
  // node-postgres writes a Date to such a column in the process's zone, and every other library in UTC.
  if (database === "postgres" && [0, 6].some((month) => new Date(2026, month).getTimezoneOffset())) {
    throw new TypeError(`Better Auth's column "${column}" has no time zone, so its dates mean another time to each library that writes them, and this process is not in UTC. Make it a timestamptz: alter column "${column}" type timestamptz using "${column}" at time zone '<the zone it was written in>'.`);
  }
  return new Date(!iso.includes("T") || zone === "local" ? iso : `${iso}${zone}`);
}

/** A value as the database takes it: a Date as its text, which on MySQL names no zone, so it is written in the target's; and there an integer as a BigInt, since an older mysql2 binds a number as a DOUBLE, which MySQL takes for no LIMIT. */
export function written(v: unknown, { database, zone }: Target): unknown {
  if (!(v instanceof Date)) return database === "mysql" && Number.isInteger(v) ? BigInt(v as number) : v;
  if (database !== "mysql") return v.toISOString();
  // The driver's own text of it, by which the zone is told.
  if (!zone) return v;
  const minutes = zone === "local" ? -v.getTimezoneOffset() : zone === "Z" ? 0 : +`${zone[0]}1` * (+zone.slice(1, 3) * 60 + +zone.slice(4));
  return new Date(+v + minutes * 60_000).toISOString().slice(0, -1).replace("T", " ");
}
