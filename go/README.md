# Reylo for Go (prototype)

Typed Go for each `.sql` file, inferred from your Postgres database and run on pgx.

```sql title="db/get_user.sql"
select id, email, name, bio, role, created_at from users where id = :id
```

```go
//go:generate go tool reylo generate go

user, err := db.GetUser{ID: 1}.Run(ctx, pool) // *db.GetUserRow, nil when there's no row
```

## Setup

```sh
go get -tool github.com/reylosql/reylo/go/cmd/reylo
```

Put the directive in any `.go` file of the package that holds the `.sql` files, then run `go generate ./...`. The command downloads the `reylo` engine of its own version once, checks it against the SHA-256 sums in this module, and caches it. `REYLO_ENGINE_PATH` names another binary.

The database is `--url`, else the project file's `direct_url`, else `DATABASE_URL`.

## What it writes

Beside each `get_user.sql`, a `get_user.sql.go` with:

- `GetUser`, a struct of the statement's parameters;
- `GetUserRow`, one row of its result, with `json` tags;
- `Run`, whose result follows the statement's cardinality:

| The statement returns | `Run` returns |
| --- | --- |
| Exactly one row | `(GetUserRow, error)` |
| At most one row | `(*GetUserRow, error)`, nil when there's none |
| Any number of rows | `([]GetUserRow, error)`, and `All`, an `iter.Seq2` that streams them |
| No rows | `(int64, error)`, the rows it changed |

- `Queue`, which adds the statement to a `*pgx.Batch` and returns its typed result once the batch's results are closed.

And one `reylo.go` per package: `DBTX` (satisfied by a pool, a connection and a transaction), the database enums the package's statements use, and the `Queued` result type.

A `.sql.go` whose `.sql` file is gone is removed on the next run.

## Types

| Postgres | Go |
| --- | --- |
| `smallint`, `integer`, `bigint` | `int16`, `int32`, `int64` |
| `real`, `double precision` | `float32`, `float64` |
| `text`, `varchar`, `char` | `string` |
| `boolean` | `bool` |
| `bytea` | `[]byte` |
| `uuid` | `uuid.UUID` (github.com/google/uuid) |
| `timestamptz`, `timestamp`, `date` | `time.Time`; `infinity` is an error when the row is read |
| `numeric` | `pgtype.Numeric` |
| `interval` | `pgtype.Interval` |
| `inet`, `cidr` | `netip.Prefix` |
| an enum, or a `CHECK` that lists values | a `string` type with a constant per value |
| an array | a slice; a column's elements are pointers where they may be null |
| JSON the statement builds | a struct per object, decoded by pgx |
| other JSON | `json.RawMessage` |

A value that may be null is a pointer. A type with no Go mapping yet stops the run and says to cast it to text.

## Status

Postgres on pgx v5 only. The tests compare the generator's output for `internal/gen/testdata/sample` with its golden files, from descriptors the engine printed for those statements.
