//! Compile-time SQL type inference for Rust: on Postgres, MySQL and SQLite with sqlx, on Postgres with
//! tokio-postgres, on SQL Server with tiberius, and on ClickHouse with the `clickhouse` crate.
//!
//! Write one-shot queries inline with `reylo::query!("select name from users where id = $1", id)`
//! or attach `#[reylo::sql("…")] pub mod get_user {}` for named, reusable query types.
//! Both share the same compile-time analysis and offline cache (`reylo/.cache/`), and run on the
//! caller's own pool, connection or transaction:
//! `get_user::Params { id: 2 }.run(&pool)` returns what the statement's cardinality says, so a key
//! lookup is an `Option<get_user::Row>` and a `count(*)` one `Row`, with no fetch method chosen.
//! In a crate with the `tokio_postgres_0_7` feature they run on a tokio-postgres client or transaction. One
//! that has sqlx too names the driver, as `reylo::sqlx::query!` or `reylo::tokio_postgres::query!`. SQL
//! Server's run on tiberius, with the `tiberius_0_13` feature, and ClickHouse's on the `clickhouse` crate, with
//! `clickhouse_0_15`.
//!
//! A query that returns a list is filtered, sorted and paged as it runs by its own module's macros, each checked by
//! the database as the crate compiles: `let posts = posts::query!(user_id = 3);`, then
//! `posts::filter!("title ilike :term", term = term).limit(20).run(&pool)` ([`List`]).
//!
//! Each database enum a query reads or binds is an enum in its module, which implements [`Enum`];
//! `#[reylo::reflect("…")]` makes one of the crate's own enums one too.

#[cfg(feature = "macros")]
pub use reylo_macros::{query, reflect, sql};

#[cfg(feature = "migrate")]
pub mod migrate;
/// The project's migrations, compiled in: `reylo::migrate!().run(&pool)` runs `reylo migrate deploy`
/// from the app, and `.status(&pool)` `reylo migrate status` ([`migrate::Migrator`]).
#[cfg(feature = "migrate")]
pub use reylo_macros::migrate;

#[doc(hidden)]
pub mod document;
mod enums;
mod exact;
// What reads a date's text, which only a date library's feature calls.
#[cfg_attr(not(all(any(feature = "chrono", feature = "_time"), any(feature = "_sqlx", feature = "tokio_postgres_0_7", feature = "tiberius_0_13"))), allow(dead_code))]
mod moment;
mod structured;
#[cfg(feature = "postgres")]
mod pg_binary;
#[cfg(feature = "postgres")]
mod pg_codecs;
// Only a query on tokio-postgres holds one of these: sqlx has its own of each.
#[cfg(feature = "postgres")]
#[cfg_attr(not(feature = "tokio_postgres_0_7"), allow(dead_code))]
mod pg_types;
#[cfg(feature = "postgres")]
mod row_order;
#[cfg(feature = "tokio_postgres_0_7")]
mod tokio_pg;
#[cfg(feature = "clickhouse_0_15")]
mod ch;
#[cfg(feature = "tiberius_0_13")]
mod tds;
mod finite;
mod json;
mod json_schema;
#[cfg(feature = "mysql")]
mod mysql_types;
#[cfg(all(feature = "postgres", feature = "pgvector"))]
mod vector;
#[cfg(all(feature = "postgres", feature = "_sqlx", any(feature = "ipnetwork", feature = "ipnet")))]
mod network;
#[cfg(feature = "jiff")]
mod jiff_codec;
mod fit;
mod list;
mod nested;
pub use enums::{Covers, Enum, EnumId, HasLabel, HasLabels, Label, Labels, UnexpectedRow};
#[cfg(feature = "_sqlx")]
pub use exact::Exact;
pub use list::{Count, List};
pub use nested::Nested;

/// A value's error, as both drivers take one.
#[doc(hidden)]
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Queries on tokio-postgres 0.7. `reylo::query!` and `#[reylo::sql]` run on it in a crate that has it alone, and
/// in one that has sqlx too, `reylo::tokio_postgres::query!` and `#[reylo::tokio_postgres::sql]` do.
#[cfg(feature = "tokio_postgres_0_7")]
pub mod tokio_postgres {
    pub use crate::tokio_pg::{Connection, Error, Prepared, Result};
    #[cfg(feature = "macros")]
    pub use reylo_macros::{query_tokio_postgres as query, sql_tokio_postgres as sql};
    /// The project's migrations, compiled in: `reylo::tokio_postgres::migrate!().run(&mut client)` runs
    /// `reylo migrate deploy` from the app, and `.status(&mut client)` `reylo migrate status` ([`Migrator`]).
    #[cfg(feature = "migrate")]
    pub use reylo_macros::migrate_tokio_postgres as migrate;
    #[cfg(feature = "migrate")]
    pub use crate::migrate::on_tokio::Migrator;

