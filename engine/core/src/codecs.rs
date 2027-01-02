//! The `codecs` of each language's section in the project file: the type a project's queries give each
//! kind of value, in that language's own names. One table for every language, so that a kind of value
//! has one name in all of them (its kind in the type descriptor format, spec/index.ts, where it has
//! one), and none is left out of one by an oversight: a language that doesn't say what it does with a
//! kind here doesn't compile.

use serde::{Deserialize, Serialize};

/// The kinds of value, and the types of each database that are one. A language differs only where its
/// driver does, as sqlx does with a type of its own for `money`.
const KINDS: [&str; 13] = [
    // Postgres `numeric` and `money`, MySQL and ClickHouse `DECIMAL`, SQL Server `decimal`, `numeric`, `money` and `smallmoney`.
    "decimal",
    // Postgres `uuid`, ClickHouse `UUID`, SQL Server `uniqueidentifier`.
    "uuid",
    // `date`, and ClickHouse `Date32`.
    "date",
    // `time` on Postgres and SQL Server.
    "time",
    // Postgres `timestamp`, MySQL `DATETIME`, and `TIMESTAMP` unless the driver fixes the session's zone, SQL Server `datetime2`, `datetime` and `smalldatetime`.
    "datetime",
    // Postgres `timestamptz`, MySQL `TIMESTAMP` where the driver fixes the session's zone, ClickHouse `DateTime` and `DateTime64`.
    "instant",
    // SQL Server `datetimeoffset`.
    "zoned_datetime",
    // Postgres `interval`, MySQL `TIME`.
    "duration",
    // Postgres `bytea`, MySQL `BINARY`, `VARBINARY` and `BLOB`, and in TypeScript a `BIT` wider than 1, SQLite `BLOB`, SQL Server `binary`, `varbinary`, `image` and `rowversion`.
    "bytes",
    // MySQL `SET`.
    "set",
    // pgvector's `vector` and `halfvec`, MySQL `VECTOR`.
    "vector",
    // PostGIS `geometry` and `geography`, MySQL `GEOMETRY`.
    "geometry",
    // Postgres `inet` and `cidr`, ClickHouse `IPv4` and `IPv6`.
    "inet",
];

/// Whether each kind is in `chosen` or `only`, and nothing else is.
const fn every_kind(chosen: &[&str], only: &[&str]) -> bool {
    let mut i = 0;
    while i < KINDS.len() {
        if !holds(chosen, KINDS[i]) && !holds(only, KINDS[i]) {
            return false;
        }
        i += 1;
    }
    chosen.len() + only.len() == KINDS.len()
}

const fn holds(list: &[&str], name: &str) -> bool {
    let mut i = 0;
    while i < list.len() {
        let (a, b) = (list[i].as_bytes(), name.as_bytes());
        let mut at = 0;
        while at < a.len() && at < b.len() && a[at] == b[at] {
            at += 1;
        }
        if at == a.len() && at == b.len() {
            return true;
        }
        i += 1;
    }
    false
}

