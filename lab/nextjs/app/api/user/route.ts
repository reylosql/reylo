import getUser from "../../../get_user.sql";
import { db } from "../../../db";
import { json } from "../../../json";

export async function GET(request: Request) {
  const id = Number(new URL(request.url).searchParams.get("id") ?? 1);
  const user = await db.run(getUser, { id });
  // `sql` is the statement as the engine rewrote it for the database.
  return json({ user, cardinality: getUser.cardinality, params: getUser.params, rewritten: getUser.sql });
}