    /// The types a query's fields have beside the standard library's: those only Postgres has, and the
    /// crates reylo's features turn on.
    pub mod types {
        pub use crate::pg_types::{PgBox, PgCircle, PgCube, PgInterval, PgLSeg, PgLine, PgMoney, PgPath, PgPoint, PgPolygon, PgRange, PgTimeTz};
        #[cfg(feature = "bigdecimal")]
        pub use ::bigdecimal::BigDecimal;
        #[cfg(feature = "bit-vec")]
        pub use ::bit_vec::BitVec;
        #[cfg(feature = "chrono")]
        pub use ::chrono;
        #[cfg(feature = "ipnet")]
        pub use ::ipnet;
        #[cfg(feature = "ipnetwork")]
        pub use ::ipnetwork;
        #[cfg(feature = "mac_address")]
        pub use ::mac_address;
        #[cfg(feature = "rust_decimal")]
        pub use ::rust_decimal::Decimal;
        #[cfg(feature = "_time")]
        pub use ::time;
        #[cfg(feature = "uuid")]
        pub use ::uuid::Uuid;
    }
}

/// What SQL Server's queries have on tiberius 0.13, where `reylo::query!` and `#[reylo::sql]` run them:
/// `.run(&mut client)` takes a `tiberius::Client`.
#[cfg(feature = "tiberius_0_13")]
pub mod tiberius {
    pub use crate::tds::{Connection, Error, Result};
    /// The project's migrations, compiled in: `reylo::migrate!()` in a crate that has sqlx too, where that
    /// name runs on sqlx. `reylo::tiberius::migrate!().run(&mut client)` runs `reylo
    /// migrate deploy` from the app, and `.status(&mut client)` `reylo migrate status` ([`Migrator`]).
    #[cfg(feature = "migrate")]
    pub use reylo_macros::migrate_tiberius as migrate;
    #[cfg(feature = "migrate")]
    pub use crate::migrate::on_tiberius::Migrator;

    /// The types a query's fields have beside the standard library's: those of the crates reylo's features
    /// turn on.
    pub mod types {
        #[cfg(feature = "bigdecimal")]
        pub use ::bigdecimal::BigDecimal;
        #[cfg(feature = "chrono")]
        pub use ::chrono;
        #[cfg(feature = "rust_decimal")]
        pub use ::rust_decimal::Decimal;
        #[cfg(feature = "_time")]
        pub use ::time;
        #[cfg(feature = "uuid")]
        pub use ::uuid::Uuid;
    }
}

/// What ClickHouse's queries have on the `clickhouse` crate 0.15, where `reylo::query!` and `#[reylo::sql]` run
/// them: `.run(&client)` takes a `clickhouse::Client`.
#[cfg(feature = "clickhouse_0_15")]
pub mod clickhouse {
    pub use crate::ch::{Error, Result};
    pub use ::clickhouse::Client;

    /// The types a query's fields have beside the standard library's: the crate's own of 256 bits, and those of
    /// the crates reylo's features turn on.
    pub mod types {
        #[cfg(feature = "bigdecimal")]
        pub use ::bigdecimal::BigDecimal;
        #[cfg(feature = "chrono")]
        pub use ::chrono;
        pub use ::clickhouse::types::{Int256, UInt256};
        #[cfg(feature = "rust_decimal")]
        pub use ::rust_decimal::Decimal;
        #[cfg(feature = "_time")]
        pub use ::time;
        #[cfg(feature = "uuid")]
        pub use ::uuid::Uuid;
    }
}

