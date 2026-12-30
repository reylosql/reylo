# Driver matrix

A live test of Reylo's adapters ([src/adapters/](../../src/adapters/)): every driver version and every client object a user can hold, run through the adapter its package goes to, `reylo(client).run(query, params)`, against real servers. Each job names its adapter, and none is tried in turn. The matrix imports the run time by relative path, so it tests whatever `src/` holds when it runs.

```sh
./run.sh                    # servers, type check, every job; writes results.json and RESULTS.md
./run.sh --only mysql2      # only the jobs whose id contains "mysql2" (the result files are not rewritten)
node typecheck/check.ts     # the type check alone; writes typecheck/results.json and typecheck/RESULTS.md
node compare.ts [file]      # the last run's rows beside RESULTS.md's, or an earlier one's: git show <commit>:lab/driver-matrix/RESULTS.md > .out/before.md
```

`node runner.ts` with no `--only` rewrites RESULTS.md, so take the earlier one from git before comparing. With `--merge` beside `--only`, which takes several substrings with commas between, the jobs that ran replace their rows in the recorded results, and the others keep the rows of the last run in `.out/`.

Each job runs in its own process: Node 26.7.0 by default, Node 24.19.0 for the second node:sqlite job, Bun 1.4.4 for Bun.sql and bun:sqlite. The jobs call those binaries directly rather than through nub, because nub adds polyfills (a global `WebSocket`, for one) that a user's plain Node does not have. The binaries can be changed with `DM_NODE26`, `DM_NODE24` and `DM_BUN`.

## Coverage

| Package | Versions | Target | Client shapes |
| --- | --- | --- | --- |
| pg | 8.23.0, 7.18.2 | Postgres 14 (local) | Pool, connected Client, PoolClient from `pool.connect()`, PoolClient inside BEGIN/COMMIT |
| postgres | 4.2.0, 4.1.1, 3.4.9 | Postgres 14 (local) | `sql`, `sql.begin(tx)`, `tx.savepoint(sp)`, `sql.reserve()` |
| @electric-sql/pglite | 0.6.3, 0.5.8, 0.4.6, 0.3.16, 0.2.17 | in-process | PGlite, `db.transaction(tx)`, PGlite inside BEGIN/COMMIT by hand |
| @neondatabase/serverless | 1.1.0, 0.10.4, 0.9.5 | Postgres 14 behind a local Neon proxy | Pool, Client, PoolClient, PoolClient inside BEGIN/COMMIT (all over WebSocket), `neon()` over HTTP, `neon(url, { fullResults: true })` |
| pg-promise | 12.7.1 | Postgres 14 (local) | `db`, `db.task(t)`, `db.tx(t)`, nested `t.tx(t2)` (a savepoint), a task inside BEGIN/COMMIT by hand |
| slonik | 49.12.0 | Postgres 14 (local), with Slonik's own type parsers | the pool, a connection from `pool.connect(c)`, `pool.transaction(tx)`, nested `tx.transaction(sp)` (a savepoint), a connection inside BEGIN/COMMIT by hand |
| @vercel/postgres | 0.10.0, over its own @neondatabase/serverless 0.9.5 | Postgres 14 behind a local Neon proxy | `sql` (also exported as `db`), `createPool()`, a connected `createClient()`, a client from `pool.connect()`, that client inside BEGIN/COMMIT |
| knex | 3.3.0, 2.5.1, over pg 8.23.0 | Postgres 14 (local) | the instance, `knex.transaction(trx)`, the savepoint `trx.transaction(sp)`, the transaction `await knex.transaction()` hands out, committed or rolled back by hand |
| Bun.sql | Bun 1.4.4 | Postgres 14, MySQL 8.4, MySQL 8.0, SQLite file | `sql`, `sql.begin(tx)`, `tx.savepoint(sp)`, `sql.reserve()` (not on SQLite), and on SQLite `sql` inside BEGIN/COMMIT by hand |
| mysql2 | 3.24.5, 3.15.3, 2.3.3 | MySQL 8.4, MySQL 8.0 | promise Pool, Connection, PoolConnection, PoolConnection inside `beginTransaction()`; callback Pool, Connection and PoolConnection passed without `.promise()` |
| mariadb (a MySQL client) | 3.5.4, 3.4.5, 2.5.6 | MySQL 8.4 | Pool, Connection, PoolConnection, PoolConnection inside `beginTransaction()`; `mariadb/callback` Connection, Pool, and PoolConnection inside `beginTransaction()`. 2.5.6 runs through `reylo/adapters/mariadb-hyperdrive`, and `reylo/adapters/mariadb` refuses it (S9) |
| mysql2 and mariadb through `reylo/adapters/mysql2-hyperdrive` and `reylo/adapters/mariadb-hyperdrive` | 3.24.5, 3.5.4 | MySQL 8.4 | the shapes of the two rows above |
| @planetscale/database | 2.0.0, 1.20.2 | MySQL 8.4 behind ps-http-sim | `connect()` Connection, Client, `conn.transaction(tx)`, a Connection inside BEGIN/COMMIT by hand; 2.0.0, which Reylo refuses (S9) |
| better-sqlite3 | 13.0.3, 12.11.1; 11.10.0 on Node 24 from a source build (9.6.0, 8.7.0: see below) | SQLite file | Database, `db.transaction(fn)` |
| node:sqlite | Node 26.7.0, Node 24.19.0 | SQLite file | DatabaseSync, DatabaseSync inside BEGIN/COMMIT, `db.createTagStore()`, `db.createTagStore().db` |
| bun:sqlite | Bun 1.4.4 | SQLite file | Database, `db.transaction(fn)` |
| @libsql/client | 0.17.4, 0.18.0, 0.15.15, 0.14.0 | SQLite file (`file:` URL) | Client, `client.transaction("write")` |
| @tursodatabase/database | 0.8.3, 0.7.2, 0.6.1 | SQLite file, opened by Turso's engine | Database from `connect()`, Database inside BEGIN/COMMIT (exec), the Transaction `db.transactionAsync(fn)` hands its callback (0.7 and later); the synchronous Database of `@tursodatabase/database/compat` and its `db.transaction(fn)` |
| sqlite3 | 5.1.7, 6.0.1 | SQLite file | Database, BEGIN/COMMIT inside `db.serialize()` |
| sqlite | 5.1.1 over sqlite3 5.1.7 and 6.0.1 | SQLite file | Database from `open()`, Database inside BEGIN/COMMIT |
| @sqlite.org/sqlite-wasm | 3.54.1-build1 | SQLite file, copied into memory (in Node it opens no file) | `oo1.DB`, `oo1.DB` inside BEGIN/COMMIT (its own `db.transaction(fn)` calls the function at once, so the `db.transaction(fn)` scenarios do not apply) |
| sql.js | 1.17.0, 1.15.2 | SQLite file, copied into memory | Database, Database inside BEGIN/COMMIT (exec); 1.15.2, which Reylo refuses (S9) |
| Cloudflare D1 | miniflare 4.20260730.0 | local workerd | D1Database, `db.withSession()` |
| drizzle-orm/postgres/client | 1.0.0-rc.6 | Postgres 14 (local), and Postgres 14 behind a local Neon proxy through `neon-ws` | Pool, Connection from `connect()` and from `pool.acquire()`, one inside BEGIN/COMMIT by hand, `pool.transaction(tx)` and the savepoint `tx.transaction(sp)` inside it, `drizzle({ client: pool })` from `drizzle-orm/postgres` and its `db.transaction(tx)`; the client of `neon-http`, which Reylo refuses |
| drizzle-orm | 0.45.4, over pg, postgres.js, mysql2, better-sqlite3 and @libsql/client | Postgres 14 (local), MySQL 8.4, SQLite file | `drizzle(client)`, `db.transaction(tx)`, the savepoint `tx.transaction(sp)` inside it (not on better-sqlite3, whose transaction is synchronous) |

On `pg`, `postgres`, Neon's and @vercel/postgres's pools, and Drizzle over pg and postgres.js, a pool of one connection runs `db.stream()` (S15).

The packages are installed side by side under npm aliases (`"pg-7": "npm:pg@7.18.2"`) in [package.json](package.json); nub wrote the lockfile as pnpm-lock.yaml. The three old better-sqlite3 lines live in [native-old/](native-old/package.json), a project of their own, because their source build must not block the rest.

## Scenarios

Every scenario asserts its result. Each call also checks the adapter's return contract, `run()`, `try()`, `batch()` and `transaction()` alike: an adapter whose client answers at once (better-sqlite3, node:sqlite, bun:sqlite, Turso's compat Database, SQLite Wasm's oo1 Database, sql.js) returns the value itself and throws, and every other returns a promise and never throws at once.

| Id | Checks |
| --- | --- |
| S0 | The return contract of `run()` and `try()` on a select, and of `run()` on a syntax error, and which client method Reylo called |
| S1a | Integer, text, boolean and null parameters; the returned row (SQLite gets 1 for the boolean, since it has no boolean type) |
| S1b | An omitted (undefined) parameter binds NULL |
| S1c | A plain `Uint8Array` and a view into a larger buffer, neither a Buffer, bind as their bytes (`hex` of each) |
| S1d | Postgres only: `id = any(:ids) and name = any(:names)` over an int array and a text array whose last element holds a quote, a backslash, a space and braces |
| S1e | Postgres only: an array bound to `:a::jsonb` (`[1, {"k": "say \"hi\""}, null]`) and `[]` to `:e::jsonb` are stored as those JSON arrays |
| S1f | Postgres only: `bool[]`, `timestamptz[]` and `bytea[]` parameters |
| S1g | Postgres and MySQL: a string with a quote, a number, a boolean, JSON text, an object, an array and `[]` bound to JSON parameters (`:s::jsonb`, `json_extract(:s, '$')`) are stored as their JSON, and null as NULL; the stored text is parsed, since each database spaces it its own way |

