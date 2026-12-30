//! The `codecs` of each language's section in the project file: the type a project's queries give each
//! kind of value, in that language's own names. One table for every language, so that a kind of value
//! has one name in all of them (its kind in the type descriptor format, spec/index.ts, where it has
//! one), and none is left out of one by an oversight: a language that doesn't say what it does with a
//! kind here doesn't compile.

use serde::{Deserialize, Serialize};

/// The kinds of value, in the order every language lists them.
const KINDS: [&str; 13] = ["decimal", "uuid", "date", "time", "datetime", "instant", "zoned_datetime", "duration", "bytes", "set", "vector", "geometry", "inet"];

/// Whether `listed` is every kind, in order.
const fn every_kind(listed: &[&str]) -> bool {
    if listed.len() != KINDS.len() {
        return false;
    }
    let mut i = 0;
    while i < KINDS.len() {
        let (a, b) = (listed[i].as_bytes(), KINDS[i].as_bytes());
        if a.len() != b.len() {
            return false;
        }
        let mut at = 0;
        while at < a.len() {
            if a[at] != b[at] {
                return false;
            }
            at += 1;
        }
        i += 1;
    }
    true
}

/// A language's codecs. Each kind takes one of the types listed for it, the default first, or is
/// `only` ever one, which its sentence says to a project that names it. `also` holds what the language
/// has beside the kinds: a library that covers several.
macro_rules! codecs {
    ($(#[$doc:meta])* $name:ident {
        $($(#[$kind_doc:meta])* $kind:ident: $ty:ident $choice:tt,)*
        $(; also { $($(#[$also_doc:meta])* $also:ident: $also_ty:ident $also_choice:tt,)* })?
    }) => {
        const _: () = assert!(every_kind(&[$(stringify!($kind)),*]), concat!(stringify!($name), " lists every kind of value, in order"));

        $(#[$doc])*
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            $($(#[$kind_doc])* #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::config::typed")] pub $kind: Option<$ty>,)*
            $($($(#[$also_doc])* #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::config::typed")] pub $also: Option<$also_ty>,)*)?
        }

        $(codecs!(@type $ty $choice);)*
        $($(codecs!(@type $also_ty $also_choice);)*)?
    };
    // A kind with one type: no value of this exists, and reading one says which it is.
    (@type $ty:ident ($only:literal)) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
        pub enum $ty {}

        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<$ty, D::Error> {
                Err(serde::de::Error::custom($only))
            }
        }
    };
    (@type $ty:ident { $($variant:ident = $named:literal),* $(,)? }) => {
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

codecs! {
    /// The TypeScript type `.run()` returns each kind of value as, and takes its parameters as. A type
    /// other than the default is exact, or refuses a value it can't hold. A 64-bit integer has no
    /// choice: a bigint is its one exact type.
    Codecs {
        /// Postgres's `numeric` and MySQL's, ClickHouse's and SQL Server's `DECIMAL`. A `number`
        /// refuses a value a double can't hold; a decimal library, named by its package, is that
        /// library's value, from the app's own install.
        decimal: DecimalCodec { String = "string", Number = "number", DecimalJs = "decimal.js", BigNumberJs = "bignumber.js", BigJs = "big.js" },
        uuid: UuidCodec ("a UUID is always a `string` in TypeScript, so it takes no codec"),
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
        /// or infinity.
        decimal: GoDecimal { Pgtype = "github.com/jackc/pgx/v5/pgtype.Numeric", String = "string", Shopspring = "github.com/shopspring/decimal.Decimal" },
        /// The standard library's needs Go 1.27.
        uuid: GoUuid { Google = "github.com/google/uuid.UUID", Std = "uuid.UUID" },
        /// `pgtype.Date` holds Postgres's infinities.
        date: GoDate { Time = "time.Time", Civil = "cloud.google.com/go/civil.Date", Pgtype = "github.com/jackc/pgx/v5/pgtype.Date" },
        /// A time of day with no zone: `pgtype.Time` on pgx, else a `string` of its text. MySQL's `TIME`
        /// is a duration.
        time: GoTime { Pgtype = "github.com/jackc/pgx/v5/pgtype.Time", String = "string", Civil = "cloud.google.com/go/civil.Time" },
        datetime: GoDateTime { Time = "time.Time", Civil = "cloud.google.com/go/civil.DateTime", Pgtype = "github.com/jackc/pgx/v5/pgtype.Timestamp" },
        instant: GoInstant { Time = "time.Time", Pgtype = "github.com/jackc/pgx/v5/pgtype.Timestamptz" },
        zoned_datetime: GoZonedDateTime ("a date and time with its offset is always a `time.Time` in Go, so it takes no codec"),
        /// Postgres's `interval`, and MySQL's `TIME`, which is a `time.Duration` already. An interval of
        /// months or days has no fixed length, so a `time.Duration` refuses it.
        duration: GoDuration { Pgtype = "github.com/jackc/pgx/v5/pgtype.Interval", Time = "time.Duration" },
        bytes: GoBytes ("binary data is always a `[]byte` in Go, so it takes no codec"),
        set: GoSet ("a SET is always a slice of its labels in Go, so it takes no codec"),
        vector: GoVector ("a vector is always a `[]float32` in Go, so it takes no codec"),
        geometry: GoGeometry ("a geometry has no Go type yet: cast it to text in the statement"),
        /// Postgres's `inet`. A `netip.Addr` refuses an address with a network's prefix length. A
        /// `cidr`, always a network, is a `netip.Prefix` either way.
        inet: GoInet { Prefix = "net/netip.Prefix", Addr = "net/netip.Addr" },
    }
}

codecs! {
    /// The crate whose types the Rust macros and generated modules use for each kind of value that more
    /// than one crate can hold. A kind left out takes the crate `reylo`'s Cargo features turn on, in
    /// their order where several are. A value here never turns a feature on: Cargo decides what is
    /// built, and Cargo merges the features of every crate in a build, so where another member of the
    /// workspace turns on a second crate, this says which one these queries use.
    RustCodecs {
        decimal: RustDecimal { RustDecimal = "rust_decimal", BigDecimal = "bigdecimal" },
        uuid: RustUuid ("a UUID is always a `uuid::Uuid` in Rust, so it takes no codec"),
        date: RustDate ("Rust takes one library for every date and time: name it as `dates`"),
        time: RustTime ("Rust takes one library for every date and time: name it as `dates`"),
        datetime: RustDateTime ("Rust takes one library for every date and time: name it as `dates`"),
        instant: RustInstant ("Rust takes one library for every date and time: name it as `dates`"),
        zoned_datetime: RustZonedDateTime ("Rust takes one library for every date and time: name it as `dates`"),
        duration: RustDuration ("Rust takes one library for every date and time: name it as `dates`"),
        bytes: RustBytes ("binary data is always a `Vec<u8>` in Rust, so it takes no codec"),
        set: RustSet ("a SET is always a `String` in Rust, so it takes no codec"),
        vector: RustVector ("a vector takes no codec in Rust: `reylo`'s `pgvector` feature picks its type"),
        geometry: RustGeometry ("a geometry is always its bytes in Rust, a `Vec<u8>`, so it takes no codec"),
        /// Postgres's `inet` and `cidr`.
        inet: RustInet { IpNetwork = "ipnetwork", IpNet = "ipnet" },
        ; also {
            /// Dates, times and instants, and the arrays and ranges of them; and with jiff, durations.
            dates: RustDates { Jiff = "jiff", Chrono = "chrono", Time = "time" },
        }
    }
}
