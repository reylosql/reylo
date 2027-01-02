# Reylo for Go (preview)

Typed Go for each `.sql` file, inferred from your database.

```sql title="db/get_user.sql"
select id, email, name, bio, role, created_at from users where id = :id
```

```go
//go:generate go tool reylo generate:go

user, err := db.GetUserQuery{ID: 1}.Run(ctx, pool) // *db.GetUserRow, nil when there's no row
```

## Setup

```sh
go get -tool github.com/reylosql/reylo/go/cmd/reylo
```

Put the directive in any `.go` file of the package that holds the `.sql` files, then run `go generate ./...` and `go mod tidy`, which adds what the generated code imports, as pgx for Postgres, and github.com/google/uuid where a statement reads a UUID. The command downloads the `reylo` engine of its own version once, checks it against the release's SHA-256 sums, and caches it. `REYLO_ENGINE_PATH` names another binary.

The database is `--url`, else the project file's `direct_url`, else `DATABASE_URL`. The nearest `.reylo.yaml` at or above the `.sql` file is the one read, so queries on two databases go in two folders with a `.reylo.yaml` each. The `.env.local` and `.env` beside it are read too, or those beside `go.mod` where there is no project file.

The database decides which driver the code runs on:

| Database | Runs on |
| --- | --- |
| Postgres | pgx v5.7 or later: a `*pgxpool.Pool`, a `*pgx.Conn` or a `pgx.Tx` |
| MySQL, SQLite, SQL Server | `database/sql`: a `*sql.DB`, a `*sql.Tx` or a `*sql.Conn` |
| ClickHouse | clickhouse-go v2's own interface: what `clickhouse.Open` returns |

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
| No rows | `(int64, error)`, the rows it changed; `error` alone on ClickHouse, which reports no count |

- On Postgres, `Queue`, which adds the statement to a `*pgx.Batch` and returns its typed result once the batch's results are closed.

And one `reylo.go` per package: `DBTX`, the enums and composite types the package's statements use, and what their code shares.

Types with the same name and shape in two statements are aliases of one Go type, so what one reads goes into another:

```go
posts, err := db.ListPostsQuery{}.Run(ctx, pool)
similar, err := db.PostsByStatusQuery{Status: posts[0].Status}.Run(ctx, pool)
```

When a normalized field name isn't exported, Reylo prefixes `X`, turning `姓名` into `X姓名`. The `json` tags on result columns, nested JSON fields and `row`/`rows` members keep the original keys, including a literal `-`. Generation stops if two names give the same Go field or if `encoding/json` can't represent a key in a tag, as with an empty key or one containing a comma, quote, backslash or backtick. Alias the affected column or rename the key. An object whose JSON Schema allows other keys is `json.RawMessage` there instead.

A package is written whole, so a path to one `.sql` file writes its whole directory:

- **A search with `/...`** passes over the project's `reylo/` directory, which holds its schema and migrations.
- **A `.sql` file whose name starts with `_` or `.`** is passed over, as Go passes over such a `.go` file.
- **A `.sql` file named for a system**, such as `maintenance_windows.sql`, is written to `maintenance_windows_.sql.go`. Go would build `maintenance_windows.sql.go` on Windows alone.
- **A `.sql.go` whose `.sql` file is gone** is removed on the next run, and `reylo.go` once they all are.
- **A file `reylo generate:go` didn't write** is never replaced.

Generate again after an edited query, a changed schema or a new version of Reylo. In CI, `--check` compares without writing, and exits with 1 where a file is out of date, missing or left over:

```sh
go tool reylo generate:go ./... --check
```

A statement is read from `reylo/.cache/` where that holds its analysis, and with no database from there alone. `REYLO_OFFLINE=1` reads nothing else, and `REYLO_REQUIRE_LIVE=1` fails where the database can't be reached. A run with an error writes nothing.

`reylo run` and `generators:` take it as the other generators, as `[reylo, generate:go, ./...]`.

## Types

A value that may be null is a pointer; a slice or raw JSON is nil for null, and a nil slice given for a parameter that takes no null binds as an empty one. A type with no Go mapping stops the run and says to cast it in the statement, as `doc::text`. On Postgres that's a row of no declared type, as `row(1, 'a')` gives, and an array of a domain over an array.