#[cfg(all(feature = "sqlx_0_9", feature = "sqlx_0_8"))]
compile_error!("reylo's sqlx_0_9 and sqlx_0_8 features are both on: turn on the one of the sqlx the crate runs on, with `default-features = false` for sqlx_0_8");
#[cfg(not(any(feature = "sqlx_0_9", feature = "sqlx_0_8", feature = "tokio_postgres_0_7", feature = "tiberius_0_13", feature = "clickhouse_0_15")))]
compile_error!("reylo needs the feature of the driver the crate runs on: sqlx_0_9 (a default feature), sqlx_0_8, tokio_postgres_0_7, tiberius_0_13 or clickhouse_0_15");
#[cfg(all(feature = "tokio_postgres_0_7", not(feature = "postgres")))]
compile_error!("reylo's tokio_postgres_0_7 feature runs Postgres's queries: turn the postgres feature on");
#[cfg(all(any(feature = "mysql", feature = "sqlite"), not(feature = "_sqlx")))]
compile_error!("reylo's mysql and sqlite features run on sqlx: turn on sqlx_0_9 or sqlx_0_8");
#[cfg(all(feature = "sqlx_0_8", feature = "sqlite"))]
compile_error!("reylo's sqlite feature runs on sqlx 0.9 alone: sqlx 0.8's SQLite links libsqlite3-sys 0.30, and the macro's SQLite client a newer one, which Cargo cannot build beside it");

// What the expansion names, so that a crate needs no dependency of its own on them.
pub use serde;
pub use serde_json;
/// The sqlx the crate runs on. Its `query!` here is Reylo's, not sqlx's own: `reylo::query!`, run on sqlx in a
/// crate that has another Postgres driver too, as `#[reylo::sqlx::sql]` is `#[reylo::sql]`.
#[cfg(feature = "_sqlx")]
pub mod sqlx {
    #[cfg(feature = "macros")]
    pub use reylo_macros::{query_sqlx as query, sql_sqlx as sql};
    #[cfg(feature = "sqlx_0_9")]
    pub use ::sqlx::*;
    #[cfg(all(feature = "sqlx_0_8", not(feature = "sqlx_0_9")))]
    pub use ::sqlx08::*;
}

/// Finds each of a statement's `columns` in a row by its name, or says they are where the statement has them:
/// the name of one the row lacks, or has twice, with why. ClickHouse's rows find theirs with their types (src/ch.rs).
#[cfg(any(feature = "_sqlx", feature = "tokio_postgres_0_7", feature = "tiberius_0_13"))]
fn find<'r, 'c>(row: impl Iterator<Item = &'r str> + Clone, columns: impl Iterator<Item = &'c str> + Clone) -> Result<Option<Vec<usize>>, (String, Option<&'static str>)> {
    // No two of a statement's columns share a name.
    if row.clone().eq(columns.clone()) {
        return Ok(None);
    }
    let place = |column: &'c str| {
        let mut found = row.clone().enumerate().filter(|(_, name)| *name == column).map(|(at, _)| at);
        match (found.next(), found.next()) {
            (Some(at), None) => Ok(at),
            (None, _) => Err((column.to_string(), None)),
            _ => Err((column.to_string(), Some("this database returns two columns of this name: list the columns in place of `*`, or give one another name with `as`"))),
        }
    };
    columns.map(place).collect::<Result<_, _>>().map(Some)
}

#[cfg(feature = "uuid")]
#[cfg_attr(not(any(feature = "_sqlx", feature = "tokio_postgres_0_7", feature = "tiberius_0_13")), allow(dead_code))]
mod uuids {
    use crate::BoxError;
    use ::uuid::Uuid;

    /// What a column that holds a UUID is read as before it is one .
    pub trait HoldsUuid {
        type Uuid;
        fn uuid(self) -> Result<Self::Uuid, BoxError>;
    }

    impl HoldsUuid for Vec<u8> {
        type Uuid = Uuid;
        fn uuid(self) -> Result<Uuid, BoxError> {
            Uuid::from_slice(&self).map_err(|_| format!("the column holds {} bytes, and a UUID is 16", self.len()).into())
        }
    }

    impl HoldsUuid for String {
        type Uuid = Uuid;
        fn uuid(self) -> Result<Uuid, BoxError> {
            Uuid::try_parse(&self).map_err(|_| format!("the column holds {self:?}, which is no UUID").into())
        }
    }

    impl<T: HoldsUuid> HoldsUuid for Option<T> {
        type Uuid = Option<T::Uuid>;
        fn uuid(self) -> Result<Option<T::Uuid>, BoxError> {
            self.map(T::uuid).transpose()
        }
    }
}

