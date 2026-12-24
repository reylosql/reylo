import { afterAll, afterEach, beforeEach, expect, test } from "@jest/globals";
import { reylo } from "reylo/adapters/better-sqlite3";
import getUser from "../queries/get_user.sql";
import { adminPosts, publish } from "./blog.ts";
import { openDatabase } from "./db.ts";

const sqlite = openDatabase();
const db = reylo(sqlite);

// Each test runs inside a transaction that is rolled back, so the database stays as `setup` left it.
beforeEach(() => {
  sqlite.exec("begin");
});
afterEach(() => {
  sqlite.exec("rollback");
});
afterAll(() => {
  sqlite.close();
});

test("get_user.sql finds a user by id, or null", () => {
  expect(db.run(getUser, { id: 1 })).toMatchObject({ id: 1, name: "ada", email: "ada@example.com", role: "admin" });
  expect(db.run(getUser, { id: 99 })).toBeNull();
});

test("an admin publishes a post", () => {
  expect(publish(db, 1, "From Jest", null)).toEqual({ id: 3, title: "From Jest" });
  const posts = adminPosts(db);
  expect(posts.map((post) => `${post.title} by ${post.author}`)).toEqual(["Hello by ada", "Again by ada", "From Jest by ada"]);
});

test("a member cannot publish", () => {
  expect(() => publish(db, 2, "Nope", null)).toThrow("bob is not an admin");
});