| Database type | Go |
| --- | --- |
| integers | `int8` to `int64`, `uint8` to `uint64` for unsigned ones. A MySQL column that comes as one of two by how the server runs the statement, as `max(id)` does, has the one that holds both |
| floats | `float32`, `float64` |
| text | `string` |
| `boolean`, `tinyint(1)` (MySQL), `bit` (SQL Server) | `bool` |
| `bit` (MySQL) | `bool` for `bit` or `bit(1)`, `uint64` when wider (the integer its bits make) |
| binary | `[]byte` |
| `uuid`, `uniqueidentifier` | `uuid.UUID` (github.com/google/uuid) |
| a timestamp with a zone | `time.Time`; Postgres's `infinity` is an error when the row is read |
| a date | `time.Time` at midnight UTC, bound as the value's own day whatever its zone |
| a timestamp with no zone (Postgres, SQL Server) | `time.Time`, its wall clock in UTC, bound as the value's own wall clock whatever its zone |
| `datetime`, `timestamp` (MySQL) | `time.Time` in the zone the driver's DSN names, `loc`, which is UTC by default |
| `numeric`, `decimal`, `money` | `pgtype.Numeric` on pgx, the exact text as a `string` on `database/sql` |
| `interval` (Postgres) | `pgtype.Interval` |
| `time` (MySQL) | `time.Duration` |
| `time` (Postgres) | `pgtype.Time` |
| `time` (SQL Server), `timetz` (Postgres) | its text as a `string`: `10:11:12.5`, or `10:11:12.5+02:00` for a `timetz`. Text in another form is an error, as a `time` with an offset is, which the database would pass over |
| a range, a multirange (Postgres) | `pgtype.Range[T]`, `pgtype.Multirange[pgtype.Range[T]]`, the database's own range types among them, where `T` is the type of a column of its bounds, as `pgtype.Range[time.Time]` for a `tstzrange` |
| `inet`, `cidr` (Postgres) | `netip.Prefix` |
| `macaddr`, `macaddr8` (Postgres) | `net.HardwareAddr` |
| an enum, a `CHECK` that lists values | a `string` type with a constant per value: a Postgres enum type's is declared once per package, a column's or JSON field's beside its statement |
| `enum`, `set` (MySQL) | a `string` type with a constant per label, and a slice of one. A label the column doesn't have is an error before the statement runs, since MySQL reads one that is a number as the label at that place |
| an array (Postgres) | a slice, `[]UserRole` for an enum's; a column's elements are pointers where they may be null |
| a composite type, a table's whole row (Postgres) | a struct named after it, once per package, whose fields are nil where they're null |
| `vector` (pgvector, MySQL), `halfvec` | `[]float32` |
| `point`, `line`, `lseg`, `box`, `path`, `polygon`, `circle` (Postgres) | `pgtype.Point`, and so on |
| `bit`, `varbit` (Postgres) | `pgtype.Bits` |
| `hstore` (Postgres) | `pgtype.Hstore`, a `map[string]*string` |
| any other Postgres type, such as `tsvector`, `xml`, `ltree` or `pg_lsn` | its text as a `string` |
| `geometry`, `geography` (PostGIS), `geometry` (MySQL) | `[]byte`, as the database holds it: PostGIS's EWKB, or MySQL's SRID and WKB. SQL Server's is an error that asks for `shape.STAsBinary()` |
| JSON the statement builds | a struct per object, whose fields have the types their columns have |
| a JSON column with a JSON Schema `CHECK`, or a parameter for one | the Go type of its schema, read with `encoding/json`: a struct per object, with any keys its schema allows but doesn't name in an `AdditionalProperties` map |
| JSON with no schema | `json.RawMessage` |

An array of an enum type, a composite type and a vector need no `LoadTypes` or `RegisterType` from the program, and read the same where it does register them, pgvector-go's types included.

