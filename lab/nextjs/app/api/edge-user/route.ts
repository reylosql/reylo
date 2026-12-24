// The query module on the edge runtime. postgres.js needs TCP sockets, which the edge runtime does
// not have, so the client here is a stub of node-postgres's Pool that answers with a fixed row, each
// value the text Postgres writes for it.
import { reylo } from "reylo/adapters/pg";
import getUser from "../../../get_user.sql";
import { json } from "../../../json";

export const runtime = "edge";

type Config = { values: unknown[]; types: { getTypeParser(oid: number, format: string): (text: string) => unknown } };
const COLUMNS: [name: string, oid: number, text: (id: unknown) => string | null][] = [
  ["id", 23, String], ["name", 25, () => "stub"], ["email", 25, () => null], ["role", 25, () => "member"], ["tags", 1009, () => "{}"], ["created_at", 1184, () => "1970-01-01 00:00:00+00"], ["big", 20, () => "7"],
];
const stub = {
  Client: class {},
  connect() {},
  on() {},
  async query({ values, types }: Config) {
    const row = COLUMNS.map(([, oid, text]) => { const value = text(values[0]); return value === null ? null : types.getTypeParser(oid, "text")(value); });
    return { rows: [row], fields: COLUMNS.map(([name, dataTypeID]) => ({ name, dataTypeID })) };
  },
};
const db = reylo(stub as never);

export async function GET(request: Request) {
  const id = Number(new URL(request.url).searchParams.get("id") ?? 1);
  const user = await db.run(getUser, { id });
  return json({ runtime: "edge", user, cardinality: getUser.cardinality, params: getUser.params });
}
