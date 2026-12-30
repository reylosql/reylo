# Primitives

> SQL-to-TypeScript and Rust primitive type mappings across Postgres, MySQL, SQLite, ClickHouse, and SQL Server.

Reylo decodes values itself, so types are the same with every driver. 64-bit integers are `bigint`. Decimals are strings. Instants are UTC strings in ISO 8601 format, never a `Date`. Override decimals and instants with [`js.codecs`](https://reylo.dev/docs/configuration#jscodecs):

**Postgres**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `smallint`, `integer`, `oid` | `number` |
| `bigint` | `bigint` |
| `real`, `double precision` | `number` |
| `numeric`, `money` | `string` |
| `text`, `varchar`, `char` | `string` |
| `boolean` | `boolean` |
| `uuid` | `string` |
| `date` | `string`, as `2026-10-20` |
| `timestamp` | `string`, as `2026-10-20T10:00:00.123456` |
| `timestamptz` | `string`, the instant in UTC, as `2026-10-20T08:00:00.123456Z` |
| `time`, `timetz` | `string` |
| `interval` | `string`, an ISO 8601 duration, as `P1DT2H3M4S` |
| `json`, `jsonb` | `Json`, any JSON value, unless [its schema or the query](https://reylo.dev/docs?example=json#inference) types it |
| `bytea` | `Uint8Array` |
| An array | an array of its element type, a `NULL` element `null` |
| An enum | the union of its labels |
| A domain | its base type |
| A row value of a table, a subquery or a composite type | an object of its fields |
| `point`, `box`, `circle` and the other geometric types | an object of its fields, as `{ x, y }` |
| A range | an object of its bounds, as `{ lower: 1, upper: 5, bounds: "[)" }`; a multirange an array of them |
| pgvector's `vector`, `halfvec` | `number[]` |
| `hstore` | `Record<string, string \| null>` |
| Every other type (`inet`, `cidr`, `tsvector`, `xml`, …) | a `string`, as the database writes it |

**Rust**

| SQL type | Rust |
| --- | --- |
| `smallint`, `integer`, `oid` | `i16`, `i32`, sqlx's `Oid` |
| `bigint` | `i64` |
| `real`, `double precision` | `f32`, `f64` |
| `numeric`, `money` | `rust_decimal::Decimal` or `bigdecimal::BigDecimal`, sqlx's `PgMoney` |
| `text`, `varchar`, `char` | `String` |
| `boolean` | `bool` |
| `uuid` | `uuid::Uuid` |
| `date` | `jiff::civil::Date`, `chrono::NaiveDate`, or `time::Date` |
| `timestamp` | `jiff::civil::DateTime`, `chrono::NaiveDateTime`, or `time::PrimitiveDateTime` |
| `timestamptz` | `jiff::Timestamp`, `chrono::DateTime<Utc>`, or `time::OffsetDateTime` |
| `time` | `jiff::civil::Time`, `chrono::NaiveTime`, or `time::Time` |
| `timetz` | sqlx's `PgTimeTz<jiff::civil::Time, jiff::tz::Offset>` |
| `interval` | `jiff::Span`, or sqlx's `PgInterval` with `chrono` or `time` |
| `json`, `jsonb` | `serde_json::Value`, or sqlx's `Json` of a struct |
| `bytea` | `Vec<u8>` |
| `inet`, `cidr` | `ipnetwork::IpNetwork`, or `ipnet::IpNet` |
| `macaddr` | `mac_address::MacAddress` |
| `bit`, `varbit` | `bit_vec::BitVec` |
| An array | a `Vec` of its element type, each an `Option` where an element can be NULL |
| An enum | an enum the module holds |
| A domain | its base type |
| A row value of a table, a subquery or a composite type | not yet: cast it to `text` |
| `point`, `box`, `circle` and the other geometric types | sqlx's `PgPoint`, `PgBox`, `PgCircle` and the rest |
| A range | not yet: cast it to `text` |
| pgvector's `vector`, `halfvec` | `pgvector::Vector`, `pgvector::HalfVector`, with Reylo's `pgvector` feature |
| `hstore` | sqlx's `PgHstore` |
| Every other type (`macaddr8`, `tsvector`, `xml`, …) | not yet: cast it to `text` |

**MySQL**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `TINYINT`, `SMALLINT`, `MEDIUMINT`, `INT`, `YEAR` | `number` |
| `BOOLEAN` (a `TINYINT(1)`), `BIT(1)` | `boolean` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `boolean` |
| `BIGINT`, `count(*)` | `bigint` |
| `DECIMAL` | `string` |
| `FLOAT`, `DOUBLE` | `number` |
| `CHAR`, `VARCHAR`, `TEXT` | `string` |
| `ENUM` | the union of its labels |
| `SET` | a `Set` of its labels |
| `DATE` | `string`, as `2026-10-20` |
| `DATETIME`, `TIMESTAMP` | `string`, as `2026-10-20T10:00:00.123` |
| `TIME` | `string` |
| `JSON` | `Json`, any JSON value, unless [its schema or the query](https://reylo.dev/docs?example=json#inference) types it |
| `BINARY`, `VARBINARY`, `BLOB`, `BIT` wider than 1 | `Uint8Array` |
| `VECTOR` | `number[]` |

**Rust**

| SQL type | Rust |
| --- | --- |
| `TINYINT`, `SMALLINT`, `MEDIUMINT`, `INT`, `YEAR` | `i8`, `i16`, `i32`, `i32`, `u16`; `u8` to `u32` when `UNSIGNED` |
| `BOOLEAN` (a `TINYINT(1)`), `BIT(1)` | `bool` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `bool` |
| `BIGINT`, `count(*)` | `i64`, or `u64` when `UNSIGNED` |
| `DECIMAL` | `rust_decimal::Decimal` or `bigdecimal::BigDecimal` |
| `FLOAT`, `DOUBLE` | `f32`, `f64` |
| `CHAR`, `VARCHAR`, `TEXT` | `String` |
| `ENUM` | an enum the module holds; a `String` for one label |
| `SET` | `String`, its labels joined by commas |
| `DATE` | `jiff::civil::Date`, `chrono::NaiveDate`, or `time::Date` |
| `DATETIME` | `jiff::civil::DateTime`, `chrono::NaiveDateTime`, or `time::PrimitiveDateTime` |
| `TIMESTAMP` | `jiff::Timestamp`, `chrono::DateTime<Utc>`, or `time::OffsetDateTime` |
| `TIME` | `jiff::SignedDuration`, or sqlx's `MySqlTime` with `chrono` or `time` |
| `JSON` | `serde_json::Value`, or sqlx's `Json` of a struct |
| `BINARY`, `VARBINARY`, `BLOB` | `Vec<u8>` |
| `BIT` wider than 1 | `u64` |
| `VECTOR` | not yet |

**SQLite**

**TypeScript**

| Declared type | TypeScript |
| --- | --- |
| `INTEGER`, `INT`, `count(*)` | `number` |
| `BIGINT`, `INT8`, `UNSIGNED BIG INT` | `bigint` |
| `REAL` | `number` |
| `TEXT` | `string` |
| `BLOB` | `Uint8Array` |
| `BOOLEAN`, `BOOL` | `boolean` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `boolean` |
| `NUMERIC`, `DATE`, `DATETIME` | `number \| string` |
| No type, or `ANY` in a `STRICT` table | `unknown` |
| `json_object(…)`, `json_group_array(…)` | [the object or array it builds](https://reylo.dev/docs?example=json#inference) |

**Rust**

| Declared type | Rust |
| --- | --- |
| `INTEGER`, `INT`, `count(*)` | `i64` |
| `BIGINT`, `INT8`, `UNSIGNED BIG INT` | `i64` |
| `REAL` | `f64` |
| `TEXT` | `String` |
| `BLOB` | `Vec<u8>` |
| `BOOLEAN`, `BOOL` | `bool` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `bool` |
| `DATE` | `jiff::civil::Date`, `chrono::NaiveDate`, or `time::Date` |
| `DATETIME`, `TIMESTAMP` | `jiff::civil::DateTime`, `chrono::NaiveDateTime`, or `time::PrimitiveDateTime` |
| `TIMESTAMPTZ` | `jiff::Timestamp`, `chrono::DateTime<Utc>`, or `time::OffsetDateTime` |
| `TIME` | `jiff::civil::Time`, `chrono::NaiveTime`, or `time::Time` |
| `UUID` | `uuid::Uuid` |
| `NUMERIC` | not yet: cast it, as `cast(x as real)` |
| No type, or `ANY` in a `STRICT` table | not yet: cast it |
| `json_object(…)`, `json_group_array(…)` | sqlx's `Json` of what it builds |

**ClickHouse**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `Int8`, `Int16`, `Int32`, `UInt8`, `UInt16`, `UInt32` | `number` |
| `Int64` to `Int256`, `UInt64` to `UInt256`, `count()` | `bigint` |
| `Float32`, `Float64`, `BFloat16` | `number` |
| `Decimal` | `string` |
| `String`, `FixedString` | `string` |
| `Bool` | `boolean` |
| `UUID`, `IPv4`, `IPv6` | `string` |
| `Date`, `Date32` | `string`, as `2026-10-20` |
| `DateTime`, `DateTime64` | `string`, the instant in UTC, as `2026-10-20T08:00:00.123Z` |
| `Enum8`, `Enum16` | the union of its labels |
| `Array(T)` | an array of its element type |
| `Tuple(…)` | a tuple, or an object of its fields where they have names |
| `Map(K, V)` | an array of `{ key, value }` pairs |
| `Nullable(T)` | `T \| null` |
| `LowCardinality(T)` | the type of `T` |
| `JSON`, `Dynamic`, `AggregateFunction`, an interval, `Time`, `Time64` | not yet: select it as [a type Reylo reads](https://reylo.dev/docs/clickhouse#unread-types) |

**Rust**

The Rust crate doesn't support ClickHouse yet, because sqlx has no ClickHouse driver.

**SQL Server**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `tinyint`, `smallint`, `int`, `count(*)` | `number` |
| `bigint`, `count_big(*)` | `bigint` |
| `bit` | `boolean` |
| `decimal`, `numeric`, `money`, `smallmoney` | `string` |
| `float`, `real` | `number` |
| `char`, `varchar`, `nchar`, `nvarchar`, `text`, `ntext`, `xml` | `string` |
| `binary`, `varbinary`, `image`, `rowversion` | `Uint8Array` |
| `uniqueidentifier` | `string`, in capitals |
| `date` | `string`, as `2026-10-20` |
| `time` | `string` |
| `datetime2`, `datetime`, `smalldatetime` | `string`, as `2026-10-20T10:00:00.123` |
| `datetimeoffset` | `string`, with the offset it was written with, as `2026-10-20T10:00:00.123+05:30` |
| A `for json` subquery, `json_object(…)`, `json_array(…)` | [the object or array it builds](https://reylo.dev/docs?example=json#inference) |

**Rust**

The Rust crate doesn't support SQL Server yet, because sqlx has no SQL Server driver.

Each database's page has every rule and edge case: [Postgres](https://reylo.dev/docs/postgres#data-types), [MySQL](https://reylo.dev/docs/mysql#data-types), [SQLite](https://reylo.dev/docs/sqlite#data-types), [ClickHouse](https://reylo.dev/docs/clickhouse#data-types), and [SQL Server](https://reylo.dev/docs/sqlserver#data-types).