- **`select *`** is read by each column's name, so a table with its columns in another order, or with one more, reads the same.
- **A composite's fields** are read and written by name, so a type or a table with its fields in another order works the same. Postgres sends them by position, so each connection is asked for their order once, before the first statement that reads one. A type that has lost or renamed a field is an error. A parameter can't be one: take it as a member of a `::row(…)`, which goes by name. Open new connections after a migration that changes one, with `pool.Reset()`: an open connection keeps the order it was told.
- **Postgres's `money`** is read and written in the C locale's form, `$1,234.56`, which en_US shares. In a session with another `lc_monetary`, reading one or passing one is an error (the session is asked before each statement that passes one, a round trip more), and so is passing one finer than a cent.
- **A Postgres array of two or more dimensions** is an error when the row is read. Set `allow_nested_arrays: true` in `.reylo.yaml` to have every array column and parameter as a `pgtype.Array[T]`, which holds its dimensions. A `box[]` and a PostGIS array keep one.
- **A type written for a parameter is its own**, on a member of a `::row(…)` or `::rows(…)` and in a cast Reylo expands, which is MySQL's and SQL Server's. A decimal finer than it, or with more whole digits, is an error that names it, and a finer time is cut, never rounded up. Text or bytes longer than it are an error, a trailing space included, and so are bytes shorter than a `binary(n)`, where the database would cut or pad them and report nothing. So is a character that the code page of a SQL Server `varchar(n)` cast may not have, which it would write as a `?`. MySQL drops the spaces a `char(n)` ends in, as the type does. That goes for an array's elements and a composite's fields, and a Postgres domain is read as its base type. A parameter stored straight in a column and a `::` cast on Postgres go by the database's own rounding.
- **A parameter nothing types** stops the run. With `allow_untyped_params: true` it's an `any`.

Outside a `STRICT` table, a SQLite column is read as the type it's declared:

| Declared type | Go |
| --- | --- |
| `INTEGER`, `BIGINT`, and any other with `INT` in its name | `int64` |
| `TEXT`, `VARCHAR`, and any other with `CHAR`, `CLOB`, or `TEXT` | `string`, of the bytes themselves where a row holds a `BLOB` |
| `REAL`, `FLOAT`, `DOUBLE` | `float64` |
| `BLOB` | `[]byte` |
| `BOOLEAN`, `BOOL` | `bool` |
| `DATE`, `DATETIME`, `TIMESTAMP`, `TIMESTAMPTZ` | `time.Time`, to the nanosecond, in UTC where the text has no offset |
| `UUID` | `uuid.UUID`, from its text or its 16 bytes |
| `NUMERIC`, `DECIMAL`, `JSON`, and any other name | an error that asks for a cast, such as `cast(price as real)` |

A value the type can't hold is an error that names the column. A `check` on `typeof(…)` settles a column whose declaration doesn't, as `check (typeof(price) = 'integer')` does for a `NUMERIC` one.

A number that may be an integer or a float, as `sum(price)` and `price + 0` are, is a `json.Number`. So is a parameter written `:price::numeric`, and a member written `price numeric` that a `from` reads: any text but an integer's or a float's is an error that names it, where SQLite would read `abc` as 0.

A parameter for a date or a UUID needs a cast to what the column holds, since SQLite compares its text as written and each driver writes a `time.Time` its own way:

```sql
select id from orders where placed_on >= cast(:since as text)
```

### ClickHouse

| ClickHouse type | Go |
| --- | --- |
| `Int8` to `Int64`, `UInt8` to `UInt64` | `int8` to `int64`, `uint8` to `uint64` |
| `Int128`, `Int256`, `UInt128`, `UInt256` | `*big.Int` |
| `Float32`, `BFloat16`; `Float64` | `float32`; `float64` |
| `Decimal` | `decimal.Decimal` (github.com/shopspring/decimal) |
| `Bool` | `bool` |
| `String`, `FixedString` | `string`, of any bytes |
| `UUID` | `uuid.UUID` (github.com/google/uuid) |
| `IPv4`, `IPv6` | `netip.Addr` |
| `Date`, `Date32` | `time.Time` at midnight UTC, bound as the value's own day whatever its zone |
| `DateTime`, `DateTime64` | `time.Time`, in UTC whatever zone the column names |
| `Enum8`, `Enum16` | a `string` type with a constant per label |
| `Array(T)`, `Map(K, V)` | a slice, a `map[K]V` |
| `Tuple` | a struct, whose fields are `X1`, `X2` and so on where its elements have no names |
| `Variant` | a pointer to a struct with a pointer for each type, one of them set, and nil for a null |
| `Point`, `Ring`, `LineString`, `MultiLineString`, `Polygon`, `MultiPolygon` | the type of that name in github.com/paulmach/orb |
| `Nullable(T)`, `LowCardinality(T)` | a pointer; what `T` is |