/// sqlx's half of what the expansion names, which `__private` re-exports.
#[cfg(feature = "_sqlx")]
mod on_sqlx {
    use crate::sqlx;
    use futures_util::TryStreamExt;

    /// The buffer a database's `Encode` writes into: sqlx 0.8 names it with the lifetime of the
    /// query it is bound to, and sqlx 0.9 without.
    #[cfg(feature = "sqlx_0_9")]
    pub type ArgumentBuffer<'q, DB> = <DB as sqlx::Database>::ArgumentBuffer;
    #[cfg(all(feature = "sqlx_0_8", not(feature = "sqlx_0_9")))]
    pub type ArgumentBuffer<'q, DB> = <DB as sqlx::Database>::ArgumentBuffer<'q>;

    /// A statement's values, whose name for `DB` differs between sqlx's releases as its buffer's does.
    #[cfg(feature = "sqlx_0_9")]
    pub type Arguments<'q, DB> = <DB as sqlx::Database>::Arguments;
    #[cfg(all(feature = "sqlx_0_8", not(feature = "sqlx_0_9")))]
    pub type Arguments<'q, DB> = <DB as sqlx::Database>::Arguments<'q>;

    /// A Postgres array column, checked by its element `E` as sqlx checks one value, the element's
    /// domains resolved to their base. sqlx checks an array by the array type's oid, and a domain's
    /// array has an oid of its own (`network[]` for `create domain network as cidr`), which no
    /// decoder lists. Any other column is checked by sqlx, whose error names it.
    #[cfg(feature = "postgres")]
    pub fn array<'r, A, E>(row: &'r sqlx::postgres::PgRow, index: usize) -> sqlx::Result<A>
    where
        A: sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
        E: sqlx::Type<sqlx::Postgres>,
    {
        use sqlx::postgres::PgTypeKind;
        use sqlx::{Column, Row};
        let ty = row.column(index).type_info();
        if let PgTypeKind::Array(element) = ty.kind() {
            let mut element = element;
            while let PgTypeKind::Domain(base) = element.kind() {
                element = base;
            }
            if E::compatible(element) {
                return row.try_get_unchecked(index);
            }
        }
        row.try_get(index)
    }

    /// A column's value as one of an enum's variants, or the error that names the column and the
    /// value, which is no value of the enum.
    pub fn from_label<T: crate::Enum>(label: &str, column: &str) -> sqlx::Result<T> {
        T::from_label(label).ok_or_else(|| sqlx::Error::ColumnDecode {
            index: column.to_string(),
            source: format!("{label:?} is no value of the enum Reylo inferred for the column ({})", T::LABELS.join(", ")).into(),
        })
    }

    /// Where a row holds each of its statement's columns: where the statement has them, or where each is.
    pub struct Places(Option<Vec<usize>>);

    impl Places {
        pub fn at(&self, index: usize) -> usize {
            self.0.as_ref().map_or(index, |places| places[index])
        }
    }

    /// Finds each of `columns` in a row by its name. A `*` returns its table's columns in the table's own
    /// order, which can be another on the database the app runs on, with others added since. A name the row
    /// has twice, as once a table beside a `*` gains a column of the same name, says nothing of which.
    pub fn places<R: sqlx::Row>(row: &R, columns: &[&str]) -> sqlx::Result<Places> {
        crate::find(row.columns().iter().map(sqlx::Column::name), columns.iter().copied()).map(Places).map_err(|(index, source)| match source {
            None => sqlx::Error::ColumnNotFound(index),
            Some(source) => sqlx::Error::ColumnDecode { index, source: source.into() },
        })
    }

    /// A failed read of the column at a place in the row, under the column's name.
    pub fn named<R: sqlx::Row>(row: &R, error: sqlx::Error) -> sqlx::Error {
        under_name(row.columns().iter().map(sqlx::Column::name), error)
    }

    fn under_name<'r>(mut row: impl Iterator<Item = &'r str>, error: sqlx::Error) -> sqlx::Error {
        match error {
            sqlx::Error::ColumnDecode { index, source } => {
                let name = index.parse::<usize>().ok().and_then(|at| row.nth(at));
                sqlx::Error::ColumnDecode { index: name.map_or(index, String::from), source }
            }
            error => error,
        }
    }

    #[cfg(feature = "uuid")]
    use crate::uuids::HoldsUuid;
    #[cfg(all(feature = "uuid", feature = "sqlite"))]
    use ::uuid::Uuid;
    use futures_core::stream::BoxStream;

    /// A SQLite column's UUID, from its 16 bytes or its text, whichever the row stores. sqlx 0.8 reads
    /// a `Uuid` only with its own `uuid` feature, which this one does not need.
    #[cfg(all(feature = "uuid", feature = "sqlite"))]
    pub struct StoredUuid(Uuid);

    #[cfg(all(feature = "uuid", feature = "sqlite"))]
    impl sqlx::Type<sqlx::Sqlite> for StoredUuid {
        fn type_info() -> sqlx::sqlite::SqliteTypeInfo {
            <Vec<u8> as sqlx::Type<sqlx::Sqlite>>::type_info()
        }

        /// Any value, for the decoder's error to say how to read one that is no UUID.
        fn compatible(_: &sqlx::sqlite::SqliteTypeInfo) -> bool {
            true
        }
    }

    #[cfg(all(feature = "uuid", feature = "sqlite"))]
    impl<'r> sqlx::Decode<'r, sqlx::Sqlite> for StoredUuid {
        fn decode(value: sqlx::sqlite::SqliteValueRef<'r>) -> Result<Self, sqlx::error::BoxDynError> {
            <crate::Exact<Uuid> as sqlx::Decode<sqlx::Sqlite>>::decode(value).map(|id| StoredUuid(id.0))
        }
    }

    #[cfg(all(feature = "uuid", feature = "sqlite"))]
    impl HoldsUuid for StoredUuid {
        type Uuid = Uuid;
        fn uuid(self) -> Result<Uuid, sqlx::error::BoxDynError> {
            Ok(self.0)
        }
    }

    /// The UUID a column holds, for a field of the crate's own row declared a `Uuid`: an error that
    /// names the column and the query where it holds none, or could not be read.
    #[cfg(feature = "uuid")]
    pub fn uuid<T: HoldsUuid>(held: sqlx::Result<T>, column: &str, sql: &str) -> sqlx::Result<T::Uuid> {
        let source = match held.map(T::uuid) {
            Ok(Ok(id)) => return Ok(id),
            Ok(Err(source)) | Err(sqlx::Error::ColumnDecode { source, .. }) => source,
            Err(error) => return Err(error),
        };
        Err(sqlx::Error::ColumnDecode { index: column.to_string(), source: format!("{source}, in the query `{sql}`").into() })
    }

    /// The statement's one row: none is sqlx's `RowNotFound`, and a second an [`crate::UnexpectedRow`].
    pub async fn exactly_one<R>(rows: BoxStream<'_, sqlx::Result<R>>, sql: &'static str) -> sqlx::Result<R> {
        at_most_one(rows, sql).await?.ok_or(sqlx::Error::RowNotFound)
    }

    /// The statement's row if it returned one; a second is an [`crate::UnexpectedRow`].
    pub async fn at_most_one<R>(mut rows: BoxStream<'_, sqlx::Result<R>>, sql: &'static str) -> sqlx::Result<Option<R>> {
        let Some(first) = rows.try_next().await? else { return Ok(None) };
        if rows.try_next().await?.is_some() {
            return Err(sqlx::Error::Decode(Box::new(crate::UnexpectedRow { sql })));
        }
        Ok(Some(first))
    }

    /// The statement's rows, each decoded as it arrives.
    pub fn rows<'e, R: Send + 'e, T: Send + 'e>(rows: BoxStream<'e, sqlx::Result<R>>, decode: fn(&R) -> sqlx::Result<T>) -> BoxStream<'e, sqlx::Result<T>> {
        Box::pin(rows.and_then(move |row| std::future::ready(decode(&row))))
    }

    #[cfg(test)]
    mod tests {
        use super::under_name;
        use crate::sqlx;

        #[test]
        fn a_failed_read_names_its_column_and_keeps_its_cause() {
            let failed = |index: &str| sqlx::Error::ColumnDecode { index: index.into(), source: Box::new(std::fmt::Error) };
            let row = ["id", "2"];
            let index = |error| match under_name(row.into_iter(), error) {
                sqlx::Error::ColumnDecode { index, source } if source.is::<std::fmt::Error>() => index,
                other => panic!("{other}"),
            };
            assert_eq!([index(failed("0")), index(failed("1")), index(failed("7")), index(failed("role"))], ["id", "2", "7", "role"]);
            assert!(matches!(under_name(row.into_iter(), sqlx::Error::RowNotFound), sqlx::Error::RowNotFound));
        }
    }
}