/// A language's codecs. A kind takes one of the types listed for it, the default first. One under
/// `only` has a single type, and its sentence is what a project that names it is told. `also` holds what
/// the language has beside the kinds: a library that covers several.
macro_rules! codecs {
    ($(#[$doc:meta])* $name:ident {
        $($(#[$kind_doc:meta])* $kind:ident: $ty:ident { $($variant:ident = $named:literal),* $(,)? },)*
    } only {
        $($only:ident: $says:literal,)*
    } $(also {
        $($(#[$also_doc:meta])* $also:ident: $also_ty:ident { $($also_variant:ident = $also_named:literal),* $(,)? },)*
    })?) => {
        const _: () = assert!(every_kind(&[$(stringify!($kind)),*], &[$(stringify!($only)),*]), concat!(stringify!($name), " answers for every kind of value, once"));

        $(#[$doc])*
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            $($(#[$kind_doc])* #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::config::typed")] pub $kind: Option<$ty>,)*
            $($($(#[$also_doc])* #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::config::typed")] pub $also: Option<$also_ty>,)*)?
        }

        impl $name {
            /// What a project that names a kind with one type here is told, by kind.
            const ONLY: &'static [(&'static str, &'static str)] = &[$((stringify!($only), $says)),*];
        }

        $(choice!($ty { $($variant = $named),* });)*
        $($(choice!($also_ty { $($also_variant = $also_named),* });)*)?
    };
}

macro_rules! choice {
    ($ty:ident { $($variant:ident = $named:literal),* }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
        pub enum $ty {
            $(#[serde(rename = $named)] $variant,)*
        }

        impl $ty {
            /// The type as the project file names it.
            pub fn name(self) -> &'static str {
                match self {
                    $($ty::$variant => $named,)*
                }
            }
        }
    };
}

/// What a project whose `<language>.codecs` names a kind with one type there is told, from the message
/// the parse refuses the key with; none for any other key.
pub(crate) fn only(message: &str) -> Option<&'static str> {
    let (language, rest) = message.split_once(".codecs: unknown field `")?;
    let kinds = match language {
        "js" => Codecs::ONLY,
        "go" => GoCodecs::ONLY,
        "rust" => RustCodecs::ONLY,
        "blood" => BloodCodecs::ONLY,
        _ => return None,
    };
    let kind = rest.split('`').next()?;
    kinds.iter().find(|(name, _)| *name == kind).map(|(_, says)| *says)
}

codecs! {
    /// The TypeScript type `.run()` returns each kind of value as, and takes its parameters as. A type
    /// other than the default is exact, or refuses a value it can't hold. A 64-bit integer has no
    /// choice: a bigint is its one exact type.
    Codecs {
        /// Postgres's `numeric` and MySQL's, ClickHouse's and SQL Server's `DECIMAL`. A `number`
        /// refuses a value a double can't hold; a decimal library, named by its package, is that
        /// library's value, from the app's own install.
        decimal: DecimalCodec { String = "string", Number = "number", DecimalJs = "decimal.js", BigNumberJs = "bignumber.js", BigJs = "big.js" },
        /// SQLite has no date type, and enforces no declared type that names one, so no SQLite column
        /// takes this codec, nor `time`'s or `datetime`'s.
        date: DateCodec { String = "string", Temporal = "Temporal.PlainDate" },
        /// A time of day with no zone. One that keeps its offset (`timetz`) keeps its text.
        time: TimeCodec { String = "string", Temporal = "Temporal.PlainTime" },
        /// A date and time of day as a wall clock reads: Postgres's `timestamp`, MySQL's `DATETIME` and `TIMESTAMP`.
        datetime: DateTimeCodec { String = "string", Temporal = "Temporal.PlainDateTime" },
        /// Postgres's `timestamptz`, and ClickHouse's `DateTime`.
        instant: InstantCodec { String = "string", Temporal = "Temporal.Instant" },
        /// SQL Server's `datetimeoffset`. A `Temporal.ZonedDateTime` has its offset as its time zone.
        zoned_datetime: ZonedDateTimeCodec { String = "string", Temporal = "Temporal.ZonedDateTime" },
        /// Postgres's `interval`, MySQL's `TIME`. A `Temporal.Duration` refuses one whose parts differ
        /// in sign, which it can't hold.
        duration: DurationCodec { String = "string", Temporal = "Temporal.Duration" },
        /// A `string` is their base64.
        bytes: BytesCodec { Uint8Array = "Uint8Array", String = "string" },
        /// MySQL's `SET`, a `Set` or an `Array` of its members.
        set: SetCodec { Set = "Set", Array = "Array" },
        /// pgvector's `vector` and `halfvec` and MySQL's `VECTOR`, an array of numbers, or a
        /// `TypedArray`: a `Float32Array`, and for a `halfvec` a `Float16Array`.
        vector: VectorCodec { Array = "Array", TypedArray = "TypedArray" },
        /// PostGIS's `geometry` and `geography`, and MySQL's `GEOMETRY`, in the database's own encoding
        /// where left out. `GeoJSON` is a GeoJSON geometry, with its SRID as an `srid` member.
        geometry: GeometryCodec { GeoJson = "GeoJSON" },
        /// Postgres's `inet` and `cidr`, and ClickHouse's `IPv4` and `IPv6`. `ip-address` is that
        /// library's `Address4` or `Address6`, from the app's own install.
        inet: InetCodec { String = "string", IpAddress = "ip-address" },
    } only {
        uuid: "a UUID is always a `string` in TypeScript, so it takes no codec",
    }
}

codecs! {
    /// The Go type of each kind of value, in results and parameters, written as its import path and its
    /// name, as `go doc` takes it: `uuid.UUID` is the standard library's, and
    /// `github.com/google/uuid.UUID` is Google's. A kind left out keeps the first type listed for its
    /// database, which holds every value or the most of them; every other type is exact, or refuses a
    /// value it can't hold. pgx's own types, `pgtype`'s, are for Postgres alone.
    GoCodecs {
        /// `pgtype.Numeric` on pgx, else a `string` of the number's exact text. shopspring's has no NaN
        /// or infinity, and a `float64` refuses a number it isn't exactly.
        decimal: GoDecimal { Pgtype = "github.com/jackc/pgx/v5/pgtype.Numeric", String = "string", Shopspring = "github.com/shopspring/decimal.Decimal", Float64 = "float64" },
        /// The standard library's needs Go 1.27.
        uuid: GoUuid { Google = "github.com/google/uuid.UUID", Std = "uuid.UUID" },
        /// `pgtype.Date` holds Postgres's infinities, and so does a `string`. A `string` of a date or a time
        /// is ISO 8601's, and MySQL's its own.
        date: GoDate { Time = "time.Time", Civil = "cloud.google.com/go/civil.Date", Pgtype = "github.com/jackc/pgx/v5/pgtype.Date", String = "string" },
        /// A time of day with no zone: `pgtype.Time` on pgx, else a `string` of its text. MySQL's `TIME`
        /// is a duration.
        time: GoTime { Pgtype = "github.com/jackc/pgx/v5/pgtype.Time", String = "string", Civil = "cloud.google.com/go/civil.Time" },
        datetime: GoDateTime { Time = "time.Time", Civil = "cloud.google.com/go/civil.DateTime", Pgtype = "github.com/jackc/pgx/v5/pgtype.Timestamp", String = "string" },
        instant: GoInstant { Time = "time.Time", Pgtype = "github.com/jackc/pgx/v5/pgtype.Timestamptz", String = "string" },
        /// Postgres's `interval`, and MySQL's `TIME`, which is a `time.Duration` already. An interval of
        /// months or days has no fixed length, so a `time.Duration` refuses it.
        duration: GoDuration { Pgtype = "github.com/jackc/pgx/v5/pgtype.Interval", Time = "time.Duration" },
        /// Postgres's `inet`. A `netip.Addr` refuses an address with a network's prefix length. A
        /// `cidr`, always a network, is a `netip.Prefix` either way.
        inet: GoInet { Prefix = "net/netip.Prefix", Addr = "net/netip.Addr" },
        /// pgvector's `vector`. pgvector-go's brings its types for a `halfvec` and a `sparsevec`, the last
        /// with no Go type otherwise. MySQL's `VECTOR` is always a `[]float32`.
        vector: GoVector { Slice = "[]float32", Pgvector = "github.com/pgvector/pgvector-go.Vector" },
        /// PostGIS's `geometry` and `geography`, and MySQL's `GEOMETRY`: the database's own bytes, or
        /// go-geom's, with their SRID.
        geometry: GoGeometry { Bytes = "[]byte", GoGeom = "github.com/twpayne/go-geom.T" },
    } only {
        zoned_datetime: "a date and time with its offset is always a `time.Time` in Go, so it takes no codec",
        bytes: "binary data is always a `[]byte` in Go, so it takes no codec",
        set: "a SET is always a slice of its labels in Go, so it takes no codec",
    }
}

codecs! {
    /// The crate whose types the Rust macros and generated modules use for each kind of value that more
    /// than one crate can hold. A kind left out takes the crate `reylo`'s Cargo features turn on, in
    /// their order where several are. A value here never turns a feature on: Cargo decides what is
    /// built, and Cargo merges the features of every crate in a build, so where another member of the
    /// workspace turns on a second crate, this says which one these queries use.
    RustCodecs {
        /// A `String` is the number's digits, with the zeros at its end.
        decimal: RustDecimal { RustDecimal = "rust_decimal", BigDecimal = "bigdecimal", String = "String" },
        /// Postgres's `inet` and `cidr`.
        inet: RustInet { IpNetwork = "ipnetwork", IpNet = "ipnet" },
        /// Each of these is a type of the library `dates` names where left out, and a `String` its ISO 8601
        /// text, which needs no library. SQLite's is the text as stored.
        date: RustDate { String = "String" },
        time: RustTime { String = "String" },
        datetime: RustDateTime { String = "String" },
        instant: RustInstant { String = "String" },
        zoned_datetime: RustZonedDateTime { String = "String" },
        duration: RustDuration { String = "String" },
    } only {
        uuid: "a UUID is always a `uuid::Uuid` in Rust, so it takes no codec",
        bytes: "binary data is always a `Vec<u8>` in Rust, so it takes no codec",
        set: "a SET is always a `Vec` of an enum of its labels in Rust, so it takes no codec",
        vector: "a vector takes no codec in Rust: it is a `Vec<f32>`, or on Postgres pgvector's own type with `reylo`'s `pgvector` feature",
        geometry: "a geometry is always its bytes in Rust, a `Vec<u8>`, so it takes no codec",
    } also {
        /// Dates, times and instants, and the arrays and ranges of them; and with jiff, durations.
        dates: RustDates { Jiff = "jiff", Chrono = "chrono", Time = "time" },
    }
}

codecs! {
    /// The Blood type of each kind of value, named as Blood names it. `str` is the text the database
    /// writes, which holds what the other type refuses, as an infinite date, `24:00:00` or a NaN.
    BloodCodecs {
        /// Postgres's `numeric` and `money`. A `decimal.Decimal` refuses a value past 28 digits, a NaN
        /// and an infinity.
        decimal: BloodDecimal { Typed = "decimal.Decimal", Text = "str" },
        uuid: BloodUuid { Typed = "std.Uuid", Text = "str" },
        date: BloodDate { Typed = "std.time.Date", Text = "str" },
        time: BloodTime { Typed = "std.time.TimeOfDay", Text = "str" },
        datetime: BloodDateTime { Typed = "std.time.DateTime", Text = "str" },
        instant: BloodInstant { Typed = "std.time.Timestamp", Text = "str" },
        /// A `std.time.Duration` refuses an interval of months or days, which have no fixed length.
        duration: BloodDuration { Text = "str", Typed = "std.time.Duration" },
        /// Postgres's `inet` and `cidr`. A `std.sys.IpAddr` refuses an address with a network's prefix
        /// length; a `cidr`, always a network, is then a `trie.IpNet`.
        inet: BloodInet { Text = "str", Typed = "std.sys.IpAddr" },
    } only {
        zoned_datetime: "Blood reads no database with a date and time that keeps its offset",
        bytes: "binary data is always a `Vec<u8>` in Blood, so it takes no codec",
        set: "Blood reads no database with a SET",
        vector: "a vector is always a `Vec<f32>` in Blood, so it takes no codec",
        geometry: "a geometry is always a `str` in Blood, the text Postgres writes, so it takes no codec",
    } also {
        /// JSON whose shape Reylo doesn't know. A known shape is a struct either way.
        json: BloodJson { Typed = "std.json.Value", Text = "str" },
    }
}
