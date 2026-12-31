import { createServer, type ServerResponse } from "node:http";
import { json } from "node:stream/consumers";
import { sql } from "reylo/mysql";
// Each .sql import is a typed query: the types come from the database (tsconfig.json's content
// mapper), and webpack turns the file into a module (webpack.config.mjs).
import getUser from "../queries/get_user.sql";
import listPosts from "../queries/list_posts.sql";
import createPost from "../queries/create_post.sql";
import lastInsertId from "../queries/last_insert_id.sql";

const server = createServer(async (req, res) => {
  const { pathname } = new URL(req.url!, "http://localhost");
  try {
    if (req.method === "GET" && pathname === "/posts") {
      return send(res, 200, await sql.run(listPosts));
    }
    const user = /^\/users\/(\d+)$/.exec(pathname);
    if (req.method === "GET" && user) {
      const row = await sql.run(getUser, { id: Number(user[1]) });
      return row ? send(res, 200, row) : send(res, 404, { error: "no such user" });
    }
    if (req.method === "POST" && pathname === "/posts") {
      const input = (await json(req)) as { user_id: number; title: string; body?: string | null };
      // MySQL has no `returning`: the insert resolves to void, and last_insert_id() reads the new
      // id on the same connection, which a transaction keeps.
      const { id } = await sql.transaction(async (tx) => {
        await tx.run(createPost, { user_id: input.user_id, title: input.title, body: input.body ?? null });
        return tx.run(lastInsertId);
      });
      return send(res, 201, { id });
    }
    send(res, 404, { error: "not found" });
  } catch (error) {
    send(res, 500, { error: String(error) });
  }
});

// A 64-bit integer is a BigInt, which JSON.stringify refuses: it is written as its text.
function send(res: ServerResponse, status: number, body: unknown) {
  res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body, (_, v) => (typeof v === "bigint" ? String(v) : v)));
}

const port = Number(process.env.PORT ?? 3000);
server.listen(port, () => console.log(`listening on http://localhost:${port}`));

// A signal stops new connections, and the client closes after the last request is answered.
// `once`, because a signal can arrive more than once and each server.close() emits "close".
server.once("close", () => sql.close());
for (const signal of ["SIGINT", "SIGTERM"]) {
  process.on(signal, () => server.close());
}
