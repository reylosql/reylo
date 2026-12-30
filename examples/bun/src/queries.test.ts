import { afterAll, expect, test } from "bun:test";
import { sql } from "reylo/sqlite";
import createPost from "../queries/create_post.sql";
import getUser from "../queries/get_user.sql";
import listPosts from "../queries/list_posts.sql";

afterAll(() => sql.close());

test("get_user finds ada, and null for an id nobody has", () => {
  const ada = sql.run(getUser, { id: 1 });
  expect(ada).toMatchObject({ id: 1, name: "ada", email: "ada@example.com", role: "admin" });
  expect(sql.run(getUser, { id: 999 })).toBeNull();
});

test("create_post returns the new row, which list_posts then lists", () => {
  // a transaction rolled back at the end, so the test leaves no row behind
  sql.exec("begin");
  try {
    const post = sql.run(createPost, { user_id: 1, title: "From the test", body: "draft" });
    expect(post.title).toBe("From the test");

    const posts = sql.run(listPosts, { role: "admin" });
    expect(posts.slice(0, 2)).toEqual([
      { id: 1, title: "Hello", body: "first post", author: "ada" },
      { id: 2, title: "Again", body: null, author: "ada" },
    ]);
    expect(posts.at(-1)).toEqual({ id: post.id, title: "From the test", body: "draft", author: "ada" });
  } finally {
    sql.exec("rollback");
  }
});