- **A parameter is sent as text of the type written for it**, `{total:Decimal(12, 2)}`, and held to that type first, since ClickHouse wraps, cuts or misreads a value its type can't hold and reports no error. A finer time is cut, never rounded up.
- **A column that's read is matched by name and held to its type.** One that is another type than when the code was generated is an error, but for an enum's labels, a decimal's digits, a time's zone and `LowCardinality`. A write goes by the types the statement writes, so generate the code again after altering a table: ClickHouse stores `300` in a column that is now a `UInt8` as `44`.
- **A `Map` that holds a key twice** is an error when it's read, since a Go map can't. Read it as `x::Array(Tuple(key K, value V))`. Two keys of a parameter's map that ClickHouse would store as one, as two times in one second are for a `DateTime`, are an error too.
- **What clickhouse-go can't read whole** stops the run, and says what to write instead: a `Map` inside another value, holding a tuple, or keyed by anything but a boolean, an integer of up to 64 bits, a float, a string, a UUID, an enum, a date or a time; a tuple with no names that holds a tuple or an integer of more than 64 bits, or is in another tuple; a `Nullable(Tuple)`; a `Variant` that may hold a list or a tuple. A `Variant` can't be a parameter: pass the type it holds, and cast it in the statement.
- **A date or a time out of its type's range** is an error for a parameter: `Date32` and `DateTime64` run from 1900 to 2299, since an older server stores one past them as another. Reading one gives it as it's stored.
- **A `BFloat16` parameter** takes a `float32` that is one, and any other is an error, since ClickHouse would cut it. To have it cut, write `{v:Float32}::BFloat16`.
- **A date on a day that the server's time zone skipped**, as Samoa did 2011-12-30, is an error when it's read, and so is the day beside it, since clickhouse-go gives both as one time.
- **The setting `extremes`** is an error over the native protocol, where clickhouse-go gives its two rows as the statement's own. A `DBTX` of your own that wraps the driver's rows hides that, so leave the setting off there.
- **The setting `send_progress_in_http_headers`** hides a failed write over HTTP: clickhouse-go returns no error, with part of the rows stored. Leave it off for statements that write, or use the native protocol.
- **A type Reylo doesn't read on ClickHouse**, as `JSON`, `Dynamic`, `Time` and an interval are, stops the run and says what to select instead, as `toJSONString(x)`.
- **An empty list inside another one** of three dimensions or more, as `[[]]` for an `Array(Array(Array(T)))` or a `MultiPolygon`, is an error of the server's as a parameter.
- **Over HTTP**, ClickHouse takes 128 KiB of a parameter's text, unless its `http_max_field_value_size` says otherwise. The native protocol takes any.
- **A `DateTime64(8)`** before 1970 or after 2922 is an error when it's read, since clickhouse-go gives another time for each. Select it as `toString(x)`.
- **A time in the second before 1970** is an error for a parameter whose type doesn't name UTC, as `DateTime64(3, 'UTC')` does. ClickHouse would lose its sign.
- **A query's settings** go in its context, by `clickhouse.Context(ctx, clickhouse.WithSettings(…))`.

### Choosing a type

Under `go.codecs` in the project file, a family of values takes another Go type, named by its import path as `go doc` takes it:

```yaml title=".reylo.yaml"
go:
  codecs:
    decimal: github.com/shopspring/decimal.Decimal
    uuid: uuid.UUID # the standard library's, with go 1.27 in go.mod
```