S1d to S1g give each statement the `inputs` the loader writes from the analysis (each parameter's type), since Reylo converts an array by it and converts none for a query without it.
| S2a–S2d | Three rows for `many`; the row for `one`; null for `maybeOne` on zero rows; Reylo's "Expected at most one row, got 2" on two |
| S3 | An INSERT without RETURNING (cardinality `none`) resolves undefined; the row is read back through Reylo and counted through the driver |
| S3n | The same with the values written into the SQL, so Reylo passes no parameters |
| S4 | INSERT ... RETURNING (Postgres and SQLite) |
| S5a, S5b | One named parameter used twice, through the runtime lexer and through the mapper's `text` and `order` |
| S6a, S6b | A syntax error and a unique violation reject with the driver's own error and code (SQLSTATE 42601 and 23505, ER_PARSE_ERROR and ER_DUP_ENTRY, SQLITE_ERROR and SQLITE_CONSTRAINT), never Reylo's TypeError |
| S6c, S6d | `try` resolves to `{ value }` for the rows and rejects with Reylo's own row-count error; and it resolves to `{ error }` for the two errors above, read into its dialect's fields whichever driver ran them (SQLSTATE, schema, table and constraint; MySQL's number, state and key; SQLite's most specific code the driver gives and its number, and the table and columns its message names), the cause the driver's own error. On a client that answers at once each is returned or thrown |
| S7a–S7d, S7n | On a transaction of the driver's own, whose object is passed to `reylo()`: a committed write is visible; a rolled-back write is not; a savepoint rollback keeps the outer write; a failing statement rolls the whole transaction back and its error reaches the caller; a write without parameters commits |
| S7e | On better-sqlite3 and bun:sqlite `db.transaction(fn)`, where S7a–S7d call `reylo(db).run()` inside it: a row read inside the function is usable synchronously |
| S8 | 20 queries in flight on the shape resolve with the right rows |
| S9 | An unsupported client or version: `reylo(client)` throws Reylo's own TypeError, or each statement is refused with it, on a read and a write, with parameters and without, and nothing is written |
| S10 | Reylo's one representation per SQL type (decided 2026-10-20, `src/values.ts`): the `typed` fixture's row, read through a statement with the `columns` a build step writes, has every value of its exact JavaScript type and value (an int8 or BIGINT, signed and unsigned, a BigInt, a decimal its text, a timestamp or DATETIME its text with `T`, a date its text, a timestamptz its ISO 8601 text in UTC, JSON parsed, binary a Uint8Array, an array of enums, of text with a NULL and a `"NULL"`, and of int4 parsed, a SET as `x,z`, a MySQL TINYINT(1) and BIT(1) and a SQLite truth value a boolean, a MySQL BIT(8) and BIT(64) their bytes), a float's -0, NaN and -Infinity, a time with a shorter fraction than its six digits, a Postgres domain over bytea, and a SQLite REAL's infinity and -0 in a column with no type, compared with types, not normalized (D1 gets each row as JSON from its binding, so the infinity as null and -0 as 0); and an int8 past 2^53 is a BigInt, or on SQLite an INTEGER past 2^53 is refused, with Reylo's error naming the column or libSQL's own RangeError at its default `intMode` |
| S10j | SQLite only: JSON a statement builds (`json_object` nesting `json_object` and a correlated `json_group_array`, an empty `json_group_array`, a `json_array` tuple), read through the `columns` the loader writes for it (`json`), is the object, the empty list and the tuple, compared with types; a column built and then concatenated (`json_object(…) \|\| ''`) and a TEXT column holding JSON stay strings |
| S10k | Postgres only: a float or a numeric that is not finite inside JSON a statement builds (`json_build_object` of `'NaN'::float8`, `'Infinity'::numeric`, `'-Infinity'::float4` and a `float8[]` holding NaN), which Postgres writes there as text, is the value its column is: the number NaN or -Infinity, and the numeric's text `"Infinity"` |
| S10o | The `typed` row inside JSON the statement builds (`json_build_object`, `json_object`), read with the plan the loader writes for it: each value is the one S10 reads from its column, compared with types. SQLite refuses a BLOB there, so its row leaves it out, and adds the BIGINT column past 2^53. Bun.sql and mysql2 2 parse MySQL's JSON themselves, so there the integers and the decimal they rounded are refused with Reylo's error, and the rest is read |
| S10m | `table t` (`select *` on SQLite), whose columns the database names as it prepares: a query defined with them in another order, and without one the table has, gets each by its name; one the table no longer has is undefined; and a result with none of the query's columns is refused |
| S10n | A whole float past 2^53, and a negative one past 2^63, is a number |
| S11 | The round-trip rule (decided 2026-10-20): the `typed` row S10 reads goes back in as the parameters of a statement comparing every column with one (`big = :big`, …), each parameter of the type the engine gives it, and every comparison is true: a BigInt, a numeric's text, a timestamptz's UTC text, parsed JSON, bytes, a Postgres array with a NULL and a quoted `"NULL"`, an enum array, a MySQL TINYINT(1)'s and BIT(1)'s boolean, a MySQL BIT(8)'s and BIT(64)'s bytes (the BIT(64) 2^53 − 1, every bit a number holds), a SQLite truth value, and the float's -0, compared as its text since `=` takes it for 0 |
| S11b | Postgres only: the instants past 9999 and before 1, which come back as `+010000-01-01T00:00:00.000000Z` and `-000001-01-01T00:00:00.000000Z`, go back in (Postgres refuses both forms as input) |
| S11c | A number JSON has none for, inside a JSON parameter, goes in as its database's JSON holds it: on Postgres, -0 in a `json` value keeps its sign, JSON of text goes back in, and the NaN S10k reads, which Postgres's JSON holds no number for, is refused with Reylo's error; on MySQL, -0 inside a document is the DOUBLE -0 (`-0e0`); on SQLite, a document's infinities (`9e999`) come back as they went in, and so does -0 passed to a value with no type, except on sqlite3, Turso's engine, sql.js and SQLite Wasm, which bind it as the INTEGER 0, and D1 |
| S11d | MySQL: the BIT(8) and BIT(64) S10 returns go back in through an insert and an update, each read back as the bytes it came out as, and find the row they are in; so does a BIT(64) past 2^53 with its top and bottom bits set, which Reylo refuses on mysql2's `execute()` |
| S11e | MySQL: a LIMIT's placeholder takes a number, and a BIGINT and a BIGINT UNSIGNED compared with a parameter find their row past 2^53 after the statement ran with a small number. mysql2 before 3.24 binds a number as a DOUBLE, which LIMIT refuses and through which MySQL then reads a later BigInt's digits, so Reylo gives mysql2 every integer as a BigInt |
| S12 | Postgres only: under `nestedArrays`, an array of segments, polygons, multiranges, boxes, points, ranges and integers, each at depths 1 to 3, comes back from `run` and goes back in as a parameter of its type, the server's text of it equal to the literal's |
| S13 | `db.batch()`: on a client whose driver has a batch of its own (Neon's `neon()`, libSQL's Client and Transaction, Turso's from 0.7, D1, and Drizzle over them; the shape's `batch`), two inserts, one with parameters, and two reads run as one batch and resolve to each result, and a batch whose last statement is a syntax error rejects with the driver's error and writes nothing; on Turso 0.6, whose driver has none, Reylo's TypeError; and any other adapter has no `batch()` |
| S14a, S14b | `db.transaction()` on every client whose adapter has one, what is stored read back outside through the driver: a commit keeps the writes and resolves to what the callback returned; a throw undoes them and passes the callback's own error on, and the client runs a write after it. D1 and `neon()` have no `transaction()`, which S14a checks |
| S14c | A nested `tx.transaction()` whose statement fails undoes itself alone, and the one around it writes before it, after it and in two more nested levels, all kept |
| S14d | `tx.try()` of a unique violation and of a syntax error gives the database's error, and the transaction carries on and commits |
| S14e | A failing `tx.run()` the callback caught: on Postgres `transaction()` rejects with Reylo's TransactionError and keeps nothing; elsewhere the rest commits |
| S14f | `db.transaction()` on a client already inside the app's own transaction, the driver's or one opened by hand with BEGIN, and one nested in it: the app's rollback undoes both, and what the app itself wrote before and after them |
| S14g | The same with the app's commit, which keeps them all, but for a second `db.transaction()` whose callback throws, which undoes itself alone |
| S14h | `db.try()` of a failing statement inside the app's own transaction gives the error back, and that transaction goes on and commits |
| S16a | Four calls made at once in a transaction, beside a nested one that throws and a `try()` that fails: the calls beside them are kept |
| S16b | A `run()` made before a transaction that rolls back and one made after it, with none awaited, are both kept |
| S16c | A call on `db` from inside its own transaction is refused on one connection; on a pool it runs on another, or the driver refuses it; and a rollback never undoes one that succeeded |
| S16d | Postgres and SQLite: a commit the database refuses (a deferred constraint) fails `transaction()` with the database's error, keeps nothing, and leaves the client outside it |
| S16e, S16f | In the app's own transaction, four calls made at once, the first refused by the database (S16e), or beside something of the app's that fails, at once and as the first call answers (S16f): the app's rollback, which follows as soon as one has failed, leaves none of them |
| S16g | The app's BEGIN, two calls and its ROLLBACK, each handed to the driver with none awaited, leave nothing |
| S16h | A `transaction()` opened inside the app's own and not awaited, and the app's rollback at once, and as its first insert answers: nothing is left, and the app's next transaction commits |
| S16i | The app's BEGIN, a `run()`, a `try()` and its ROLLBACK, each handed to the driver with none awaited, leave nothing |
| S16j | As S16f, of a statement the connection has never run |
| S16k | As S16f, of three `try()` calls, the second of which the database refuses |

A row of S16h, S16j or S16k that leaves something is `documented` where the driver alone leaves the same: the docs say to await every call.
| S15a–S15c | `db.stream()` on a pool of one connection: every row `run()` gives, at page sizes 1, 4, 5, 100 and the default; a break after three rows; an abort between two rows and one in the middle of a fetch that would take a minute. A write runs on the same pool after each, and is read back outside |

S2e, `query.bindClient(client)(params)`, went with that method: `const db = reylo(client)` is the client bound once. S0's `runSync()` and `trySync()` went with those methods: the adapters of the clients that answer at once return the value from `run()` and `try()`.

Visibility is always checked with a raw count through the driver, never through Reylo. A raw count also runs before each job as a preflight, so a driver that cannot reach its server at all is reported once as "not run" instead of failing every scenario. [drivers/control.ts](drivers/control.ts) holds the failing controls: a proxy over PGlite whose `query()` binds every integer plus one and a plain `Uint8Array` as its JSON (as mariadb does); a client of Bun.sql's shape over PGlite whose `unsafe()` binds an array as its elements joined by commas (as Bun.sql does), running the statements without their `inputs`, so that Reylo converts no array; one whose `unsafe()` binds every array as its array literal, a JSON parameter's too, as Reylo did on Bun.sql at 0d82fea; a transaction whose rollback commits; a synchronous database declared asynchronous, on which every scenario fails; and a `db.transaction(fn)` whose statements answer through a promise. Reylo refuses an object of no driver's shape before it runs anything, so each broken Postgres client keeps the shape of the driver it fakes: the proxy is taken for PGlite, and the other two have Bun.sql's `commitDistributed()` and read a date, a timestamp and a timestamptz as Bun.sql does, in UTC whatever the machine's zone, so that only their binding fails. Two more hold S14 and S15: a PGlite whose own `transaction()` commits what its callback threw on, and a pg Pool of one connection that never takes it back. 93 of their 227 rows fail, and each that passes is a scenario the breakage does not touch.

## Servers

[setup.sh](setup.sh) starts the containers idempotently and seeds every fixture; [run.sh](run.sh) calls it first. The containers are left running.

| Server | Where | Used by |
| --- | --- | --- |
| Postgres 14 (shared, local) | `postgres://localhost:5432/postgres`, schema `driver_matrix` only | pg, postgres, pg-promise, Slonik, Knex, Bun.sql |
| porg-dm-mysql84 (mysql:8.4) | 127.0.0.1:33406, root/porg | mysql2, mariadb, Bun.sql, ps-http-sim |
| porg-dm-mysql80 (mysql:8.0) | 127.0.0.1:33380, root/porg | mysql2, Bun.sql |
| porg-dm-neon-pg (postgres:14) | 127.0.0.1:55414, postgres/postgres | behind the Neon proxy |
| porg-dm-neon-proxy (ghcr.io/timowilhelm/local-neon-http-proxy:main) | 127.0.0.1:54444, HTTP `/sql` and WebSocket `/v1` | @neondatabase/serverless, @vercel/postgres |
| porg-dm-ps-sim (ghcr.io/mattrobenolt/ps-http-sim:latest) | 127.0.0.1:38080 | @planetscale/database |

The Neon proxy creates a `neon_control_plane` schema in the database it fronts, so it has a Postgres container of its own instead of the shared server. The connection string names the host `db.localtest.me`, which the proxy uses as the endpoint name. That host does not resolve here, and it does not need to, because `fetchEndpoint` and `wsProxy` send every request to 127.0.0.1:54444.

## Run (2026-12-22): the last of the calls nobody awaited

Against src/ at 3e3d2bbd6, which fixes what the run below puts down to Reylo, the Turso, Bun, mariadb and postgres.js jobs ran again and replaced their rows; the others' are the run's below, at 096fb51e1. [RESULTS.md](RESULTS.md) holds both: 10675 rows, 10404 pass, 64 fail, 9 unsupported, 73 documented, 122 skip and 3 not run. None of the 64 is Reylo's: 56 are mysql2 3.15.3's and 2.3.3's TIME fraction, 6 Slonik's, 1 Turso 0.6.1's and 1 PlanetScale's, which only some runs have.

| Rows | Result | Diagnosis |
| --- | --- | --- |
| Bun.sql on a SQLite file inside BEGIN/COMMIT by hand, S16g and S16i; mariadb 3.5.4 and 3.4.5, S16k | pass | As fixed |
| Turso 0.8.3 and 0.7.2 `db.transactionAsync(fn)`, S16h | documented | The database works on after it. The first of the nested transaction's two inserts is left, as by the driver's own nested one |
| postgres.js 4.1.1 `sql.reserve()`, S16h | documented | As 4.2.0 and 3.4.9: which of them leave something turns on timing |

On Bun 1.4.3 the three `sql.reserve()` rows pass again, and S11b alone fails (7 rows), as that Bun cannot decode an instant before 1 AD.

## Run (2026-12-22): calls nobody awaited

Against src/ at 096fb51e1, which holds the fixes to what the run below found, on the same servers and versions: 10675 rows, 10399 pass, 72 fail, 9 unsupported, 70 documented, 122 skip and 3 not run. S16h to S16k are new. Every row the run below puts down to Reylo passes, but S16g on Bun.sql over a SQLite file. mariadb 2.5.6's callback Pool now lends a connection, which names its columns, and passes everything.

| Rows | Result | Diagnosis |
| --- | --- | --- |
| Bun.sql on a SQLite file inside BEGIN/COMMIT by hand, S16g and S16i | fail (2 rows) | Reylo: `bunSqlite` still awaits its query rather than call `execute()` |
| Turso 0.8.3 and 0.7.2 `db.transactionAsync(fn)`, S16h | fail (2 rows) | Reylo. Its `begin` is refused inside the app's transaction, so its `savepoint` goes out after the app's ROLLBACK and opens a transaction, which nothing ends once the app's handle has completed: every later transaction on that database fails. The driver's own nested one leaves the database usable |
| mariadb 3.5.4 and 3.4.5 inside `beginTransaction()`, S16k | fail (4 rows) | Reylo. Only a statement that succeeded counts as run, so one the database refused runs alone each time, and the call after it follows the ROLLBACK. The driver's own `execute()` leaves nothing |
| Slonik, S16e, S16f and S16j | fail (6 rows) | Not Reylo, as below |
| @planetscale/database 1.20.2 Connection inside BEGIN/COMMIT by hand, S16f | fail (1 row, in some runs) | Not Reylo. Each statement is an HTTP request, and one may land after the rollback's: in 100 tries of four calls the driver alone left a row 5 times and Reylo once |
| Turso 0.6.1, S16e; mysql2 3.15.3 and 2.3.3, S10 and S11 | fail (57 rows) | Not Reylo, as below |

On Bun 1.4.3, S14d, S14h and S16a fail on a Postgres `sql.reserve()` (3 rows), which passed before: Reylo sends a `try()`'s statement by `execute()` and its savepoint by awaiting it, and that Bun sends the statement first, so its failure ends the app's transaction. With `execute()` on both, the driver keeps the order. S11b fails there as before (7 rows).

Documented, where the driver alone leaves the same rows:

- **S16h, a nested `transaction()` (49 rows):** Bun.sql (postgres) 1.4.4, Bun.sql (sqlite) 1.4.4, drizzle-orm (mysql2) 0.45.4, drizzle-orm (neon-serverless) 0.45.4, drizzle-orm (postgres-js) 0.45.4, drizzle-orm/postgres/client (tcp) 1.0.0-rc.6, @electric-sql/pglite 0.2.17, 0.3.16, 0.4.6, 0.5.8, 0.6.3, mariadb 2.5.6, 3.4.5, 3.5.4, mariadb (reylo/adapters/mariadb-hyperdrive) 3.5.4, mysql2 2.3.3, 3.15.3, 3.24.5, mysql2 (reylo/adapters/mysql2-hyperdrive) 3.24.5, @neondatabase/serverless 0.10.4, 0.9.5, 1.1.0, pg-promise 12.7.1, postgres 3.4.9, 4.2.0, slonik 49.12.0, sqlite 5.1.1, sqlite3 5.1.7, 6.0.1, @tursodatabase/database 0.6.1, 0.7.2, 0.8.3, @vercel/postgres 0.10.0.
- **S16k, several `try()` calls (17 rows):** drizzle-orm (neon-serverless) 0.45.4, drizzle-orm (postgres-js) 0.45.4, @electric-sql/pglite 0.2.17, 0.3.16, 0.4.6, 0.5.8, 0.6.3, @neondatabase/serverless 0.10.4, 0.9.5, 1.1.0, pg-promise 12.7.1, postgres 3.4.9, @vercel/postgres 0.10.0. On Postgres each is a savepoint of its own, which a failed one goes back to before the next call.
- **S16j, a statement's first run (4 rows):** mariadb 3.4.5, 3.5.4. PlanetScale's row does the same in some runs.

## Run (2026-12-22): the order of calls on one connection

Two versions of src/ ran, on Node 26.13.1 and 24.22.3 and Bun 1.4.4, with the containers in colima and Postgres 18.7: d0c6639a5, where every call on one connection waits for the one before it, and 608ce980a, where a call on a connection the app holds goes to the driver at once. S10m, S10n, S14h and S16 are new. Of the rows that were there, S7c on sqlite3 failed at d0c6639a5 (the second of two calls the app had queued before its ROLLBACK went out after it, and stayed) and passes at 608ce980a, and the four S8 rows on PlanetScale pass at both, since calls on one session now take turns. The recorded run is 608ce980a's: 10307 rows, 10132 pass, 79 fail, 23 unsupported, 70 skip and 3 not run. Run on src/ at b621a85a9, before either, S10m, S14h, S16a, S16b and S16c fail on most drivers.

Each failure below was run with the driver's own statements in place of Reylo's calls:

| Rows | Result | Diagnosis |
| --- | --- | --- |
| Knex 3.3.0 and 2.5.1, the transaction `await knex.transaction()` hands out, S16g | fail (2 rows) | Reylo. Its adapter waits for Knex to lend the transaction's connection, so a `trx.rollback()` called after `db.run()` goes first, and the write then commits by itself. Knex's own `raw()` leaves nothing. `isCompleted()` says true by the time the connection is lent |
| postgres.js (every version) and Bun.sql `sql.reserve()`, and Bun.sql on a SQLite file inside BEGIN/COMMIT by hand, S16g | fail (7 rows) | Reylo, narrowly. Both send a query when it is awaited, or at once by its `execute()`, which Reylo does not call, so a ROLLBACK sent by `execute()` goes first. An awaited query of the driver's own does the same |
| mariadb 3.5.4 and 3.4.5 inside `beginTransaction()`, S16f and S16g | fail (8 rows) | Both. A statement the connection has not prepared before is sent in two steps, and mariadb's own `execute()` leaves the same rows. One it has prepared goes at once, and there the driver alone leaves none, where Reylo, which has each call wait for the one before, leaves the calls after the first |
| mariadb 2.5.6 callback Pool, S10m | fail (1 row) | Reylo. That pool describes no column, so a query's columns are read by place: after a migration a `select *` gives values under other names, with no error where the types allow it |
| Slonik inside its own transaction and savepoint, S16e and S16f | fail (4 rows) | Not Reylo: Slonik's own query() leaves the same rows |
| Turso 0.6.1, S16e | fail (1 row) | Not Reylo: the driver alone leaves the same rows. 0.7 and later pass |
| mysql2 3.15.3 and 2.3.3, S10 and S11 | fail (56 rows) | Not Reylo, as before: a TIME's fraction |
| libSQL's Client on a file, S16b to S16d | skip (15 rows) | Not Reylo. A write beside an open write transaction is SQLITE_BUSY, and after one, or after a commit the database refused, later commits fail too, on 0.18 once several reads have run at once |
| Turso, S16g; PlanetScale, S16g | skip | Neither driver keeps the order of statements sent together |

On Bun 1.4.3, S10m also fails on Postgres (7 rows): that Bun names no column, and a result with none of the query's columns gives a row of undefined rather than a refusal. S11b fails there as before.

One run lost the Neon 1.1.0 job, which stalled before its first scenario at a load above 150 and was stopped after 300 s; it passed in every other run.

## Run (2026-12-21): the adapters, after the fixes

The whole matrix ran again on the same servers and versions, against src/ at b621a85a9, where every fault of Reylo's that the run below found is fixed: 8695 rows, 8606 pass, 60 fail, 23 unsupported, 3 skip and 3 not run. The 60 are the ones that are not Reylo's. S14f holds the app's own writes and a nested transaction too, S14g is new, and so are the rows for a Slonik connection, a PlanetScale Connection and Drizzle's Connection inside BEGIN/COMMIT by hand. Run against src/ from before the fixes, S14f fails on Slonik and PlanetScale, as it did on PGlite, pg-promise and Bun.sql.

| Rows | Result | Diagnosis |
| --- | --- | --- |
| Bun.sql, PGlite, pg-promise, Slonik, PlanetScale and Turso inside a transaction the app opened by hand, S14a to S14g | pass | Reylo asks the database, or the driver where it knows, whether a transaction is open, and opens a savepoint inside one |
| mariadb 3.5.4 and 3.4.5, S11d; PGlite 0.3.16 and 0.2.17, S10 and S11; Turso 0.6.1, S13 | pass | As fixed; on Turso 0.6.1 `db.batch()` is refused by name |
| mariadb 2.5.6 callback Pool | unsupported (14 rows) | That pool hands its callback no column metadata, and Reylo now refuses the rows of a query defined by hand without `columns` there, rather than give each as `{}`. S2d is among them, which passed before because it only counts the rows |
| mysql2 3.15.3 and 2.3.3, S10 and S11 (56 rows); @planetscale/database 1.20.2 and Drizzle over it, S8 (4 rows) | fail | Not Reylo, as before: a TIME's fraction, and the simulator's session lock |

One run had a 61st failure, S14c on mariadb through `reylo/adapters/mariadb-hyperdrive`: a deadlock with the job beside it on MySQL 8.4. After each had undone an insert at the end of `scratch`, both held InnoDB's lock past the table's last row, and each then waited for the other's to insert there. [runner.ts](runner.ts) now runs one job at a time on each MySQL server, and two full runs since agree.

On Bun 1.4.3 the Bun jobs fail only S11b on Postgres (7 rows), as with the old run time.

## Run (2026-12-21): the adapters

A query holds no client any more, and each client shape runs through its own adapter. S14 and S15 are new, and so are the two Hyperdrive jobs. The whole matrix ran against src/ at 0a891bd72, on Node 26.13.1 and 24.22.3, Bun 1.4.4 and Miniflare 4.20260730.0, with the containers in colima and a throwaway Postgres 18.7 standing in for the shared Postgres 14 (`DM_PG_URL`), whose jobs keep that label: 8575 rows, 8455 pass, 105 fail, 9 unsupported, 3 skip and 3 not run. The old run time, run the same evening on the same servers and versions, gave 7032 pass and 60 fail, the committed results but for one better-sqlite3 11.10.0 row they lacked.

| Rows | Result | Diagnosis |
| --- | --- | --- |
| Bun.sql `sql.reserve()` on Postgres and MySQL, PGlite (every version) and a pg-promise task, S14f | fail (9 rows) | Reylo. Inside a transaction the app opened by hand with BEGIN, `db.transaction()` calls the driver's own transaction, whose COMMIT ends the app's: the app's rollback then undoes nothing, and nothing says so |
| Bun.sql on a SQLite file, S14f | fail (1 row) | Reylo, by the same call. SQLite refuses the second BEGIN: "cannot start a transaction within a transaction" |
| Turso 0.8.3 and 0.7.2 inside BEGIN/COMMIT by hand, S14a to S14f | fail (12 rows) | Reylo. `transactionAsync()` sends a BEGIN, with the same error; on 0.6.1, which has none, Reylo opens a savepoint, and the rows pass |
| mariadb 3.5.4 and 3.4.5, Pool and callback Pool, S11d | fail (4 rows) | Reylo. A BIT(64) with its top bit set is a BigInt of 2^63 or more, which goes as its digits: "Data too long for column 'b64'". It passes on a connection that ran the statement with a small value before |
| PGlite 0.3.16 and 0.2.17 `db.transaction(tx)`, S10 and S11 | fail (4 rows) | Reylo. A transaction shows no parser table, and `text[]` is not among the types Reylo names for it, so those versions parse the array themselves and a NULL comes back as the string "NULL" |
| mariadb 2.5.6 callback Pool | fail (13 rows) | Reylo. That pool hands its callback no column metadata, and a query defined by hand without `columns` has no names without it: each row is `{}`. The queries with columns pass |
| Turso 0.6.1, S13 | fail (2 rows) | Reylo. The driver has no `batch()`, and `db.batch()` rejects with "c.batch is not a function" rather than a refusal of Reylo's |
| mysql2 3.15.3 and 2.3.3, S10 and S11; @planetscale/database 1.20.2 and Drizzle over it, S8 | fail (60 rows) | Not Reylo, as before: a TIME's fraction, and the simulator's session lock |
| @planetscale/database 2.0.0 | unsupported (3 rows, S9) | Refused by name at each statement, one without parameters too, which ran before |
| mariadb 2.5.6 on `reylo/adapters/mariadb` | unsupported (1 row, S9) | It has no `execute()`, and the refusal names `reylo/adapters/mariadb-hyperdrive` |

The Bun jobs also ran on Bun 1.4.3, whose values Reylo writes back to text: the same rows fail as on 1.4.4, and S11b on Postgres, whose instant before 1 AD that Bun cannot decode, as with the old run time.

The runs below are of the run time before the adapters, when a query had `run(client, params)`, `runSync()`, `bindClient()` and `trySync()` of its own.

## First run

The first run tested src/execute.ts 1b03ae48c322: 46 jobs and 2495 rows, with 2335 passing, 156 failing and 4 not run.

| Failure | Rows | Diagnosis |
| --- | --- | --- |
| mariadb 3.5.4, 3.4.5 and 2.5.6 through `mariadb/callback` (Connection) | 13 per job | Reylo saw `batch` and `query` and called `query(text, values)` without a callback. The callback API then returns a command object, not a promise, and `Array.isArray(result) ? result : []` turned it into `[]`. Reads came back empty, writes still ran, and errors were lost: S6a resolved `[]` and S6b resolved undefined |
| @planetscale/database 2.0.0, all three shapes | 46 | Version 2.0 removed parameter binding from `execute`: it throws "Query parameters are not supported: pass a complete SQL string and options to execute(query, options)" for any array second argument, including the empty array Reylo passed for a statement without parameters |
| node:sqlite `db.createTagStore()`, Node 26.7 and 24.19 | 15 per Node | Reylo saw `all` and took the store for a sqlite3 Database, calling `all(text, values, callback)`. Node threw its own TypeError, "First argument must be an array of strings (template literal)", instead of Reylo's unsupported-client error |
| @planetscale/database 1.20.2, S8 on the Connection and inside `conn.transaction` | 2 | Not Reylo. ps-http-sim answers HTTP 403 ("session already in use") to concurrent requests on one session. The driver alone does the same: [probes/planetscale-session.mjs](probes/planetscale-session.mjs) |
| pg 7.18.2 (not run) | 1 | Not Reylo. The preflight, a raw `pool.query`, ends in "Connection terminated due to connection timeout" on Node 26: pg 7 predates the stream changes of Node 14 ([node-postgres#2317](https://github.com/brianc/node-postgres/issues/2317)). No Node version runs both Reylo (type stripping needs Node 22.6 or later; Reylo's `engines` says 24) and pg 7 |
| better-sqlite3 11.10.0, 9.6.0 and 8.7.0 (not run) | 3 | Not Reylo. None of them has a prebuilt binary for Node 26 (ABI 147), so they build from source (see below) |

Everything else passed on the first run, including every transaction shape listed above.

## Re-run

The re-run tested src/execute.ts c46b8b73fe74 and src/index.ts 0dac6252558a, after the fixes for the three Reylo failures: 46 jobs, 179 client shapes and 2913 rows. The results are 2868 pass, 2 fail, 39 unsupported and 4 not run. A run over src/execute.ts 3292aea4ccac, which changes only the client types (see the type check below), gives the same rows. The run after it adds better-sqlite3 11.10.0 on Node 24 from a source build (below): 46 jobs and 2933 rows, with 2889 pass, 2 fail, 39 unsupported and 3 not run. The last run, over src/execute.ts 332f629f3f63, where `run` returns a promise on every client and `runSync` is new, gives the same counts. [RESULTS.md](RESULTS.md) has every row.

| Rows | Result | Diagnosis |
| --- | --- | --- |
| mariadb 3.5.4, 3.4.5 and 2.5.6, every shape | pass | Reylo now calls `query(text, values, callback)` and takes whichever answers: the callback on `mariadb/callback`, the returned promise on the promise API. S0 shows `query()`; S6a and S6b get SqlError 1064 and 1062 |
| @planetscale/database 2.0.0: S0, S2a, S3n, S6a, S7n on all three shapes | pass (13 rows) | A statement without parameters now reaches `execute(text)` with no second argument |
| @planetscale/database 2.0.0: every scenario with parameters | unsupported (37 rows) | Reylo refuses the statement with its TypeError "@planetscale/database 2.0 binds no parameters, ..." and the row checks that its `cause` is PlanetScale's error. By design: 2.0 takes no parameters, and Reylo does not escape values into SQL. Version 2.0 has 1,217 downloads a week against 457,670 for 1.x |
| node:sqlite `db.createTagStore()`, Node 26.7 and 24.19 | unsupported (2 rows, S9) | Reylo refuses the store with its own TypeError, which ends "A tag store is not a client: pass its database, store.db." |
| node:sqlite `db.createTagStore().db`, Node 26.7 and 24.19 | pass (32 rows) | The store's database is a DatabaseSync |
| @planetscale/database 1.20.2, S8 on the Connection and inside `conn.transaction` | fail (2 rows) | ps-http-sim's session lock, as in the first run. The raw probe fails the same way |
| pg 7.18.2; better-sqlite3 9.6.0, 8.7.0 | not run (3 rows) | As in the first run |
| better-sqlite3 11.10.0 on Node 24.19 | pass (21 rows) | From a source build against Node 24's headers; see below |

Two driver behaviours show up as details on passing rows:

- On a pg connection (a Client, a PoolClient, a pg-promise task or tx), S8's 20 concurrent queries work, but pg 8.23 prints "Calling client.query() when the client is already executing a query is deprecated and will be removed in pg@9.0". Reylo issues one query per `run`, so the concurrency is the caller's.
- A statement that fails inside an open Postgres transaction aborts it. On postgres.js `sql.begin` and `tx.savepoint`, pg-promise's nested `t.tx`, and Bun.sql's `tx.savepoint`, the enclosing commit then fails with the driver's error. The 12 rows where this happens record it and pass, because Reylo already returned the driver's error.

## Re-run (2026-10-11)

The whole matrix ran again against src/ at 1c8809d, on Node 26.11.1 and 24.21.0 (nub's, through `DM_NODE26` and `DM_NODE24`) and Bun 1.4.3, with the containers in colima 0.10.3 (Docker 29.5) and a throwaway Postgres 18 standing in for the shared Postgres 14 (`DM_PG_URL`): 2933 rows, 2889 pass, 2 fail, 39 unsupported and 3 not run, the counts recorded above, and 19 of 42 control rows failing as designed. [compare.ts](compare.ts) set every row of every job beside its row in [RESULTS.md](RESULTS.md), keyed by package, version, target, shape and scenario: all 2921 keys give the recorded result. RESULTS.md was left as it was; the error and detail texts differ only by connection ids and the drivers' wording (Bun 1.4 adds the aborted COMMIT to three rows' detail). better-sqlite3 11.10.0 ran from a source build (above); 9.6.0 and 8.7.0 do not compile against Node 24 and stay "not run".

One change was needed: Bun 1.4's MySQL adapter refuses to fetch the server's RSA key for `caching_sha2_password` over a connection without TLS ("The server requested RSA public key retrieval …", `ERR_MYSQL_PUBLIC_KEY_RETRIEVAL_NOT_ALLOWED`), which Bun 1.3 and mysql2 do unasked, so both Bun.sql MySQL jobs were "not run" until [drivers/bunsql.ts](drivers/bunsql.ts) passed `allowPublicKeyRetrieval: true`; then they give their 75 recorded passes each.

## Re-run (2026-10-12): binary, array and JSON parameters

S1c to S1f are new, after drivers were measured that corrupt or refuse a parameter of a type Reylo declares. Each ran in the same environment as the re-run of 2026-10-11 (Node 26.11.1 and 24.21.0, Bun 1.4.3, colima, a throwaway Postgres 18 through `DM_PG_URL`). S1c and S1d first ran against src/execute.ts at 9fdb724, S1e and S1f against 0d82fea, the first version of the fix:

| Rows | Result | Diagnosis |
| --- | --- | --- |
| mariadb 3.5.4, 3.4.5 and 2.5.6, S1c on every shape (9fdb724) | fail | mariadb writes any value that is not a Buffer as JSON: `hex(?)` of `Uint8Array.of(1, 2, 255)` was `7B2230223A312C2231223A322C2232223A3235357D`, the hex of `{"0":1,"1":2,"2":255}` |
| @neondatabase/serverless 0.9.5, S1c on `neon()` and `neon(url, { fullResults: true })` (9fdb724) | fail (2 rows) | Its HTTP path sends a Buffer as JSON, `{"type":"Buffer","data":[1,2,255]}`, which pg's own `prepareValue` makes of a `Uint8Array` first; 0.10 added `encodeBuffersAsBytea` |
| Bun.sql 1.4.3 on Postgres, S1d on all four shapes (9fdb724) | fail (4 rows, in a run of that job alone) | Bun.sql binds no JavaScript array: "insufficient data left in message" (08P01) |
| Bun.sql 1.4.3 on Postgres, S1e on all four shapes (0d82fea) | fail (4 rows) | 0d82fea wrote every array as an array literal for Bun.sql, and Bun.sql stores a string bound to `$1::jsonb` as a JSON string: `[1, 2, 3]` was stored as `"{\"1\",\"2\",\"3\"}"` |
| pg 8.23.0, pg-promise 12.7.1 and @neondatabase/serverless 1.1.0, 0.10.4 and 0.9.5, S1e (0d82fea) | fail (4, 4 and 2 per Neon version) | pg writes any array as an array literal, a JSON parameter's too: "invalid input syntax for type json", and `[]` is stored as `{}` |
| postgres 3.4.9, S1f on all four shapes (0d82fea) | fail (4 rows) | postgres.js types an array by its first element: "cannot cast type boolean to boolean[]" |
| @neondatabase/serverless 1.1.0, 0.10.4 and 0.9.5, S1f on the Pool and Client (0d82fea) | fail (2 per version) | The copy of pg inside Neon's Pool and Client has no case for a `Uint8Array` element of an array and throws "r.replace is not a function" while it writes the Bind message, which leaves the connection out of step: the scenarios after it on the same Client time out, and on the Pool the next statement read the previous one's values ("invalid input syntax for type integer: \"{\"true\",\"false\"}\"") |
| pg-promise 12.7.1, S1c (9fdb724) | pass | pg-promise formats a plain `Uint8Array` as JSON when it writes the values into the text, but Reylo hands it a `{ text, values }` object, which pg binds |

Reylo now gives mariadb a Buffer over the same memory and Neon's `neon()` before 1.0 a binary value as `\x` and its hex; and, by the parameter types the module carries as `inputs`, every Postgres client an array for a SQL array parameter as its array literal, written as pg writes one, and pg's family, PGlite and Neon an array for a JSON parameter as its JSON text, while postgres.js and Bun.sql get that one as it is (`src/execute.ts`). The run after the fix wrote [RESULTS.md](RESULTS.md): 46 jobs and 3230 rows, with 3183 pass, 2 fail (PlanetScale's simulator, as before), 42 unsupported (PlanetScale 2.0 refuses S1c as it refuses every statement with parameters) and 3 not run, and 24 of 87 control rows failing as designed. Every row that was in RESULTS.md before has the result it had; the control shapes are the only keys that changed.

## Re-run (2026-10-12): JSON and date parameters

S1g and S1h are new, after every driver was measured binding a JSON value and only a `timestamptz` parameter came to take a `Date`. They ran in the same environment (Node 26.11.1 and 24.21.0, Bun 1.4.3, colima, a throwaway Postgres 18 through `DM_PG_URL`, the process in America/Los_Angeles), first against src/execute.ts at 39737bf, where every row of both failed on every Postgres and MySQL job:

| Rows | Result at 39737bf | Diagnosis |
| --- | --- | --- |
| pg 8.23.0, pg-promise 12.7.1, PGlite 0.2 to 0.5 and Neon 0.9.5, 0.10.4 and 1.1.0, S1g | fail (every row) | pg passes a string through as raw JSON text, so `'say "hi"'` into `::jsonb` failed with "invalid input syntax for type json" |
| postgres 3.4.9, S1g | fail (4 rows) | postgres.js declares a boolean by its JavaScript type: "cannot cast type boolean to jsonb" |
| Bun.sql 1.4.3 on Postgres, S1g | fail (4 rows) | Bun.sql declares a number and a boolean by their JavaScript type: "cannot cast type integer to jsonb" |
| mysql2 2.3.3, 3.15.3 and 3.24.5 and Bun.sql 1.4.3 on MySQL, S1g | fail (every row) | A string is bound as text, which `json_extract` refuses: "Invalid JSON text in argument 1" |
| mariadb 2.5.6, 3.4.5 and 3.5.4, S1g | fail | mariadb expands an array into a list: a syntax error |
| @planetscale/database 1.20.2, S1g | fail (3 rows) | "Cannot format query: empty arrays are not valid SQL values" |
| Every Postgres and MySQL job, S1h | fail (every row) | Reylo passed a `Date` for a `date` parameter to the driver; on Bun.sql it failed with `time zone "gmt-0800" not recognized` |
| postgres 3.4.9, S1h | fail (4 rows) | postgres.js reads a string for a date or time parameter through `new Date(x)`: the zone name failed with "Invalid time value", and `2026-01-02 03:04:05.006` into `timestamp` was stored at 11:04:05.006 |

Reylo now binds a JSON parameter's value as its JSON text (to postgres.js and Bun.sql as an object whose `toJSON()` returns the value), refuses a `Date` for a `timestamp` or `date` parameter and a `timestamptz` string without its zone before the driver is called, and gives postgres.js a date or time string declared `unknown` (`sql.typed(value, 705)`). The run after the fix wrote [RESULTS.md](RESULTS.md): 46 jobs and 3510 rows, with 3457 pass, 2 fail (PlanetScale's simulator, as before), 48 unsupported (PlanetScale 2.0 refuses S1g and S1h as it refuses every statement with parameters) and 3 not run, and 27 of 93 control rows failing as designed: the `unsafe()` control without inputs fails S1g and S1h, and the one that writes every array as its literal fails S1g. Every row that was in RESULTS.md before has the result it had.

## Re-run (2026-10-20): Reylo decodes every value

S10 is new, since `run` sets every value's type itself on every driver: one statement per dialect over a `typed` table added to each seed, with values every driver reads exactly (Bun.sql keeps a timestamp's milliseconds, not its microseconds, and throws on a NULL inside an `int4[]`), compared value by value with its JavaScript type. It ran against src/ at 2a111c9 and its successors on Node 26.11.1 and 24.21.0, Bun 1.4.3 and Miniflare 4.20260730.0, with the containers in colima (Docker 29.5.2) and a throwaway Postgres 18.6 standing in for the shared Postgres 14 (`DM_PG_URL`): 47 jobs and 3681 rows, with 3628 pass, 2 fail (PlanetScale's simulator, as before), 48 unsupported and 3 not run, and 30 of 97 control rows failing as designed. All 172 S10 rows pass, on every version, shape and target, mariadb 2.5.6 included. [compare.ts](compare.ts) against the RESULTS.md before it: every row that was there has the result it had. The three new failing control rows are S10 on the PGlite wrappers of `control/pg`: a client of no driver's shape is called as it is, and its values are its own, which S10 catches.

Two run-time faults the scenario found on its first run were fixed before that run: on `mariadb/callback` the rows carry no `meta` (it is the callback's third argument), and mariadb 2's columns have no `isSet()`, so a SET stayed an array and, on the callback API, a DATETIME kept its space; Reylo now takes those columns from the module's kinds. And a synchronous SQLite client whose statement answers through a promise (a control) came back as no rows instead of being refused by `runSync`.

Since the same day a 64-bit integer is a BigInt, an instant its ISO 8601 text in UTC, and a MySQL TINYINT(1) or BIT(1) a boolean, and S10 expects them: the Postgres `big` is `9007199254740993n` and `stamp` `"2026-10-20T08:00:00.123Z"` (Bun.sql's Date to its millisecond, which the fixture's value has), the MySQL `big` and `ubig` `-9007199254740993n` and `18446744073709551615n`, and its `flag` and `bit1` `true`. Its first run found that mariadb 2.5.6, which has no native BigInt by default, returned the BIGINT rounded, which Reylo refused on its 14 S10 rows; Reylo now passes mariadb 2's own `supportBigInt` and `bigNumberStrings` per query too. The run after it, on Node 26.11.1 and 24.22.0, Bun 1.4.3 and Miniflare 4.20260730.0, colima (Docker 29.5.2) and a throwaway Postgres 18.6, wrote [RESULTS.md](RESULTS.md): 47 jobs and 3681 rows, 3628 pass, 2 fail (PlanetScale's simulator, as before), 48 unsupported and 3 not run, and 30 of 97 control rows failing as designed, every row with the result it had in the RESULTS.md before it ([compare.ts](compare.ts)).

## Re-run (2026-10-20): the round-trip rule

S11 and S11b are new, for the round-trip rule: a parameter takes what `run` returns for its SQL type, on every driver. S11 reads the `typed` row as S10 does and passes it back into a statement that compares every column with a parameter, each parameter of the type the engine gives it (`ROUND_TRIP` in [lib/harness.ts](lib/harness.ts), the pairs tests/render.test.ts pins); S11b passes back the instants past 9999 and before 1. They first ran against main's src/ of 2026-10-20, where these rows failed:

| Rows | Result before the fix | Diagnosis |
| --- | --- | --- |
| pg 8.23.0, pg-promise 12.7.1, postgres 3.4.9, PGlite 0.2 to 0.5, Neon 0.9.5, 0.10.4 and 1.1.0, S11b | fail (every row) | Postgres refuses the extended year a timestamptz past 9999 comes back with: "time zone displacement out of range: "+010000-01-01T00:00:00Z"" |
| better-sqlite3 13.0.3, 12.11.1 and 11.10.0, S11 | fail (every row) | better-sqlite3 refuses the `true` a truth value comes back as: "SQLite3 can only bind numbers, strings, bigints, buffers, and null" |
| Bun.sql 1.4.3 on Postgres, S11b | skip (4 rows) | Bun.sql decodes a timestamptz before 1 AD as an Invalid Date, which Reylo refuses since 44ac8d4, so the instant never comes back to pass in |

Reylo now writes an extended or BC year in Postgres's own form (`10000-…`, `0002-… BC`) and binds a SQLite truth value as 1 or 0; the engine types a MySQL parameter by the column it is compared with or written to, so `big = :big` takes the BigInt a BIGINT returns and `flag = :flag` the boolean a TINYINT(1) returns, which mysql2, mariadb, PlanetScale and Bun.sql bind as 1. On MySQL the statement compares the JSON column with `json_extract(:doc, '$')`. The run after the fix wrote [RESULTS.md](RESULTS.md): 46 jobs and 3894 rows, with 3834 pass, 2 fail (PlanetScale's simulator, as before), 51 unsupported (PlanetScale 2.0 refuses S11 as it refuses every statement with parameters), 4 skip (S11b on Bun.sql) and 3 not run, and 36 of 104 control rows failing as designed. Every row that was in RESULTS.md before has the result it had; the 217 others are S11's and S11b's.

Since the evening of 2026-10-20 a `timestamptz` parameter takes only the string that names its zone, which `.run()` returns, and no `Date`, so S1h binds `"2026-01-02T03:04:05.006Z"` and checks that a `Date` for a `timestamptz` is refused before the driver is called, as one for a `date` is, and S1f binds a `timestamptz[]` of strings; S1h's name changed with it, so its rows are recorded under the new name, each with the result it had, and the counts are as above.

`node runner.ts --only <id>` runs one job, and `node compare.ts` compares whatever `.out/` holds.

## Re-run (2026-10-20): Turso's new engine

The Turso jobs are new, since Reylo's run time supports Turso's new engine, `@tursodatabase/database`, beside Turso Cloud through `@libsql/client`. [drivers/turso.ts](drivers/turso.ts) runs every scenario on one release of each minor line in use, 0.8.3 (`latest`), 0.7.2, 0.6.1 and 0.4.4 (13,464, 11,054, 5,758 and 559 downloads in the week before), each as two jobs: its promise API (`connect()`) and its compat Database. Before the fix, against main's src/ of 2026-10-20, Reylo could not run a statement on any of them:

| Rows | Result before the fix | Diagnosis |
| --- | --- | --- |
| 0.6.1, 0.7.2 and 0.8.3, the Database and the Transaction | `run()` never settled | The Database has `all()` and `exec()`, so Reylo took it for sqlite3's and called `db.all(text, values, callback)`, whose callback Turso never calls |
| 0.4.4, the Database | `run()` rejected with "not implemented" | It has no `all()`, so Reylo took it for a synchronous database and read its statement's `reader`, which 0.4 has not implemented |
| every release, the compat Database | `runSync` refused it | It has `batch()`, which Reylo took for D1's |
| every release, any statement that reads a table | "The database changed after …: t.id was INTEGER … and is now integer" | Turso's engine gives a declared type as written, where SQLite's `pragma_table_xinfo` upper-cases the names it knows, and the freshness check compared the text exactly (S2) |

Reylo now tells Turso's Database by its `connect()` beside `maxWriteReplicationIndex()`, which every release has, and its Transaction by `all()` beside `batch()`, which sqlite3's database lacks, prepares a statement per call, sets its integer mode as on better-sqlite3 and awaits it (`runTurso` in src/decode-sqlite.ts); it runs the compat Database as better-sqlite3, with a new statement per call, since a 0.4 statement with a subquery returned no rows the second time it ran (S5b, which reuses S5a's text), and a `reader` it cannot read is taken as unknown; and the run-time schema check this row hit, which compared a SQLite type's text, has since been removed. Two scenarios are skipped for Turso's own reasons: S7c on 0.4, which has no SAVEPOINT ("SAVEPOINT not supported yet"), and S7c on every compat `db.transaction(fn)`, whose nested call fails ("cannot start a transaction within a transaction") where better-sqlite3's runs as a savepoint. And the SQLite syntax error S6a expects matches Turso 0.4's wording, "unexpected token 'selec' at offset 0", as well. The run after the fix, on Node 26.11.1 and 24.22.0, Bun 1.4.3 and Miniflare 4.20260730.0, with the containers in colima and a throwaway Postgres 18.6, wrote [RESULTS.md](RESULTS.md): 4210 rows over eight more jobs, with 4145 pass, 2 fail (PlanetScale's simulator, as before), 51 unsupported, 9 skip and 3 not run, and 36 of 104 control rows failing as designed. All 316 Turso rows pass but the five skipped, and every row that was in RESULTS.md before has the result it had ([compare.ts](compare.ts)). The type check takes the ten Turso client types too ([typecheck/RESULTS.md](typecheck/RESULTS.md), 612 cases over 104 client types, all as expected).

## Re-run (2026-10-20): mariadb on MySQL alone

The mariadb jobs run on MySQL 8.4 alone: the matrix checks Reylo's run time on MySQL servers, and mariadb is one of the MySQL clients it runs. The run after the change, on Node 26.11.1 and 24.22.0, Bun 1.4.3 and Miniflare 4.20260730.0, with the containers in colima (Docker 29.5.2) and a throwaway Postgres 18.6 standing in for the shared Postgres 14 (`DM_PG_URL`), wrote [RESULTS.md](RESULTS.md): 51 jobs and 3760 rows, with 3695 pass, 2 fail (PlanetScale's simulator, as before), 51 unsupported, 9 skip and 3 not run, and 36 of 104 control rows failing as designed. [compare.ts](compare.ts) against the RESULTS.md before it: 3801 rows compared over 52 jobs, 0 different; the 450 rows that left are those of the three mariadb jobs on the second server, which no longer run.

## Re-run (2026-10-20): SQLite's built JSON

S10j is new, after the engine typed the JSON a SQLite statement builds as that JSON, which the run time parses. It passes on every SQLite job (every better-sqlite3 line, `node:sqlite` on both Nodes, `bun:sqlite`, Bun.sql's SQLite, every libSQL, Turso's engine 0.6.1, 0.7.2 and 0.8.3 through both its APIs, sqlite3, the sqlite wrapper and D1) but Turso's engine 0.4.4, which answers `json_group_array` over no rows with NULL where SQLite and Turso 0.6 and later answer `[]`: its three shapes skip S10j ([drivers/turso.ts](drivers/turso.ts)). The run, on Node 26.11.1 and 24.22.0, Bun 1.4.3 and Miniflare 4.20260730.0, with the containers in colima and a throwaway Postgres 18 standing in for the shared Postgres 14 (`DM_PG_URL`), wrote [RESULTS.md](RESULTS.md): 3805 rows, with 3737 pass, 2 fail (PlanetScale's simulator, as before), 51 unsupported, 12 skip and 3 not run, and 36 of 105 control rows failing as designed (the synchronous SQLite control's S10j passes, since its statements answer at once). [compare.ts](compare.ts) against the RESULTS.md before it: 3844 rows over 52 jobs, and the 43 that differ are S10j's, new.

## Run (2026-10-22): Drizzle

Reylo now takes a Drizzle database and the transactions it hands out, and runs on the driver client Drizzle's session holds: `session.client`, the pool for a database and the transaction's own connection inside one, or `session.tx` inside a libSQL transaction, where `client` stays the base client (src/execute.ts). Run on `session.client` there, the libSQL job failed 13 rows with `SQLITE_BUSY`, the base client waiting on the transaction's lock. Over postgres.js, Drizzle replaces the client's `json` and `jsonb` serializers with ones that pass a value through, so Reylo now gives every postgres.js client a JSON parameter as its JSON text declared `unknown` (`sql.typed(text, 705)`). The harness takes libSQL's own `RangeError` in S10 on Drizzle's libSQL job as on libSQL's. The five Drizzle jobs, on Node 26.11.1 against a throwaway Postgres 18 (`DM_PG_URL`) and MySQL 8.4 (`DM_MYSQL_URL`), add 310 rows to [RESULTS.md](RESULTS.md), all of which pass; every other job's rows are as they were, and the gates run them again.

## Re-run (2026-11-16): Bun 1.4.4

The Bun jobs ran alone (`./run.sh --only bun`) on Bun 1.4.4, with Node 26.11.1 for the runner, the MySQL containers in colima and a throwaway Postgres 18 standing in for the shared Postgres 14 (`DM_PG_URL`). Bun 1.4.4 reads a timestamptz before 1 AD, which 1.4.3 decoded as an Invalid Date, so the S11b skip on Bun.sql and on Drizzle over Bun.sql is gone. The run was against src/ where Reylo reads Bun 1.4.4's `.raw()` bytes on Postgres and decodes them itself, and its result columns on MySQL (src/decode.ts): 7 jobs and 567 rows, all of them passing. [compare.ts](compare.ts) against the RESULTS.md before it: the 7 rows that differ are S11b's, from skip to pass, on Bun.sql's four shapes and Drizzle's three. RESULTS.md has those rows and the Bun jobs' version changed by hand; every other job's rows are as the last full run wrote them.

## Run (2026-11-22): @vercel/postgres and Knex

The @vercel/postgres and Knex jobs are new. [drivers/vercel-postgres.ts](drivers/vercel-postgres.ts) points the package's own copy of @neondatabase/serverless at the local Neon proxy, with a pooled connection string (a host with `-pooler.`) for `sql` and `createPool()` and a direct one for `createClient()`, as the package requires. [drivers/knex.ts](drivers/knex.ts) runs Knex over pg on the local Postgres. The full run, on Node 26.11.1 and 24.22.0, Bun 1.4.4 and Miniflare 4.20260730.0, with the containers in colima and a throwaway Postgres 18 standing in for the shared Postgres 14 (`DM_PG_URL`), wrote [RESULTS.md](RESULTS.md): 75 jobs and 6319 rows, with 6236 pass, 4 fail (PlanetScale's simulator, as before), 60 unsupported, 16 skip and 3 not run, and 31 of 120 control rows failing as designed. All 412 rows of the three new jobs pass, S10's array of a subquery's rows on every shape. [compare.ts](compare.ts) against the RESULTS.md before it: 5952 rows over 74 jobs, and every row that was there has the result it had.

## Run (2026-11-26): nested arrays

S12 is new, for an array whose element's own value is an array (a segment, a polygon, a multirange) or an object (a box, a point, a range), which a parameter tells from a level of the array by that value, as `run` reads one. Before the fix, a 2-D or 3-D array of segments, polygons or multiranges that `run` returned was refused as a parameter of its type on every driver. It ran with the whole matrix against src/ at 4797cfb11, on Node 26.11.1 and 24.22.3, Bun 1.4.4 and Miniflare 4.20260730.0, with the containers in colima and a throwaway Postgres 18 standing in for the shared Postgres 14 (`DM_PG_URL`): 6412 rows, with 6329 pass, 4 fail (as before), 60 unsupported, 16 skip and 3 not run, and 31 of 123 control rows failing as designed. All 93 S12 rows pass, and every row that was in RESULTS.md before has the result it had ([compare.ts](compare.ts)).

## Run (2026-11-26): numbers JSON has none for, and fractions of a time

The `typed` row has new columns: on Postgres a float8 of -0 and of NaN, a float4 of -Infinity, a `time(6)` of `12:00:00.05` and a domain over bytea; on MySQL a DOUBLE of -0 and a `TIME(6)` of `12:00:00.05`; on SQLite a REAL infinity and -0 in a column with no type. S11 compares the -0 as its text, and S11c is new. The full run, on Node 26.11.1 and 24.22.3, Bun 1.4.4 and Miniflare 4.20260730.0, with the containers in colima and a throwaway Postgres 18 standing in for the shared Postgres 14 (`DM_PG_URL`), wrote [RESULTS.md](RESULTS.md), S12 included: 75 jobs and 6643 rows, with 6501 pass, 60 fail, 63 unsupported, 16 skip and 3 not run, and 32 of 127 control rows failing as designed.

| Rows | Result | Diagnosis |
| --- | --- | --- |
| mysql2 3.15.3 and 2.3.3, S10 and S11 on every shape, MySQL 8.4 and 8.0 | fail (56 rows) | Not Reylo. Before 3.23.4 (sidorares/node-mysql2#4481), mysql2 writes a binary TIME's microseconds without their leading zeros, so `12:00:00.05` reaches Reylo as `12:00:00.5`, which it pads to the column's six digits. 3.24.5 reads it exactly |
| D1 and Drizzle over D1, S10, S11 and S11c | pass, with D1's own values | D1's binding sends each row as JSON, so the REAL's infinity comes back as null and -0 as 0; the rows expect those |
| libSQL and Drizzle over libSQL, S11 | pass, with libSQL's refusal | libSQL binds no infinity, and refuses the REAL's infinity as a parameter with its own error, "Only finite numbers (not Infinity or NaN) can be passed as arguments"; the row goes back in with null in its place |
| @planetscale/database 2.0.0, S11c | unsupported (3 rows) | 2.0 binds no parameters, as for every scenario with them |
| Turso's engine, S11c | pass | Before 0.8 its `json_extract` reads the number `9e999` as the text `9e999`, so S11c reads the parameter back as a column rather than through `json_extract` |

PlanetScale's simulator fails S8 as before. [compare.ts](compare.ts) against the RESULTS.md before it: every row that was there has the result it had, but S10 and S11 of mysql2 3.15.3 and 2.3.3.

## Run (2026-11-27): mariadb on execute()

mariadb 3.4.5 and 3.5.4 now run each statement through `execute()`, which prepares it and binds each value; 2.5.6, which has no `execute()`, keeps `query()`. The mariadb jobs alone ran on Node 26.11.1 against a MySQL 8.4 from Homebrew, root/porg on 127.0.0.1:33406, seeded with [seed/mysql.sql](seed/mysql.sql): 534 rows, 534 pass. [compare.ts](compare.ts) against the RESULTS.md before it: every row has the result it had, and S0 now reports `execute()` on 3.4.5 and 3.5.4.

## Run (2026-12-15): MySQL BITs

The `typed` row has a BIT(8) of `0xc8` and a BIT(64) of 2^53 − 1, which S10 reads as their bytes and S11 compares with the bytes it read. S11d is new: it writes them into the `bits` table through an insert and an update, reads them back, and finds the row by them, then does the same with a BIT(64) past 2^53, `0xff00000000000001`. MySQL reads an integer into a BIT the same way in a comparison and a write, and a string by where it stands: a write stores its bytes as the bits, and a comparison reads the number its text spells. The run time bound a BIT's bytes as a string, so on `src/` before the fix mariadb 3.5.4's job failed S11 (neither BIT equal) and S11d (no row found) on each of its seven shapes. It now binds a BIT as the integer its bits make, a number below 2^53 and a BigInt from there. mysql2's `execute()` binds a BigInt as its digits, which MySQL stores in a BIT as text, and, once the statement has run with a number there, reads through a DOUBLE, so Reylo refuses a BIT of 2^53 or more on it; S11d on mysql2 and Drizzle over it expects that refusal.

S11 on mariadb and PlanetScale now expects the DOUBLE's -0 to go back in as 0: both write a -0 parameter into the statement as 0, and since 2026-11-29 Reylo leaves the text a driver writes to the driver. The rows recorded before then kept their pass.

S11 on mariadb 2 expects the -0 to keep its sign again: Reylo writes the values itself where the driver has no `execute()`. mariadb 3's `execute()` and PlanetScale still send 0.

The MySQL jobs ran on Node 26.13.1 and Bun 1.4.3, with the containers in colima (MySQL 8.4.13 and 8.0): every S10, S11 and S11d row passes but S10 and S11 on mysql2 3.15.3 and 2.3.3, whose TIME fraction fails as recorded, and S11d on PlanetScale 2.0, unsupported as every scenario with parameters is. [compare.ts](compare.ts) against the RESULTS.md before it, after a run of every job with a throwaway Postgres 18 standing in for the shared Postgres 14 (`DM_PG_URL`): 7134 rows over 74 jobs, and the 121 that differ are the 83 new S11d rows and 38 the machine's own versions changed: better-sqlite3 11.10.0 unbuilt (30), Bun 1.4.3's instants before 1 AD on Bun.sql and Drizzle over it (7), and one S12 timeout on Neon 0.9.5's HTTP client. [RESULTS.md](RESULTS.md) has the S11d rows added; every other row is as recorded.

## Run (2026-12-15): integers on mysql2

S11e is new. mysql2 before 3.24 binds a number as a DOUBLE and a BigInt as its digits: MySQL refuses a DOUBLE for `LIMIT ?`, and once a statement has run with a DOUBLE in an integer's place, it reads later digits through it, so a BIGINT past 2^53 rounds (measured on MySQL 8.4 with mysql2 2.3.3 and 3.15.3: 9007199254740993 stored as 9007199254740992, and 18446744073709551615 refused as out of range). It reads digits exactly in every place measured: comparisons, `IN`, inserts, updates, `LIMIT` and arithmetic. Reylo now gives mysql2 every integer parameter as a BigInt; mysql2 3.24 and later bind it as the integer the server names. On the run time before the change, S11e failed on every shape of mysql2 2.3.3 and 3.15.3, at its `LIMIT 2`.

The MySQL jobs ran on Node 26.13.1 and Bun 1.4.3, with the containers in colima (MySQL 8.4.13 and 8.0) and a throwaway Postgres 18 standing in for the shared Postgres 14 (`DM_PG_URL`). Every S11e row passes, but on PlanetScale 2.0, which binds no parameters. [compare.ts](compare.ts) against the RESULTS.md before it: the rows that differ are S11 on mariadb and PlanetScale, whose DOUBLE -0 those drivers send as 0, which the harness expects since the BITs run above. [RESULTS.md](RESULTS.md) has the S11e rows added; every other row is as recorded.

## Type check

[typecheck/check.ts](typecheck/check.ts) generates [typecheck/cases.ts](typecheck/cases.ts), which declares one value of each client type and passes it to its own adapter and to each of the other 24. On its own it runs a Postgres, a MySQL and a SQLite query, checks that `run()`, `try()` and `transaction()` are typed as a promise or, on a client that answers at once, as the value, that such a client's `transaction()` refuses an async callback, and that `batch()` and `stream()` are there where the driver has them and nowhere else. Every other adapter must refuse it, but the ones over drivers of one API: better-sqlite3's, node:sqlite's and bun:sqlite's, and each MySQL driver's Hyperdrive twin. tsc runs over the cases, and [typecheck/RESULTS.md](typecheck/RESULTS.md) has each one.

4178 cases over 131 client types: 4155 as expected, 23 wrongly accepted and none wrongly rejected. `reylo()` refuses each of them at run time, checked on a live client of each but Drizzle's Aurora one.

| Client | Wrongly accepted by |
| --- | --- |
| Drizzle 0.45 `PgTransaction` (5) | `reylo/adapters/postgres`, `reylo/adapters/neon`, `reylo/adapters/pglite`, `reylo/adapters/drizzle`, `reylo/adapters/bun-sql` |
| Drizzle 0.45 `MySqlTransaction` (2) | `reylo/adapters/bun-sql`, `reylo/adapters/planetscale` |
| Drizzle 0.45 `SQLiteTransaction<'sync', …>` (3) | `reylo/adapters/sqlite-wasm`, `reylo/adapters/sql.js`, `reylo/adapters/durable-objects` |
| Drizzle 0.45 `SQLiteTransaction<'async', …>` (3) | `reylo/adapters/bun-sql`, `reylo/adapters/turso`, `reylo/adapters/d1` |
| Drizzle 1.0 `PostgresTransaction` and `PostgresAuroraTransaction` (5 each) | `reylo/adapters/pg`, `reylo/adapters/postgres`, `reylo/adapters/neon`, `reylo/adapters/pglite`, `reylo/adapters/bun-sql` |

A Drizzle transaction's type tells its database and not its driver, so the adapters of one database take each other's.

## Not tested

- **pg 7.18.2.** It cannot connect on any Node that runs Reylo (see the first run). A shape-only test would add nothing, because its API is the same `query(text, values)` → `{ rows }` as pg 8.
- **better-sqlite3 9.6.0 and 8.7.0** (1.8 and 1.3 percent of the package's downloads). No prebuilt binary exists for Node 24 (ABI 137) or 26 (ABI 147), so they could run only from a source build in native-old/ against Node 24's headers, and neither compiles there (tried 2026-10-11 with Node 24.21.0 and node-gyp 12.4): their binding asks for C++17 where Node 24's V8 headers require C++20, and with `CXXFLAGS=-std=c++20` the sources still call `ObjectTemplate::SetAccessor`, `AccessorGetterCallback` and `CopyablePersistentTraits`, which that V8 removed. 11.10.0 (18 percent) is in the same position and runs that way: its source does not compile against Node 26's V8 (it calls `Object::GetPrototype`, `Context::GetIsolate` and `PropertyCallbackInfo::This`, which V8 removed), and it compiles against Node 24's (`node <npm's node-gyp.js> rebuild --release` with Node 24.19 in `native-old/node_modules/bs3-11`, about 85 minutes at a load average near 100; 22 seconds on 2026-10-11 with Node 24.21.0, after `nub install --ignore-scripts` in native-old/), so the runner runs these lines on Node 24. The first install had failed because a global node-gyp 3.8.0 on PATH still expects Python 2, so native-old/ builds with npm's node-gyp 13.
- **miniflare 5.** The version npm tags `latest` (5.20260926.1-alpha and later, which wrangler 4.144 depends on) rejects the v4 constructor options (`modules`, `script`, `d1Databases`) and wants a new `workers: [{ config }]` format, so the D1 job uses miniflare 4.20260730.0. D1 is reached through Miniflare's Node proxy, not from inside a Worker.
- **The real Neon and PlanetScale services.** Both are live against local stand-ins: Neon's proxy image (built 2026-03-27) and ps-http-sim. The real services could differ in details such as PlanetScale's session concurrency.
- **Neon's HTTP `transaction()`** takes an array of queries built by the `sql` function, not a client, so a Reylo query cannot join it. D1 has no interactive transaction either (`batch()` takes prepared statements).
- **Other server and driver pairs:** @libsql/client against a sqld server (`http:` or `ws:` URLs), Turso's `@tursodatabase/serverless`, `@tursodatabase/sync` and `@tursodatabase/database-wasm`, PGlite through `PGliteWorker`, `pg-native`, Neon's `arrayMode`, and better-sqlite3 or the npm drivers under Bun.
- **Other runtimes:** Deno, a Cloudflare Worker's own D1 binding, and a Durable Object's storage, which the type check alone passes to `reylo/adapters/durable-objects`.
- **`reylo/adapters/clickhouse`, `reylo/adapters/mssql` and `reylo/adapters/kybersql`**, and Knex over any driver but pg, have no job here. The Hyperdrive adapters run against MySQL itself, not Hyperdrive.

## Layout

| Path | Contents |
| --- | --- |
| [run.sh](run.sh) | The whole matrix |
| [setup.sh](setup.sh), [seed/](seed/) | Servers and fixtures (tables `people`, `scratch`, `uniq`, `typed`, `bits`) |
| [runner.ts](runner.ts) | The job list, the process pool (4 at a time, 300 s per job, and one at a time on each MySQL server), results.json and RESULTS.md |
| [lib/harness.ts](lib/harness.ts) | Scenarios, assertions, the return-contract checks, transaction helpers |
| [lib/tagged.ts](lib/tagged.ts) | The shapes shared by postgres.js and Bun.sql |
| [drivers/](drivers/) | One file per driver family |
| [typecheck/](typecheck/) | The type check |
| [probes/](probes/) | PlanetScale's session lock without Reylo, the refusal of another database's query and another driver's client, and what a Durable Object's storage gives |
| .out/, .data/ | Per-job logs and JSON Lines, the SQLite files (gitignored) |