/// The macros of a module whose query returns a list, `query!`, `filter!` and `order_by!`, from what it goes by: the
/// first token is a `$` for theirs, and the last ones say which of them it has, each with a name of Reylo's own. A
/// query a clause can't go around has a reason in its place.
#[doc(hidden)]
#[macro_export]
macro_rules! __reylo_queryable {
    ($d:tt $query:tt $(($own:ident $kind:ident))*) => {$(
        #[allow(unused_macros)]
        macro_rules! $own { ($d($d given:tt)*) => { $crate::__private::list!($kind $query $d($d given)*) } }
        #[allow(unused_imports)]
        pub(crate) use $own as $kind;
    )*};
}

/// A generated module's macros in a crate with none.
#[cfg(not(feature = "macros"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __reylo_list {
    ($($given:tt)*) => { ::core::compile_error!("the database checks a clause as the crate compiles: turn on reylo's `macros` feature") };
}

/// Items only a `reylo` with sqlx has a use for.
#[cfg(feature = "_sqlx")]
#[doc(hidden)]
#[macro_export]
macro_rules! __reylo_if_sqlx {
    ($($items:tt)*) => { $($items)* };
}

#[cfg(not(feature = "_sqlx"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __reylo_if_sqlx {
    ($($items:tt)*) => {};
}

