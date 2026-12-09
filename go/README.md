# Reylo for Go (preview)

Typed Go for each `.sql` file, inferred from your database.

```sql title="db/get_user.sql"
select id, email, name, bio, role, created_at from users where id = :id
```

```go
//go:generate go tool reylo generate go-pgx

user, err := db.GetUserQuery{ID: 1}.Run(ctx, pool) // *db.GetUserRow, nil when there's no row
```

## Setup

```sh
go get -tool github.com/reylosql/reylo/go/cmd/reylo
```

Put the directive in any `.go` file of the package that holds the `.sql` files, then run `go generate ./...`. The command downloads the `reylo` engine of its own version once, checks it against the release's SHA-256 sums, and caches it. `REYLO_ENGINE_PATH` names another binary.

The database is `--url`, else the project file's `direct_url`, else `DATABASE_URL`.

| Generator | Databases | Runs on |
| --- | --- | --- |
| `go-pgx` | Postgres | pgx v5: a `*pgxpool.Pool`, a `*pgx.Conn` or a `pgx.Tx` |
| `go-sql` | MySQL, SQLite, SQL Server | `database/sql`: a `*sql.DB`, a `*sql.Tx` or a `*sql.Conn` |

## What it writes

Beside each `get_user.sql`, a `get_user.sql.go` with:

- `GetUserQuery`, a struct of the statement's parameters;
- `GetUserRow`, one row of its result, with `json` tags;
- `Run`, whose result follows the statement's cardinality:

| The statement returns | `Run` returns |
| --- | --- |
| Exactly one row | `(GetUserRow, error)` |
| At most one row | `(*GetUserRow, error)`, nil when there's none |
| Any number of rows | `([]GetUserRow, error)`, and `All`, an `iter.Seq2` that streams them |
| No rows | `(int64, error)`, the rows it changed |

- With `go-pgx`, `Queue`, which adds the statement to a `*pgx.Batch` and returns its typed result once the batch's results are closed.

And one `reylo.go` per package: `DBTX`, the enums the package's statements use, and what their code shares.

A `.sql.go` whose `.sql` file is gone is removed on the next run.

## Types

A value that may be null is a pointer; a slice or raw JSON is nil for null. A type with no Go mapping yet stops the run and says to cast it in the statement.

| Database type | Go |
| --- | --- |
| integers | `int8` to `int64`, `uint8` to `uint64` for unsigned ones |
| floats | `float32`, `float64` |
| text | `string` |
| `boolean`, `bit` (SQL Server) | `bool` |
| binary | `[]byte` |
| `uuid`, `uniqueidentifier` | `uuid.UUID` (github.com/google/uuid) |
| dates and timestamps | `time.Time`; a time with no zone is read as UTC, and Postgres's `infinity` is an error when the row is read |
| `numeric`, `decimal`, `money` | `pgtype.Numeric` on pgx, the exact text as a `string` on `database/sql` |
| `interval` (Postgres) | `pgtype.Interval` |
| `time` (MySQL) | `time.Duration` |
| `inet`, `cidr` (Postgres) | `netip.Prefix` |
| an enum, a `CHECK` that lists values | a `string` type with a constant per value |
| `set` (MySQL) | a slice of a `string` type with a constant per member |
| an array (Postgres) | a slice; a column's elements are pointers where they may be null |
| JSON the statement builds | a struct per object |
| other JSON | `json.RawMessage` |
| a value inside JSON that is a date or a time | its text, as the database writes it |

## Drivers

`go-sql`'s code is checked on go-sql-driver/mysql (with and without `parseTime`), modernc.org/sqlite, mattn/go-sqlite3, ncruces/go-sqlite3 and microsoft/go-mssqldb; `go-pgx`'s on pgx v5. MySQL's `TIMESTAMP` comes back in the session's time zone, so set it to UTC (`time_zone=%27%2B00%3A00%27` in go-sql-driver/mysql's DSN) for the `time.Time` to be the instant the column holds.

## Status

A preview: the generated API may change before its release. `internal/gen`'s tests compare the code written for each dialect's statements in `internal/gen/testdata` with its golden files; `e2e/run.sh` generates that code on live databases and runs it on each driver above.
