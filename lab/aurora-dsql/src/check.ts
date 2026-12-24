// A live check of Reylo on Aurora DSQL: the queries in ../queries are typed against the cluster
// DATABASE_URL names, then run with pg over a pool whose password is a fresh IAM token.
import assert from "node:assert/strict";
import { DsqlSigner } from "@aws-sdk/dsql-signer";
import pg from "pg";
import { reylo } from "reylo/adapters/pg";
import addBook from "../queries/add_book.sql";
import booksByAuthor from "../queries/books_by_author.sql";
import createAuthor from "../queries/create_author.sql";

const url = new URL(process.env.DATABASE_URL ?? "");
const hostname = url.hostname;
const region = hostname.split(".")[2];
const signer = new DsqlSigner({ hostname, region });

const pool = new pg.Pool({
  host: hostname,
  user: "admin",
  database: "postgres",
  ssl: true,
  // A token lasts 15 minutes, and a new connection signs a new one.
  password: () => signer.getDbConnectAdminAuthToken(),
});
const db = reylo(pool);

const email = `ada-${Date.now()}@example.com`;
const author = await db.run(createAuthor, { email, profile: { bio: "First programmer" } });
assert.equal(author.email, email);
assert.ok(!Number.isNaN(Date.parse(author.joined_at)));
await db.run(addBook, { author_id: author.id, title: "Notes", price: "12.50", published: "1843-09-01" });
const books = await db.run(booksByAuthor, { email });
assert.equal(books.length, 1);
assert.equal(books[0].title, "Notes");
assert.equal(books[0].price, "12.50");
assert.deepEqual(books[0].profile, { bio: "First programmer" });

// A nested transaction undoes its own work alone, and `tx.try()` leaves the transaction usable, each
// on a savepoint: `mistake` undoes the one, and a price past the column's precision fails the other.
const mistake = new Error("undo the nested transaction");
const book = (title: string, author_id = author.id) => ({ author_id, title, price: null, published: null });
const nested = async (on: Pick<typeof db, "transaction">) => {
  await on.transaction(async (tx) => {
    await tx.run(addBook, book("Kept"));
    await assert.rejects(tx.transaction(async (inner) => {
      await inner.run(addBook, book("Undone"));
      throw mistake;
    }), mistake);
    const { error } = await tx.try(addBook, { ...book("Refused"), price: "123456789.00" });
    assert.equal(error?.code, "22003");
    await tx.run(addBook, book("Kept after"));
  });
  const titles = (await db.run(booksByAuthor, { email })).map(({ title }) => title);
  assert.deepEqual(titles, ["Kept", "Kept after", "Notes"]);
  await pool.query("delete from books where title like 'Kept%'");
};
await nested(db);

// On a connection the app holds, the server alone says whether the app opened a transaction on it:
// it refuses a savepoint outside one, as Postgres does.
const held = await pool.connect();
await assert.rejects(held.query("savepoint outside"), { code: "25P01" });
await nested(reylo(held));
await held.query("begin");
await reylo(held).transaction((tx) => tx.run(addBook, book("The app's own")));
await held.query("rollback");
held.release();
assert.deepEqual((await db.run(booksByAuthor, { email })).map(({ title }) => title), ["Notes"]);

await pool.query("delete from books where author_id = $1", [author.id]);
await pool.query("delete from authors where id = $1", [author.id]);
await pool.end();
console.log("ok: typed and ran 3 queries on Aurora DSQL, in transactions inside transactions too");