#[doc(hidden)]
pub mod __private {
    #[cfg(feature = "_sqlx")]
    pub use crate::on_sqlx::*;
    pub use crate::__reylo_if_sqlx as if_sqlx;
    /// tokio-postgres's half of what the expansion names.
    #[cfg(feature = "tokio_postgres_0_7")]
    pub mod tokio {
        #[cfg(feature = "uuid")]
        pub use crate::tokio_pg::uuid;
        pub use crate::list::on_tokio::TokioPostgres;
        pub use crate::tokio_pg::{affected, at_most_one, exactly_one, many, stream, Arg, Column, Places, Result, Sent};
        pub use ::tokio_postgres::Row;
    }
    /// tiberius's half of what the expansion names.
    #[cfg(feature = "tiberius_0_13")]
    pub mod tds {
        #[cfg(feature = "uuid")]
        pub use crate::tds::uuid;
        pub use crate::list::on_tiberius::Tiberius;
        pub use crate::tds::{affected, at_most_one, exactly_one, many, stream, Arg, Bound, Declared, Places, Result, Sent, TdsJson, TdsLabel, Zoned};
        pub use ::tiberius::Row;
    }
    /// The clickhouse crate's half of what the expansion names.
    #[cfg(feature = "clickhouse_0_15")]
    pub mod ch {
        pub use crate::list::on_clickhouse::ClickHouse;
        pub use crate::ch::{at_most_one, exactly_one, many, none, other_member, read, stream, takes, takes_variant, variant, write};
        pub use crate::ch::{Arg, ChRead, ChWrite, Field, Input, Members, Result, Sent, Stop, Text, Ty};
    }
    pub use crate::BoxError;
    pub use futures_core::stream::BoxStream;
    pub use crate::document;
    pub use crate::enums::read_label;
    pub use crate::list::{here, Binds, Clause, ClauseOf, ClauseText, ClauseTexts, Listed, Lists, Of, Starts, Statement};
    pub use crate::__reylo_queryable as queryable;
    #[cfg(not(feature = "macros"))]
    pub use crate::__reylo_list as list;
    #[cfg(feature = "macros")]
    pub use reylo_macros::list;
    pub use crate::fit::{fit_member, fit_param, Fit, Fitted, Limit};
    pub use crate::json_schema::{checked, written, Checked, JsonSchema};
    pub use crate::structured::{given, held_rows, json_member, json_rest, json_text, mysql_wire, Form, pg_f32_vector, pg_json_array_wire, pg_wire, set_labels, set_text, set_wire, sqlite_wire, JsonText, MysqlWire, PgJsonArray, PgWire, Rule, SetValue, SqliteWire, Wire};
    #[cfg(feature = "_sqlx")]
    pub use crate::structured::Insert;
    pub use crate::nested::{even, nest, nest_ref, whole_arrays};
    #[cfg(feature = "postgres")]
    pub use crate::structured::{
        pg_hex_wire, pg_int2vector_wire, pg_multirange_wire, pg_oidvector_wire, PgHexWire, PgInt2VectorWire, PgMultirangeWire, PgOidVectorWire, PgRangeText,
    };
    #[cfg(feature = "pgvector")]
    pub use crate::structured::pg_f16_vector;
    #[cfg(feature = "postgres")]
    pub use crate::pg_binary::{
        PgBinary, PgBinaryArray, PgBinaryEnum, PgBinaryJson, PgBinaryOptArray, PgBinaryRecord, PgJson, PgJsonb, PgMultirange, PgType, PgWrite,
    };
    #[cfg(all(feature = "postgres", feature = "_sqlx"))]
    pub use crate::pg_binary::{encode_pg_len_prefixed, encode_pg_range, is_named, unwrap_domain, PgDomainWrap, PgRangeCodec};
    #[cfg(feature = "postgres")]
    pub use crate::pg_codecs::{
        PgChar, PgCiText, PgGeography, PgGeometry, PgIdVector, PgInt2Vector, PgJsonPath, PgLsn, PgLtxtQuery, PgMacAddr8, PgRefCursor, PgSnapshot, PgSparseVec, PgTid, PgTsQuery, PgTsVector, PgU32, PgXid8, PgXml,
    };
    #[cfg(all(feature = "postgres", feature = "_sqlx"))]
    pub use crate::pg_codecs::{PgOidVector, PgRegDatabase, PgRegOid};
    #[cfg(feature = "postgres")]
    pub use crate::row_order::PgFields;
    #[cfg(feature = "postgres")]
    pub use crate::nested::{BindNested, PgNested, PgOptNested};
    #[cfg(all(feature = "postgres", feature = "_sqlx"))]
    pub use crate::row_order::read_row;
    #[cfg(feature = "mysql")]
    pub use crate::mysql_types::{MySqlGeometry, MySqlVector, MySqlVectorCodec, Sqlx09Only};
    #[cfg(all(feature = "postgres", feature = "pgvector"))]
    pub use crate::vector::{PgHalfVector, PgHalfVectorText, PgVector, PgVectorText};
    #[cfg(all(feature = "postgres", feature = "_sqlx", any(feature = "ipnetwork", feature = "ipnet")))]
    pub use crate::network::PgCidr;
    #[cfg(feature = "jiff")]
    pub use crate::jiff_codec::{Jiff, ViaTime};
    /// The crate the expansion names jiff's types by.
    #[cfg(feature = "jiff")]
    pub use ::jiff;
    #[cfg(feature = "uuid")]
    pub use ::uuid::Uuid;

