import assert from "node:assert/strict";
import { after, test } from "node:test";
import { sql } from "reylo/sqlite";
import createPost from "../queries/create_post.sql";
import getUser from "../queries/get_user.sql";
import listPosts from "../queries/list_posts.sql";

after(() => sql.close());

test("get_user finds ada, and null for an id nobody has", () => {
  const ada = sql.run(getUser, { id: 1 });
  assert.equal(ada?.name, "ada");
  assert.equal(ada?.role, "admin");
  assert.equal(sql.run(getUser, { id: 999 }), null);
});

test("create_post returns the new row, which list_posts then lists", () => {
  // a transaction rolled back at the end, so the test leaves no row behind
  sql.exec("begin");
  try {
    const post = sql.run(createPost, { user_id: 1, title: "From the test", body: "draft" });
    assert.equal(post.title, "From the test");

    const posts = sql.run(listPosts, { role: "admin" });
    assert.deepEqual(posts.map((p) => p.title).slice(0, 2), ["Hello", "Again"]);
    assert.equal(posts[1]?.body, null);
    assert.ok(posts.every((p) => p.author === "ada"));
    assert.equal(posts.at(-1)?.id, post.id);
  } finally {
    sql.exec("rollback");
  }
});
