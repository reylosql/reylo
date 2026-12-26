// Better Auth takes and gives a date as a Date, and a JSON document as its value or, for
// node-postgres, its text. Reylo takes a date's text and a document's value, on every driver. Which
// columns hold either is in Better Auth's own tables.
import type { BetterAuthOptions } from "better-auth";
import { initGetModelName } from "better-auth/adapters";
import { getAuthTables } from "better-auth/db";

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

/** How many parameters an expression binds. */
const bound = (node: any): number => (!node || typeof node !== "object" ? 0 : node.kind === "ValueNode" ? +!node.immediate : node.kind === "PrimitiveValueListNode" ? node.values.length : Object.values(node).reduce<number>((n, child) => n + bound(child), 0));

/** The places among a write's parameters of the JSON documents it stores. */
export function documents(query: any, fields: Fields): number[] {
  const own = fields.get(tableOf(query)), found: number[] = [];
  let place = 0;
  const store = (column: string | undefined, value: any) => {
    if (own?.get(column!) === "json" && (value.kind === "PrimitiveValueListNode" || value.kind === "ValueNode") && !value.immediate) found.push(place);
    place += value.kind === "PrimitiveValueListNode" ? 1 : bound(value);
  };
  for (const row of query.values?.values ?? []) row.values.forEach((value: any, i: number) => store(query.columns[i].column.name, row.kind === "PrimitiveValueListNode" ? row : value));
  for (const { column, value } of query.updates ?? []) store(column.column?.name, value);
  return found;
}

/** The zone mysql2 writes and reads a Date in: its `timezone`, the app's own by default. Every other driver's text is written in UTC. */
export function zoneOf(client: any): string {
  // A promise wrapper holds its pool or its connection, and a pool the settings of its connections.
  const { config } = client.pool ?? client.connection ?? client;
  const zone = (config?.connectionConfig ?? config)?.timezone;
  return zone === "local" || /^[+-]\d\d:\d\d$/.test(zone) ? zone : "Z";
}

/** `rows` as Better Auth reads them: a date as a Date, and an integer past 32 bits as a number. A joined table's columns are under names Better Auth gives them. */
export function read(rows: any[], query: unknown, fields: Fields, zone: string): any[] {
  if (!rows.length) return rows;
  const own = fields.get(tableOf(query));
  const dates = new Set(Object.keys(rows[0]).filter((name) => own?.get(name) === "date" || [...fields].some(([table, columns]) => name.startsWith(`_joined_${table}_`) && columns.get(name.slice(table.length + 9)) === "date")));
  for (const row of rows) {
    for (const [name, value] of Object.entries(row)) {
      if (typeof value === "string" && dates.has(name)) row[name] = dateOf(value, zone);
      else if (typeof value === "bigint") row[name] = Number.isSafeInteger(Number(value)) ? Number(value) : String(value);
    }
  }
  return rows;
}

/** A date from its text, in `zone` where it names none. */
function dateOf(text: string, zone: string): Date {
  const iso = text.replace(" ", "T");
  return new Date(/T.*(?:Z|[+-]\d\d(?::?\d\d)?)$/.test(iso) || zone === "local" ? iso : `${iso}${iso.includes("T") ? zone : ""}`);
}

/** A Date as the database takes its text. MySQL's names no zone, so it is written in `zone`. */
export function written(v: unknown, database: string, zone: string): unknown {
  if (!(v instanceof Date)) return v;
  if (database !== "mysql") return v.toISOString();
  const minutes = zone === "local" ? -v.getTimezoneOffset() : zone === "Z" ? 0 : +`${zone[0]}1` * (+zone.slice(1, 3) * 60 + +zone.slice(4));
  return new Date(+v + minutes * 60_000).toISOString().slice(0, -1).replace("T", " ");
}
