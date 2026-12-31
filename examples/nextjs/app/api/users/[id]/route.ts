import { sql } from "reylo/postgres";
import getUser from "@/queries/get_user.sql";

export async function GET(_request: Request, { params }: RouteContext<"/api/users/[id]">) {
  const id = Number((await params).id);
  const user = Number.isSafeInteger(id) ? await sql.run(getUser, { id }) : null;
  //    ^? { id: number; name: string; email: string | null; role: "admin" | "member"; created_at: string } | null
  if (!user) return Response.json({ error: "not found" }, { status: 404 });
  return Response.json(user);
}