| Family | Instead of | Takes |
| --- | --- | --- |
| `decimal` | `pgtype.Numeric`, `string`, ClickHouse's `decimal.Decimal` | `github.com/shopspring/decimal.Decimal`, `string`, `float64` |
| `uuid` | `github.com/google/uuid.UUID` | `uuid.UUID` |
| `date` | `time.Time` | `cloud.google.com/go/civil.Date`, `github.com/jackc/pgx/v5/pgtype.Date`, `string` |
| `time` | `pgtype.Time`, `string` | `cloud.google.com/go/civil.Time`, `string` |
| `datetime` | `time.Time` | `cloud.google.com/go/civil.DateTime`, `github.com/jackc/pgx/v5/pgtype.Timestamp`, `string` |
| `instant` | `time.Time` | `github.com/jackc/pgx/v5/pgtype.Timestamptz`, `string` |
| `duration` | `pgtype.Interval` | `time.Duration` |
| `inet` | `net/netip.Prefix` | `net/netip.Addr` |
| `vector` (pgvector) | `[]float32` | `github.com/pgvector/pgvector-go.Vector`, and with it `HalfVector` for a `halfvec` and `SparseVector` for a `sparsevec` |
| `geometry` | `[]byte` | `github.com/twpayne/go-geom.T` |

A value the type can't hold is an error that names its column: a `NaN` in a `decimal.Decimal`, a decimal that no `float64` is exactly, an interval of a month or a day in a `time.Duration`, an address with a network's prefix length in a `netip.Addr`, a SQLite time at an offset in a `civil.DateTime`. A `cidr` is a `netip.Prefix` whatever `inet` is, since an address alone can't say a network. The `pgtype` types hold `infinity`, and are for Postgres alone. An array's elements, a composite's fields, a range's bounds and a row parameter's members take the type too, and Postgres's `money` takes `decimal`'s. So does a value in JSON the statement builds. On SQLite, a date column that isn't in a `STRICT` table and a `UUID` one take theirs, but for `string`, since the drivers parse a date.

- **A `string` date or time** is ISO 8601's text, `2026-12-29T10:11:12.5`, and an instant's is in UTC, `2026-12-29T10:11:12.5Z`. MySQL's is as MySQL writes it, `2026-12-29 10:11:12.5`. Postgres's `infinity` and a year before 1, `0044-03-15 BC`, are in Postgres's own form. A parameter takes the same forms, or a space for the `T`. Another is an error, as a `datetime` with an offset is, or an `instant` with none, since a database would take it for another time.
- **`datetime`** chooses the type of MySQL's `TIMESTAMP` too, whose text names no zone.
- **A date or time that isn't real** is an error as a MySQL parameter, in any Go type: `2026-02-30`, `24:00:00`, `0000-00-00`, a `TIME` past `838:59:59`, or a `YEAR` that isn't 0 or from 1901 to 2155. MySQL would read one in a cast as NULL, or as the nearest it has. So is text that isn't UTF-8, and on Postgres a year past the last it has, 294276, or 5874897 for a `date`.
- **A `halfvec`** is rounded to its 16-bit floats by pgvector, as a `[]float32` or a `HalfVector`.
- **A `float64` decimal** is the number whose shortest text it is, so `0.1` is `0.1`. From 2^53 on it's a whole number, and must be that one.
- **A `geom.T`** has the longitude first, then the latitude, on both databases. Give one the SRID its column has, with `SetSRID`. PostGIS and MySQL refuse another, and MySQL refuses one left out too. A `geography`'s longitude past 180 or latitude past 90 is an error, since PostGIS would move it.

### Inside JSON

A value in JSON the statement builds has the type it has as a column. So a `timestamptz` is a `time.Time` there too, a `bytea` a `[]byte`, and an enum the enum's own type. A value the type can't hold is an error, as it is in a column. These differ:

- **A geometry** is `json.RawMessage`, since PostGIS and MySQL write it as GeoJSON. So is a PostGIS `geography`, which is written as a string of hex EWKB.
- **A value of several types**, as `coalesce(a, b)` can be, is what holds them all: a `string` for text of any kind, the narrowest integer that holds them all, the decimal's type for integers and decimals, or `json.Number` for a float beside any other number. Anything else is `json.RawMessage`, and so is a list whose positions each have a type of their own.
- **A MySQL `DATETIME` or `TIMESTAMP`** is read in UTC, since its text names no zone, where a column's is in the DSN's `loc`. The two are the same instant with `loc` at UTC, the default.
- **A Postgres `interval`** needs the session's `intervalstyle` to be `postgres`, the default. In another style it's an error that says so.
- **MySQL before 9.5 writes the hours of a `TIME` modulo 32**, so `-838:59:59` is `-06:59:59` there.
- **A timestamp past the year 9999** needs pgx v5.11 there. Before it, one is an error that names its key.

`encoding/json` writes such a struct as it does any other: a `[]byte` in base64 and a `time.Time` in RFC 3339, whatever the database wrote.

A column's `CHECK` and a cast, `:p::jsonb('{…}')`, type JSON by a JSON Schema:

- **An `integer`** is a `JSONInt`, an `int64` that also reads `1.0`.
- **A `number`** is a `float64`, which rounds one of more than about 16 digits. On SQLite, whose JSON can hold an infinity, that's `JSONFloat`.
- **Text** is a `string`, or a UUID with `"format": "uuid"`. An `enum` of text is a `string` type declared beside the statement, named after its key.
- **A key that may be absent** is nil, and is left out again when it's written back.
- **A key that may be absent or null** uses `JSONOptional`. Its zero value leaves the key out, `Null: true` writes a null, and `Value` points to anything else, so a partial update can keep a column or clear it.
- **A cast's schema** in `:p::jsonb('{…}')` is checked before the statement runs, `minimum`, `pattern` and `format` included. A `default` fills a key that's left out, or the whole parameter where that's nil and doesn't mean `NULL`. The database checks a column's own `CHECK`. A nil slice or map is an empty one where the schema takes no null. Go's `regexp` has no lookahead, lookbehind or backreference, so a `pattern` with one stops the generator, as `"format": "regex"` and a schema that isn't one do.

### Row parameters

A member of a `::row(…)` or `::rows(…)` parameter has the type a parameter of its own has, the project's `go.codecs` included, so what a statement reads goes into another's rows as it is.

- **A member that may be null** is nil for NULL, and one with a `?` is left out for its column's default.
- **A nil slice** for a member that takes no null is an empty one, but for JSON whose schema takes a `null`, where it is that null. Any other null there, such as an unset `pgtype.Numeric` or a JSON document that is `null`, is an error that names the row and the member, and so is text that isn't valid UTF-8. A JSON `null` is one for a member that may be null too, since the database reads it there as NULL: give nil for that.
- **A MySQL `datetime` or `timestamp` member** is a `string`, since only the driver knows the zone its DSN names. It takes the forms a `string` date or time does, and one with an offset is an error. Set `datetime: cloud.google.com/go/civil.DateTime` to use a `civil.DateTime`.

On MySQL, every row of a call leaves out the same `?` members, since one insert writes them all. A row that differs from the first is an error that names the member.

## Drivers

| Database | Driver |
| --- | --- |
| Postgres | jackc/pgx v5.7 or later, in every `QueryExecMode` |
| MySQL | go-sql-driver/mysql v1.9 or later, with and without `parseTime` and `interpolateParams` |
| SQLite | modernc.org/sqlite v1.38 or later, mattn/go-sqlite3, ncruces/go-sqlite3 |
| SQL Server | microsoft/go-mssqldb v1.7.2 or later |
| ClickHouse | ClickHouse/clickhouse-go/v2 v2.52 or later, over its native protocol or HTTP. The generated code doesn't build with an earlier one, which reads and writes some values as others |