    /// Whether a value of the enum of `a_type` and `a_labels` casts into the enum of `b_type` and
    /// `b_labels`, in a constant: a Postgres enum type's into the same type with the same values in
    /// the same order, and a list's (no type) into any enum that has each of its values.
    pub const fn casts_into(a_type: &str, a_labels: &[&str], b_type: &str, b_labels: &[&str]) -> bool {
        if !a_type.is_empty() {
            return same_enum(a_type, a_labels, b_type, b_labels);
        }
        let mut i = 0;
        while i < a_labels.len() {
            let mut j = 0;
            while j < b_labels.len() && !same_str(a_labels[i], b_labels[j]) {
                j += 1;
            }
            if j == b_labels.len() {
                return false;
            }
            i += 1;
        }
        true
    }

    /// FNV-1a over a value's text and a zero byte: the value as a type, `reylo::Label`. A module written
    /// since 0.14 holds the number, as `reylo-build` computes it.
    pub const fn label_hash(label: &str) -> u64 {
        let bytes = label.as_bytes();
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut i = 0;
        while i <= bytes.len() {
            hash ^= if i < bytes.len() { bytes[i] as u64 } else { 0 };
            hash = hash.wrapping_mul(0x0100_0000_01b3);
            i += 1;
        }
        hash
    }

