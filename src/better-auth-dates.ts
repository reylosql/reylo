// Better Auth takes and gives a date as a Date, and Reylo as its text (src/better-auth.ts).
import type { BetterAuthOptions } from "better-auth";
import { initGetModelName } from "better-auth/adapters";
import { getAuthTables } from "better-auth/db";
import { bind, join, type Database, type Sql } from "./better-auth-sql.ts";

type Ask = (sql: Sql) => Promise<Record<string, any>[]>;

/** A Date to the database's text of it, and back. `ready` settles what zone a text with none is in, before anything is written. */
export function datesOf(database: Database, driver: string, auth: BetterAuthOptions, ask: Ask) {
  let zone = "Z", settled: Promise<void> | undefined;
  const settle = async () => {
    if (database === "postgres") await refuseZoneless(auth, ask);
    // Better Auth may have run on the app's own mysql2 client before, and left dates in the zone the client writes one in.
    if (driver.includes("mysql2")) zone = await driverZone(ask);
  };
  return {
    ready: () => (settled ??= settle().catch((error) => ((settled = undefined), Promise.reject(error)))),
    write(date: Date): string {
      if (database !== "mysql") return date.toISOString();
      const minutes = zone === "local" ? -date.getTimezoneOffset() : zone === "Z" ? 0 : +`${zone[0]}1` * (+zone.slice(1, 3) * 60 + +zone.slice(4));
      return new Date(+date + minutes * 60_000).toISOString().slice(0, -1).replace("T", " ");
    },
    read(text: string): Date {
      const iso = text.replace(" ", "T");
      return new Date(/T.*(?:Z|[+-]\d\d(?::?\d\d)?)$/.test(iso) || !iso.includes("T") || zone === "local" ? iso : `${iso}${zone}`);
    },
  };
}

/** The zone mysql2 writes a Date in, by its `timezone`: the process's by default. It is asked for the text of a date in each month, so that a zone whose offset changes is told from a fixed one. */
export async function driverZone(ask: Ask): Promise<string> {
  const dates = Array.from({ length: 12 }, (_, month) => new Date(Date.UTC(2026, month, 15, 12)));
  const [texts] = await ask(["select ", ...join(dates.map((date, i) => ["cast(", bind(date), ` as datetime) as d${i}`]), ", ")]);
  const minutes = dates.map((date, i) => (+new Date(`${texts![`d${i}`].replace(" ", "T")}Z`) - +date) / 60_000);
  if (dates.every((date, i) => minutes[i] === -date.getTimezoneOffset())) return "local";
  const offset = minutes[0]!, size = Math.abs(offset), two = (n: number) => String(n).padStart(2, "0");
  if (minutes.some((m) => m !== offset)) throw new TypeError(`This mysql2 client writes dates in a time zone whose offset changes, and that is not the process's, so Better Auth's can't be read back: set its timezone to "Z", "local" or an offset.`);
  return offset ? `${offset < 0 ? "-" : "+"}${two(Math.floor(size / 60))}:${two(size % 60)}` : "Z";
}

/** Refuses a Postgres `timestamp` among Better Auth's dates where the process is not in UTC: node-postgres writes a Date to one in the process's zone and every other library in UTC, so a session would end hours early or late. */
async function refuseZoneless(auth: BetterAuthOptions, ask: Ask): Promise<void> {
  if (![...Array(12).keys()].some((month) => new Date(2026, month).getTimezoneOffset())) return;
  const schema = getAuthTables(auth), nameOf = initGetModelName({ usePlural: false, schema });
  const zoneless = await ask(["select case when pg_table_is_visible(c.oid) then c.relname end as \"table\", n.nspname || '.' || c.relname as \"qualified\", a.attname as \"column\" from pg_attribute a join pg_class c on c.oid = a.attrelid join pg_namespace n on n.oid = c.relnamespace where a.atttypid = 'timestamp'::regtype and not a.attisdropped"]);
  const found = Object.entries(schema).flatMap(([key, { fields }]) => {
    const table = nameOf(key);
    return Object.entries(fields).filter(([field, { type, fieldName = field }]) => type === "date" && zoneless.some((z) => (z.table === table || z.qualified === table) && z.column === fieldName)).map(([field, { fieldName = field }]) => `"${table}"."${fieldName}"`);
  });
  if (found.length) throw new TypeError(`Better Auth can't tell what time these columns hold: ${found.join(", ")}. A Postgres timestamp names no time zone, libraries write one in different zones, and this process is not in UTC. Make each a timestamptz: alter column … type timestamptz using … at time zone 'UTC', or the zone it was written in.`);
}