- MySQL's `TIMESTAMP` comes back in the session's time zone, and go-sql-driver/mysql reads and writes a time in its `loc`: set both to UTC (`loc=UTC&time_zone=%27%2B00%3A00%27` in the DSN; `loc` is UTC by default) for the `time.Time` to be the instant the column holds.
- With another `loc`, set `parseTime=true` too, or a `datetime` is read as UTC and written in `loc`. The driver still reads a `datetime` in the hour that daylight saving skips there, or repeats, as another instant, which UTC has none of.
- Leave `parseTime` off to read a MySQL table that holds dates with a zero in them, which a server without `NO_ZERO_IN_DATE` takes. With it on, the driver reads `2026-05-00` as April 30, and `0000-00-00` as the first day of the year 1. With it off, either is an error, or its own text where `go.codecs` makes `date` and `datetime` a `string`.
- MySQL writes a `FLOAT` with six significant digits on its text protocol, which go-sql-driver/mysql uses for a statement with no parameters.
- On MySQL, a statement with a decimal, float or time parameter is prepared before it runs, even with `interpolateParams=true`. The driver would otherwise write a decimal or a time in quotes, which MySQL computes with as a double or compares as text, and the float `5.0` as the integer `5`. So `DBTX` has `PrepareContext` there.
- For a SQLite date column that holds numbers, use `cast(placed_on as integer)`. mattn/go-sqlite3 and ncruces/go-sqlite3 otherwise read any number as a time, so a year or a compact date such as `20260102` comes back as a wrong date.
- Leave mattn/go-sqlite3's `_loc` and modernc.org/sqlite's `_timezone` unset, so that a SQLite date with no offset is read in UTC.
- mattn/go-sqlite3 reads any number above 0 in a `BOOLEAN` column as true, and any other as false. With the other two drivers, a number that isn't 1 or 0 is an error.
- SQLite drivers can return `time.Time` even for `cast(day as text)`. The read fails rather than guessing the original text. To read the bytes, use `select cast(day as blob) as day from visits`.
- On SQL Server, a `time.Time` whose year isn't from 1 to 9999 is an error. go-mssqldb would send the first or the last instant it has.
- A `uniqueidentifier` is read in SQL Server's byte order, go-mssqldb's default: leave its `guid conversion` option off.
- On SQL Server, a statement with parameters runs through `sp_executesql`, which declares each one as the type Reylo inferred. A lookup by a `varchar` key then uses its index. A wrapper that logs queries sees the call, which names the `.sql` file, and finds the statement in its first argument.
- A `varchar` parameter on SQL Server takes the characters in the database's code page. Any other, such as `李` in a Latin1 database, is an error: keep such text in an `nvarchar` column. A search such as `name like '%' + :q + '%'` takes a `varchar` too, whatever the column, and `N'%' + :q + N'%'` an `nvarchar`.
- For a `varchar` column whose collation has another code page than the database's, a `_UTF8` one among them, write `:name::nvarchar(40)`. SQL Server otherwise writes the nearest character that page has, or a `?`, and looks for that one. It also cuts text that takes more bytes in the column's page than the column holds, with no error. Generate on a database with production's collation, for the same reason.
- The rows a write changed are go-mssqldb's count on SQL Server, which adds up the whole batch: a trigger's writes count too, and so does each `declare @name … = …`.

### Query comments

Each statement ends with a comment that names its `.sql` file, in [sqlcommenter](https://google.github.io/sqlcommenter/)'s format, as in TypeScript. On SQLite and ClickHouse it opens the statement:

```sql
select id, name from users where id = $1 /*file='db%2Fget_user.sql'*/
```

Set `sqlcommenter: false` in `.reylo.yaml` to leave it out.

### Errors

- **A value that can't be sent** is an error that names its parameter, and nothing runs: `insert_user.sql: parameter :profile: json: unsupported value: NaN`.
- **A null for a parameter that takes none** is one too, such as an unset `pgtype.Numeric` or `netip.Prefix`, one of those in a list, or a `NaN` on SQLite, which would store it as NULL.
- **A value that can't be read** names its statement and its column.
- **A second result set** on SQL Server is an error. A trigger that selects sends its rows before the statement's own. The statement has run by then, so roll back or don't run it again.
- **The database's own errors** are the driver's, so `errors.As` finds a `*pgconn.PgError`.

## Status

A preview: the generated API may change. It has no run-time filters yet, and no migrations from an app's own code. `internal/gen`'s tests compare the code written for each dialect's statements in `internal/gen/testdata` with its golden files; `e2e/run.sh` generates that code on live databases and runs it on each driver above, the oldest version included. It also writes and reads back every type of each database in every place a value can be: `e2e/matrix/refused/` lists each value the code refuses, and every other one comes back exactly.