    /// Whether two enums are the same database enum, in a constant: the same type, and the same
    /// values in the same order.
    const fn same_enum(a_type: &str, a_labels: &[&str], b_type: &str, b_labels: &[&str]) -> bool {
        if !same_str(a_type, b_type) || a_labels.len() != b_labels.len() {
            return false;
        }
        let mut i = 0;
        while i < a_labels.len() {
            if !same_str(a_labels[i], b_labels[i]) {
                return false;
            }
            i += 1;
        }
        true
    }

    const fn same_str(a: &str, b: &str) -> bool {
        let (a, b) = (a.as_bytes(), b.as_bytes());
        if a.len() != b.len() {
            return false;
        }
        let mut i = 0;
        while i < a.len() {
            if a[i] != b[i] {
                return false;
            }
            i += 1;
        }
        true
    }

    /// Whether two texts are the same, in a constant: a module `reylo generate:rust-sqlx` wrote
    /// holds this check of its `.sql` file against the text it was written from. A carriage return
    /// before a line feed is passed over, so a checkout that writes lines as CRLF, as git does on
    /// Windows, reads as the text the module was written from.
    pub const fn same_text(a: &str, b: &str) -> bool {
        let (a, b) = (a.as_bytes(), b.as_bytes());
        let (mut i, mut j) = (0, 0);
        loop {
            if i + 1 < a.len() && a[i] == b'\r' && a[i + 1] == b'\n' {
                i += 1;
            }
            if j + 1 < b.len() && b[j] == b'\r' && b[j + 1] == b'\n' {
                j += 1;
            }
            if i == a.len() || j == b.len() {
                return i == a.len() && j == b.len();
            }
            if a[i] != b[j] {
                return false;
            }
            i += 1;
            j += 1;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{casts_into, label_hash, same_text};

        #[cfg(any(feature = "_sqlx", feature = "tokio_postgres_0_7", feature = "tiberius_0_13"))]
        #[test]
        fn a_column_is_found_by_its_name_wherever_the_row_has_it() {
            use crate::find;
            let columns = ["id", "given", "family"];
            let at = |row: &[&str]| find(row.iter().copied(), columns.into_iter());
            assert_eq!(at(&["id", "given", "family"]), Ok(None));
            assert_eq!(at(&["id", "given", "family", "added"]), Ok(Some(vec![0, 1, 2])));
            assert_eq!(at(&["family", "added", "given", "id"]), Ok(Some(vec![3, 2, 0])));
            // One the table no longer has, dropped or renamed, is never the column that took its place.
            for row in [&["id", "family"][..], &["id", "nickname", "family"]] {
                assert_eq!(at(row), Err(("given".into(), None)));
            }
            // `select c.*, o.family`, once the first table has a family too.
            assert!(matches!(at(&["id", "given", "family", "family"]), Err((name, Some(_))) if name == "family"));
        }

        #[test]
        fn a_list_casts_into_any_enum_with_each_of_its_values_and_a_type_only_into_itself() {
            assert!(casts_into("", &["done", "todo"], "", &["todo", "doing", "done"]));
            assert!(casts_into("", &["sad", "ok"], "public.mood", &["ok", "sad"]));
            assert!(!casts_into("", &["todo", "doing", "done"], "", &["done", "todo"]));
            assert!(casts_into("public.mood", &["ok", "sad"], "public.mood", &["ok", "sad"]));
            assert!(!casts_into("public.mood", &["ok", "sad"], "", &["ok", "sad"]));
            assert!(!casts_into("public.mood", &["ok", "sad"], "public.feeling", &["ok", "sad"]));
        }

        #[test]
        fn a_label_hash_is_fnv_1a_of_the_text_and_a_zero_byte() {
            assert_eq!(label_hash(""), 0xaf63_bd4c_8601_b7df);
            assert_ne!(label_hash("ab"), label_hash("a"));
            assert_ne!(label_hash("draft"), label_hash("Draft"));
        }

        #[test]
        fn a_text_is_the_same_whichever_way_its_lines_end() {
            assert!(same_text("select 1\nfrom t\n", "select 1\nfrom t\n"));
            assert!(same_text("select 1\r\nfrom t\r\n", "select 1\nfrom t\n"));
            assert!(same_text("select 1\nfrom t\n", "select 1\r\nfrom t\r\n"));
            assert!(same_text("", ""));
            assert!(!same_text("select 1\n", "select 2\n"));
            assert!(!same_text("select 1", "select 1\n"));
            assert!(!same_text("a\rb", "a\nb"));
        }
    }
}
