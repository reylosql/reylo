//! The project file, `.reylo.yaml`: the settings the content mapper reads, parsed once here so
//! every host reads the same YAML the same way. A host that serves the project's queries itself
//! reads the file too: the top-level `env`, `url`, its connection, which the importer never reads,
//! and its own settings, the `api` section, which it parses itself.
//!
//! A host finds the file (beside the project's `package.json`), reads it and hands over its text
//! with the variables of the environment and of the `.env` files it names ([`read`]); what else the
//! file names outside itself (the database, a `$(command)`) is the host's to resolve. Each `${VAR}`
//! is substituted in the value YAML reads it in, and takes that key's type, so that a value read from
//! the environment can be a boolean or a list as well as text. There is no dialect key: the URL's
//! scheme names the dialect.
//! A key the library does not know is an error, so a typo does not pass for a default; the `api`
//! and `rest` sections, which the importer does not read, are accepted as they are, and a top-level
//! `$schema` (the JSON Schema an editor validates the file against) is ignored.

use crate::substitute;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashMap};

/// The built-in generators, each the command `reylo generate:<name>`, which a `generators:` entry runs
/// when its command is `[reylo, generate:<name>, ...]`.
pub const BUILTIN_GENERATORS: &[&str] = &["typescript", "rust-sqlx", "blood"];

pub type Project = ProjectSettings<Migrate>;

// The file also carries settings only the migration CLI consumes. Keep them off the
// public Migrate literal, without a second parse or a second list of project keys.
#[doc(hidden)]
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSettings<M: Default + PartialEq> {
    /// The published schema an editor validates the file against; no host reads it.
    #[serde(rename = "$schema", default, skip_serializing)]
    pub schema: Option<yaml_serde::Value>,
    /// The connection a host that serves the queries runs them through, usually `${DATABASE_URL}`.
    /// Parsed for that host: the importer's type check never connects through it, and tells a file
    /// that sets it without `direct_url` so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The dev database the importer's type check reads, `${DATABASE_URL}` when absent: a
    /// connection that bypasses a pooler, since describing a statement through a transaction
    /// pooler can fail. The importer's alone: a host that serves the queries runs them through `url`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct_url: Option<String>,
    /// A server to make the migrations' shadow databases on, where the database's own refuses
    /// `create database`; the database's own server when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow_url: Option<String>,
    /// The `.env` files the importer and every other host read, relative to the project file
    /// (`.env.local`, then `.env`, when absent); the first that sets a variable wins, and the
    /// process environment wins over all of them.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed_from_environment")]
    pub env: Option<Vec<String>>,
    /// Whether a parameter the statement does not type is `unknown` (`true`) rather than an error.
    /// The key was `strict` until 2026-10-20 and `strict_params`, the other way round, until 0.8.0.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub allow_untyped_params: Option<bool>,
    /// Whether a Postgres array column may hold nested arrays (`true`): typed at any depth, and
    /// nothing refused. Off, it is typed with one dimension, and a value of more is refused.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub allow_nested_arrays: Option<bool>,
    /// Whether each statement the importer builds ends with a sqlcommenter comment naming its
    /// `.sql` file (`/*file='queries%2Fget_user.sql'*/`), which a database's monitoring reads as
    /// the statement's tags. On when absent.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub sqlcommenter: Option<bool>,
    /// The directory of the project's own files, beside the project file (`reylo` when absent):
    /// `schema.sql`, the migrations in `migrations/`, the lock `reylo.lock`, and the cache in
    /// `.cache/`, which the type check and the migrations keep there, out of git.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// How the importer represents values in JavaScript and TypeScript.
    #[serde(default, skip_serializing_if = "Js::is_empty")]
    pub js: Js,
    /// How `reylo generate go-pgx` and `go-sql` represent values in Go.
    #[serde(default, skip_serializing_if = "Go::is_empty")]
    pub go: Go,
    /// How the Rust macros and generated modules represent values.
    #[serde(default, skip_serializing_if = "is_default")]
    pub rust: Rust,
    /// How `reylo generate:blood` represents values in Blood.
    #[serde(default, skip_serializing_if = "is_default")]
    pub blood: Blood,
    /// Reylo Migrate's settings.
    #[serde(default, skip_serializing_if = "is_default")]
    pub migrate: M,
    /// Third-party code generators run by `reylo generate`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "deserialize_generators")]
    pub generators: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing)]
    pub rest: Option<yaml_serde::Value>,
    /// The settings of a host that serves the queries, which that host parses.
    #[serde(default, skip_serializing)]
    pub api: Option<yaml_serde::Value>,
    /// Each key whose value names a variable nothing sets, with no fallback, and those variables, by
    /// name. The value keeps the variable as written, and a host refuses the key where it reads it,
    /// so that a key a command never reads needs nothing set. Never read from the file.
    #[serde(default, skip_deserializing, skip_serializing_if = "BTreeMap::is_empty")]
    pub unset: BTreeMap<String, Vec<String>>,
}

/// The keys whose `$(command)`s a host runs (`direct_url` and `migrate.schema`). Their variables
/// are the host's to substitute, in the text around each command once it is cut out, so that no
/// value is read as a command, and a command's own `${VAR}`s are its shell's.
pub const COMMAND_KEYS: &[&str] = &["direct_url", "migrate.schema"];

/// The variables a project file reads: the process environment, which wins, then the env files, the
/// first file to set a variable winning. The `env` key, which names those files, reads the
/// environment alone.
#[derive(Debug, Clone, Copy, Default)]
pub struct Variables<'a> {
    pub environment: Option<&'a HashMap<String, String>>,
    pub files: Option<&'a HashMap<String, String>>,
}

/// The importer's JavaScript settings.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Js {
    #[serde(default, skip_serializing_if = "Codecs::is_empty")]
    pub codecs: Codecs,
    /// Whether TypeScript distinguishes IDs by their primary key. On when absent.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub brand_ids: Option<bool>,
}

impl Js {
    fn is_empty(&self) -> bool {
        self.codecs.is_empty() && self.brand_ids.is_none()
    }
}

/// The Go generators' settings.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Go {
    #[serde(default, skip_serializing_if = "GoCodecs::is_empty")]
    pub codecs: GoCodecs,
}

impl Go {
    fn is_empty(&self) -> bool {
        self.codecs.is_empty()
    }
}

/// The Rust crate's settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rust {
    #[serde(default, skip_serializing_if = "is_default")]
    pub codecs: RustCodecs,
}

// The CLI reads one extra key. Keep the other fields identical and deserialize them
// directly: serde's flatten buffers their values and loses the YAML path and source
// position of a bad variable (including those in migrate.exclude).
macro_rules! migrate_settings {
    ($($field:tt)*) => {
        /// Reylo Migrate's settings.
        #[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        pub struct Migrate {
            $($field)*
        }

        #[derive(Default, PartialEq, Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        struct MigrationFile {
            $($field)*
            #[serde(default, skip_serializing, deserialize_with = "typed")]
            allow: Option<RuleExceptions>,
        }
    };
}

#[derive(PartialEq, Deserialize)]
#[serde(rename_all = "lowercase", expecting = "all or a list of rule names")]
enum RuleExceptions {
    All,
    #[serde(untagged)]
    Names(Vec<String>),
}

migrate_settings! {
    /// The schema the migrations are to reach, as SQL, in place of `schema.sql`: each `${VAR}` in it
    /// replaced as in `direct_url`, and each `$(command)` by what the command prints, so that a
    /// command can write the schema (`$(npx drizzle-kit export)`, `$(cat a.sql b.sql)`). Kept here as
    /// written: the host replaces them, and refuses the key beside a `schema.sql`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    #[serde(default, skip_serializing_if = "Exclude::is_empty")]
    pub exclude: Exclude,
    /// Whether `reylo migrate new` prepends a lock-free `do $$` pre-check before split Postgres
    /// `check` and `set not null` constraints (`not valid`), failing the first migration before
    /// any constraint is dropped or added when existing rows break it. On when absent.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub strict_checks: Option<bool>,
}

fn is_default<M: Default + PartialEq>(value: &M) -> bool {
    value == &M::default()
}

/// Deserializes `generators:` as `name -> argv list`, each command read where it stands, so that an
/// error is placed at it: a list, or a variable that holds one; v0.11's removed `{ command, options }`
/// mapping form is a targeted migration error instead of serde's generic one.
fn deserialize_generators<'de, D>(deserializer: D) -> Result<BTreeMap<String, Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
    struct Generators;
    impl<'de> Visitor<'de> for Generators {
        type Value = BTreeMap<String, Vec<String>>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a map of generators")
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some(name) = map.next_key::<String>()? {
                let command = map.next_value_seed(Command(&name))?;
                out.insert(name, command);
            }
            Ok(out)
        }
    }
    struct Command<'a>(&'a str);
    impl<'de> DeserializeSeed<'de> for Command<'_> {
        type Value = Vec<String>;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Vec<String>, D::Error> {
            d.deserialize_any(self)
        }
    }
    impl<'de> Visitor<'de> for Command<'_> {
        type Value = Vec<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "a command, as a list: `{}: [node, scripts/gen.ts]`", self.0)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Vec<String>, A::Error> {
            Vec::<String>::deserialize(serde::de::value::SeqAccessDeserializer::new(seq))
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Vec<String>, E> {
            if !masked(v) {
                return Err(E::invalid_type(de::Unexpected::Str(v), &self));
            }
            held::<Vec<String>>(v, false).map_err(E::custom)?.ok_or_else(|| E::invalid_type(de::Unexpected::Unit, &self))
        }
        fn visit_map<A: MapAccess<'de>>(self, _: A) -> Result<Vec<String>, A::Error> {
            let name = self.0;
            Err(de::Error::custom(format!("the `{{ command, options }}` form was removed; write the command as a list and pass options as CLI flags, as `{name}: [node, scripts/gen.ts, --out, src/out.ts]`")))
        }
    }
    deserializer.deserialize_any(Generators)
}

/// The objects Reylo Migrate leaves out of every read, as it leaves out a migration tool's history:
/// a list of names for each type of object, since objects of two types may share a name (a table and
/// a function, a schema and a publication). Each name is written as the database stores it, a
/// Postgres one with its schema (`public.orders`, a trigger `public.orders.notify`), and `*` in it
/// stands for any run of characters, `?` for any one. What comes with a table (its indexes, its
/// sequences, its triggers) goes with it, and so does all a schema holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Exclude {
    /// Postgres's schemas.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "typed_list")]
    pub schemas: Vec<String>,
    /// Tables, and views and sequences, which share their names.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "typed_list")]
    pub tables: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "typed_list")]
    pub triggers: Vec<String>,
    /// Functions, each name every overload of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "typed_list")]
    pub functions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "typed_list")]
    pub procedures: Vec<String>,
    /// Postgres's publications.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "typed_list")]
    pub publications: Vec<String>,
    /// Postgres's event triggers.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "typed_list")]
    pub event_triggers: Vec<String>,
    /// MySQL's events.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "typed_list")]
    pub events: Vec<String>,
}

impl Exclude {
    pub fn is_empty(&self) -> bool {
        self.lists().iter().all(|(_, list)| list.is_empty())
    }

    /// Each list, by its key.
    pub fn lists(&self) -> [(&'static str, &[String]); 8] {
        [
            ("schemas", &self.schemas),
            ("tables", &self.tables),
            ("triggers", &self.triggers),
            ("functions", &self.functions),
            ("procedures", &self.procedures),
            ("publications", &self.publications),
            ("event_triggers", &self.event_triggers),
            ("events", &self.events),
        ]
    }
}

/// Each family of values and the TypeScript type `.run()` returns its values as, and takes its
/// parameters as. A family is a kind of the type descriptor format (spec/index.ts), and a family
/// left out keeps its default, the first value of its type here; every other value is exact, or
/// refuses a value it cannot hold. A 64-bit integer has none: a bigint is its one exact type.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Codecs {
    /// An exact decimal: Postgres's `numeric` and MySQL's `DECIMAL`. A `number` refuses
    /// a value a double cannot hold; a decimal library, named by its package, is that library's
    /// value, from the app's own install.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub decimal: Option<DecimalCodec>,
    /// Bytes: Postgres's `bytea`, MySQL's `BINARY`, `VARBINARY` and `BLOB`, and SQLite's
    /// `BLOB`. A `string` is their base64.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub bytes: Option<BytesCodec>,
    /// A date: `date` and MySQL's `DATE`. SQLite has no date type, and enforces no declared
    /// type that names one, so no SQLite column takes this codec, nor `time`'s or `datetime`'s.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub date: Option<DateCodec>,
    /// A time of day with no zone: Postgres's `time`. One that keeps its offset (`timetz`)
    /// keeps its text.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub time: Option<TimeCodec>,
    /// A date and time of day as a wall clock reads, with no zone: Postgres's `timestamp`,
    /// MySQL's `DATETIME` and `TIMESTAMP`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub datetime: Option<DateTimeCodec>,
    /// An instant: Postgres's `timestamptz`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub instant: Option<InstantCodec>,
    /// A date and time of day with its offset: SQL Server's `datetimeoffset`. A
    /// `Temporal.ZonedDateTime` has that offset as its time zone.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub zoned_datetime: Option<ZonedDateTimeCodec>,
    /// A duration: Postgres's `interval`, MySQL's `TIME`. A
    /// `Temporal.Duration` refuses one whose parts differ in sign, which it cannot hold.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub duration: Option<DurationCodec>,
    /// A set of members: MySQL's `SET`, a `Set` by default, or an `Array` of its members.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub set: Option<SetCodec>,
    /// A vector of floats: pgvector's `vector` and `halfvec` and MySQL's `VECTOR`, an array of
    /// numbers by default, or a `TypedArray`: a `Float32Array`, and for a `halfvec` a
    /// `Float16Array`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub vector: Option<VectorCodec>,
    /// A geometry: PostGIS's `geometry` and `geography`, and MySQL's `GEOMETRY`.
    /// `GeoJSON` is a GeoJSON geometry, with its SRID as an `srid` member.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub geometry: Option<GeometryCodec>,
    /// A network address: Postgres's `inet` and `cidr`, and ClickHouse's `IPv4` and `IPv6`, its
    /// text by default. `ip-address` is that library's
    /// `Address4` or `Address6`, from the app's own install.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub inet: Option<InetCodec>,
}

impl Codecs {
    fn is_empty(&self) -> bool {
        *self == Codecs::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum DecimalCodec {
    #[serde(rename = "string")]
    String,
    #[serde(rename = "number")]
    Number,
    #[serde(rename = "decimal.js")]
    DecimalJs,
    #[serde(rename = "bignumber.js")]
    BigNumberJs,
    #[serde(rename = "big.js")]
    BigJs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum BytesCodec {
    Uint8Array,
    #[serde(rename = "string")]
    String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum DateCodec {
    #[serde(rename = "string")]
    String,
    #[serde(rename = "Temporal.PlainDate")]
    Temporal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum TimeCodec {
    #[serde(rename = "string")]
    String,
    #[serde(rename = "Temporal.PlainTime")]
    Temporal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum DateTimeCodec {
    #[serde(rename = "string")]
    String,
    #[serde(rename = "Temporal.PlainDateTime")]
    Temporal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum InstantCodec {
    #[serde(rename = "string")]
    String,
    #[serde(rename = "Temporal.Instant")]
    Temporal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum ZonedDateTimeCodec {
    #[serde(rename = "string")]
    String,
    #[serde(rename = "Temporal.ZonedDateTime")]
    Temporal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum DurationCodec {
    #[serde(rename = "string")]
    String,
    #[serde(rename = "Temporal.Duration")]
    Temporal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum SetCodec {
    Set,
    Array,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum VectorCodec {
    Array,
    TypedArray,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum GeometryCodec {
    #[serde(rename = "GeoJSON")]
    GeoJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum InetCodec {
    #[serde(rename = "string")]
    String,
    #[serde(rename = "ip-address")]
    IpAddress,
}

/// The Go type of each family of values, in results and parameters, written as its import path and
/// its name, as `go doc` takes it: `uuid.UUID` is the standard library's, and
/// `github.com/google/uuid.UUID` is Google's. A family left out keeps the first type listed for its
/// database, which holds every value or the most of them; every other type is exact, or refuses a
/// value it can't hold. pgx's own types, `pgtype`'s, are for Postgres alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoCodecs {
    /// `numeric`, `decimal` and SQL Server's `money`: `pgtype.Numeric` on pgx, else a `string` of
    /// the number's exact text. shopspring's has no NaN or infinity.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub decimal: Option<GoDecimal>,
    /// `uuid` and `uniqueidentifier`. The standard library's needs Go 1.27.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub uuid: Option<GoUuid>,
    /// A date. `pgtype.Date` holds Postgres's infinities.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub date: Option<GoDate>,
    /// A time of day with no zone: `pgtype.Time` on pgx, else a `string` of its text. MySQL's `TIME`
    /// is a duration.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub time: Option<GoTime>,
    /// A date and a time of day with no zone.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub datetime: Option<GoDateTime>,
    /// An instant.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub instant: Option<GoInstant>,
    /// Postgres's `interval`, and MySQL's `TIME`, which is a `time.Duration` already. An interval
    /// of months or days has no fixed length, so a `time.Duration` refuses it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub duration: Option<GoDuration>,
    /// Postgres's `inet`. A `netip.Addr` refuses an address with a network's prefix length. A
    /// `cidr`, always a network, is a `netip.Prefix` either way.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub inet: Option<GoInet>,
}

impl GoCodecs {
    fn is_empty(&self) -> bool {
        *self == GoCodecs::default()
    }
}

/// A family's types in the generated language, the default first.
macro_rules! codec_types {
    ($($name:ident { $($variant:ident = $path:literal),* $(,)? })*) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
        pub enum $name {
            $(#[serde(rename = $path)] $variant,)*
        }
    )*};
}

codec_types! {
    GoDecimal { Pgtype = "github.com/jackc/pgx/v5/pgtype.Numeric", String = "string", Shopspring = "github.com/shopspring/decimal.Decimal" }
    GoUuid { Google = "github.com/google/uuid.UUID", Std = "uuid.UUID" }
    GoDate { Time = "time.Time", Civil = "cloud.google.com/go/civil.Date", Pgtype = "github.com/jackc/pgx/v5/pgtype.Date" }
    GoTime { Pgtype = "github.com/jackc/pgx/v5/pgtype.Time", String = "string", Civil = "cloud.google.com/go/civil.Time" }
    GoDateTime { Time = "time.Time", Civil = "cloud.google.com/go/civil.DateTime", Pgtype = "github.com/jackc/pgx/v5/pgtype.Timestamp" }
    GoInstant { Time = "time.Time", Pgtype = "github.com/jackc/pgx/v5/pgtype.Timestamptz" }
    GoDuration { Pgtype = "github.com/jackc/pgx/v5/pgtype.Interval", Time = "time.Duration" }
    GoInet { Prefix = "net/netip.Prefix", Addr = "net/netip.Addr" }
}

/// The crate whose types the Rust macros and generated modules use for each family of values that
/// more than one crate can hold. A family left out takes the crate `reylo`'s Cargo features turn on,
/// in their order where several are. A value here never turns a feature on: Cargo decides what is
/// built, and Cargo merges the features of every crate in a build, so where another member of the
/// workspace turns on a second crate, this says which one these queries use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RustCodecs {
    /// Dates, times and instants, and the arrays and ranges of them; and with jiff, durations.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub dates: Option<RustDates>,
    /// An exact decimal: Postgres's `numeric` and MySQL's `DECIMAL`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub decimal: Option<RustDecimal>,
    /// A network address: Postgres's `inet` and `cidr`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub inet: Option<RustInet>,
}

/// A family's crates, each named as `reylo`'s feature for it is.
macro_rules! rust_codec {
    ($($name:ident { $($variant:ident = $krate:literal),* $(,)? })*) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
        pub enum $name {
            $(#[serde(rename = $krate)] $variant,)*
        }

        impl $name {
            pub fn name(self) -> &'static str {
                match self {
                    $($name::$variant => $krate,)*
                }
            }
        }
    )*};
}

rust_codec! {
    RustDates { Jiff = "jiff", Chrono = "chrono", Time = "time" }
    RustDecimal { RustDecimal = "rust_decimal", BigDecimal = "bigdecimal" }
    RustInet { IpNetwork = "ipnetwork", IpNet = "ipnet" }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Blood {
    #[serde(default, skip_serializing_if = "is_default")]
    pub codecs: BloodCodecs,
}

/// The Blood type of each family of values, named as Blood names it. `str` is the text the database
/// writes, which holds the values the other type refuses: an infinite date, `24:00:00`, a NaN.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BloodCodecs {
    /// Postgres's `numeric` and `money`. A `decimal.Decimal` refuses a value past 28 digits, a NaN
    /// and an infinity.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub decimal: Option<BloodDecimal>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub date: Option<BloodDate>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub time: Option<BloodTime>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub datetime: Option<BloodDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub instant: Option<BloodInstant>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub uuid: Option<BloodUuid>,
    /// Postgres's `interval`, by default the text it writes: `str`. A `std.time.Duration` refuses
    /// one of months or days, which have no fixed length.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub duration: Option<BloodDuration>,
    /// Postgres's `inet` and `cidr`, by default the text it writes: `str`. A `std.sys.IpAddr`
    /// refuses an address with a network's prefix length; a `cidr`, always a network, is then a
    /// `trie.IpNet`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub inet: Option<BloodInet>,
    /// JSON whose shape Reylo does not know. A known shape is a struct either way.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "typed")]
    pub json: Option<BloodJson>,
}

/// The kinds of value other languages pick a type for and Blood has one for.
const BLOOD_ONE_TYPE: [(&str, &str); 3] = [("bytes", "Vec<u8>"), ("vector", "Vec<f32>"), ("geometry", "str")];

codec_types! {
    BloodDecimal { Typed = "decimal.Decimal", Text = "str" }
    BloodDate { Typed = "std.time.Date", Text = "str" }
    BloodTime { Typed = "std.time.TimeOfDay", Text = "str" }
    BloodDateTime { Typed = "std.time.DateTime", Text = "str" }
    BloodInstant { Typed = "std.time.Timestamp", Text = "str" }
    BloodUuid { Typed = "std.Uuid", Text = "str" }
    BloodDuration { Text = "str", Typed = "std.time.Duration" }
    BloodInet { Text = "str", Typed = "std.sys.IpAddr" }
    BloodJson { Typed = "std.json.Value", Text = "str" }
}

/// Why the file does not parse, at byte offsets in its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigError {
    pub message: String,
    pub start: usize,
    pub end: usize,
    /// Where the file can't be read without a variable nothing sets, the key that needs it and the
    /// variables, which a host words as it words a key it reads ([`Project::unset`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unset: Option<Unset>,
}

/// A key whose value names variables nothing sets, and those variables, by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unset {
    pub key: String,
    pub names: Vec<String>,
}

/// Whether the file holds nothing but blank lines and comments, which is a project with every default.
fn blank(text: &str) -> bool {
    text.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
}

/// The file read with no variable set.
pub fn parse(text: &str) -> Result<Project, ConfigError> {
    read(text, Variables::default())
}

/// The file read with each `${VAR}` ([`crate::substitute`]) substituted once YAML has read the file
/// itself, so that what a variable holds is only ever a value of the key it is in, and takes that
/// key's type: text in a key of text, a boolean, a list or a name where the key takes one. A variable
/// in a key or a comment is left as written, and one in a command key's value is the host's
/// ([`COMMAND_KEYS`]). A value that needs a variable nothing sets, with no fallback, keeps it as
/// written and is named in [`Project::unset`], so that a host refuses it only where it reads the
/// key; a value that isn't text can't keep it so, and the file is refused, naming the variable.
pub fn read(text: &str, variables: Variables) -> Result<Project, ConfigError> {
    read_with_rules(text, variables).map(|(project, _)| project)
}

/// The same read, also keeping the CLI's schema rule exceptions. An empty list
/// checks every rule; `None` disables the checks (`migrate.allow: all`).
#[doc(hidden)]
pub fn read_with_rules(text: &str, variables: Variables) -> Result<(Project, Option<Vec<String>>), ConfigError> {
    if blank(text) {
        return Ok((Project::default(), Some(Vec::new())));
    }
    let (masked, project) = Masked::parse::<ProjectSettings<MigrationFile>>(text, variables)?;
    // The generators as the file writes them, so that a variable set empty refuses only the command that runs it.
    validate_generators(text, &project.generators).map_err(|e| ConfigError { message: masked.written(&e.message), ..e })?;
    let (mut project, allow) = masked.substituted(project, variables)?;
    project.unset.retain(|_, names| !names.is_empty());
    Ok((project, allow))
}

/// The `.env` files the file names under `env`, each `${VAR}` in them read from the environment
/// alone, since the files are what the rest of the file reads its variables from; `None` where it
/// names none. Only `env` is read, so that a variable only a file sets refuses nothing here, and
/// [`read`] says what else is wrong with the file.
pub fn env_files(text: &str, environment: &HashMap<String, String>) -> Result<Option<Vec<String>>, ConfigError> {
    #[derive(Deserialize)]
    struct Env {
        #[serde(default, deserialize_with = "typed_from_environment")]
        env: Option<Vec<String>>,
    }
    if blank(text) {
        return Ok(None);
    }
    let variables = Variables { environment: Some(environment), files: None };
    let (masked, read) = Masked::parse::<Env>(text, variables)?;
    let files = read.env;
    let Some(files) = files else { return Ok(None) };
    let mut read = Vec::with_capacity(files.len());
    for file in files {
        let held = substituted(&file, masked.open, masked.close, &|name| environment.get(name).cloned());
        if !held.unset.is_empty() {
            return Err(unset_error("env", &held.unset, 0, 0));
        }
        read.push(held.text);
    }
    Ok(Some(read))
}

/// The values of the keys that take a database's URL, as the file writes them.
#[doc(hidden)]
pub fn written_urls(text: &str) -> Result<Vec<String>, ConfigError> {
    #[derive(Deserialize)]
    struct Urls {
        url: Option<String>,
        direct_url: Option<String>,
        shadow_url: Option<String>,
    }
    if blank(text) {
        return Ok(Vec::new());
    }
    let (masked, Urls { url, direct_url, shadow_url }) = Masked::parse::<Urls>(text, Variables::default())?;
    Ok([url, direct_url, shadow_url].into_iter().flatten().map(|url| masked.written(&url)).collect())
}

/// The error for a value the file can't be read without, which needs the variables `names`.
fn unset_error(key: &str, names: &[String], start: usize, end: usize) -> ConfigError {
    let named = names.iter().map(|n| format!("${{{n}}}")).collect::<Vec<_>>().join(", ");
    ConfigError { message: format!("\"{key}\" names {named}, which nothing sets"), start, end, unset: Some(Unset { key: key.to_string(), names: names.to_vec() }) }
}

/// A parse's message, without the " at line L column C" it carries: the host places the error itself.
fn message(e: &yaml_serde::Error) -> String {
    let message = e.to_string();
    match message.rfind(" at line ") {
        Some(i) if message[i..].contains(" column ") => message[..i].trim_end().to_string(),
        _ => message,
    }
}

/// The error `message` at the byte offset `start` of the file's text.
fn error(text: &str, start: usize, message: &str) -> ConfigError {
    let start = start.min(text.len());
    let end = text[start..].find(['\n', ':']).map_or(text.len(), |n| start + n);
    // `strict` was renamed `strict_params` on 2026-10-20, and that became `allow_untyped_params`,
    // reading the other way round, in 0.8.0: an old key is unknown like any other, and its error
    // says what to write instead.
    // The `cli` section said which files `reylo generate` analyzed, and went with it in 0.8.0.
    // `js.drivers` named the drivers a query's module held, which holds none now.
    let renamed = |key: &str| format!("unknown field `{key}`: the key is `allow_untyped_params` since 0.8.0, and reads the other way round: write `allow_untyped_params: true` for `{key}: false`, and delete `{key}: true`, the default");
    let message = if message.starts_with("unknown field `strict`,") {
        renamed("strict")
    } else if message.starts_with("unknown field `strict_params`,") {
        renamed("strict_params")
    } else if message.starts_with("unknown field `cli`,") {
        "unknown field `cli`: the section said which files reylo generate analyzed, and went with it in 0.8.0; delete it".to_string()
    } else if message.contains("unknown field `drivers`,") {
        "unknown field `drivers`: a query runs on the adapter its app imports, such as reylo/adapters/pg, so a bundle holds that driver's code alone; delete it".to_string()
    } else if let Some((kind, only)) = BLOOD_ONE_TYPE.iter().find(|(kind, _)| message.contains(&format!("blood.codecs: unknown field `{kind}`,"))) {
        format!("blood.codecs: `{kind}` has one type in Blood, `{only}`, so there is none to pick; delete it")
    } else {
        message.to_string()
    };
    ConfigError { message, start, end, unset: None }
}

/// What a key that isn't text says when its value needs a variable nothing sets; the variables are
/// in [`Reading::unset`].
const UNSET: &str = "\u{0}a variable nothing sets";

/// What a key that isn't text says when a variable's value holds a mark; the marks are in
/// [`Reading::met`].
const MARKED: &str = "\u{0}a value that holds a mark";

/// The variables of a parse under way, which a key that isn't text reads a variable's value with
/// ([`typed`]): a parse can't hand them to a field's deserializer any other way.
struct Reading {
    open: char,
    close: char,
    environment: HashMap<String, String>,
    files: HashMap<String, String>,
    /// The variables a key's value needs that nothing sets, where the parse stopped at one.
    unset: Vec<String>,
    /// The marks a value read from a variable turned out to hold, where the parse stopped at one:
    /// the file is read again with others ([`Masked::parse`]).
    met: Vec<char>,
}

thread_local! {
    static READING: std::cell::RefCell<Option<Reading>> = const { std::cell::RefCell::new(None) };
}

/// Whether `s`, a value the parse read, holds a variable the file writes, in a parse under way.
fn masked(s: &str) -> bool {
    READING.with(|reading| reading.borrow().as_ref().is_some_and(|reading| s.contains(reading.open)))
}

/// `held`, a value the parse read that holds a variable, read as `T`, or `None` where it holds
/// nothing: what a variable that is the whole value holds is read as YAML reads a `T`, and a value
/// that holds a variable beside other text is that text, read as a `T` with no YAML of its own. A
/// value that needs a variable nothing sets, or isn't a `T`, is the error to give.
fn held<T: serde::de::DeserializeOwned>(held: &str, environment_only: bool) -> Result<Option<T>, String> {
    let read = READING.with(|reading| {
        let reading = reading.borrow();
        let reading = reading.as_ref()?;
        let get = |name: &str| reading.environment.get(name).cloned().or_else(|| if environment_only { None } else { reading.files.get(name).cloned() });
        Some((substituted(held, reading.open, reading.close, &get), whole(held, reading.open, reading.close)))
    });
    let Some((read, whole)) = read else { return T::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(held)).map(Some).map_err(|e| e.to_string()) };
    if !read.unset.is_empty() {
        READING.with(|reading| {
            if let Some(reading) = reading.borrow_mut().as_mut() {
                reading.unset = read.unset;
            }
        });
        return Err(UNSET.to_string());
    }
    // A value holds a mark only where a variable's value put it there, once read as YAML for a
    // whole variable, and the braces given back would take it for one: the file is read again with
    // other marks.
    let met = READING.with(|reading| {
        let mut reading = reading.borrow_mut();
        let reading = reading.as_mut()?;
        let marks = [reading.open, reading.close];
        let mut found: Vec<char> = marks.into_iter().filter(|m| read.text.contains(*m)).collect();
        if whole {
            fn strings(value: &yaml_serde::Value, out: &mut dyn FnMut(&str)) {
                use yaml_serde::Value;
                match value {
                    Value::String(s) => out(s),
                    Value::Sequence(items) => items.iter().for_each(|item| strings(item, out)),
                    Value::Mapping(map) => map.iter().for_each(|(k, v)| {
                        strings(k, out);
                        strings(v, out);
                    }),
                    Value::Tagged(tagged) => strings(&tagged.value, out),
                    _ => {}
                }
            }
            if let Ok(value) = yaml_serde::from_str::<yaml_serde::Value>(&read.text) {
                strings(&value, &mut |s| found.extend(marks.into_iter().filter(|m| s.contains(*m))));
            }
        }
        found.sort_unstable();
        found.dedup();
        (!found.is_empty()).then(|| reading.met.extend(found))
    });
    if met.is_some() {
        return Err(MARKED.to_string());
    }
    if whole {
        // A position in what the variable holds is no position in the file.
        return yaml_serde::from_str::<Option<T>>(&read.text).map_err(|e| e.to_string().split(" at line ").next().unwrap_or_default().to_string());
    }
    T::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(&read.text)).map(Some).map_err(|e| e.to_string())
}

/// Where the variable that opens at `at` in `s` ends, its braces masked as `open` and `close`.
fn token_end(s: &str, at: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in s[at..].char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(at + i + c.len_utf8());
            }
        }
    }
    None
}

/// Whether `s` is one variable and nothing else.
fn whole(s: &str, open: char, close: char) -> bool {
    s.strip_prefix('$').is_some_and(|rest| rest.starts_with(open)) && token_end(s, 0, open, close) == Some(s.len())
}

/// `s`, a value the parse read, with each variable the file writes in it, its braces masked as `open`
/// and `close`, replaced by its value: a `${…}` that YAML's escapes wrote, or one a value holds, is
/// text, as is a variable whose braces YAML read apart.
fn substituted(s: &str, open: char, close: char, get: &dyn Fn(&str) -> Option<String>) -> substitute::Substituted {
    let unmask = |t: &str| t.replace(open, "{").replace(close, "}");
    let mut out = substitute::Substituted::default();
    let mut from = 0;
    let mut search = 0;
    while let Some(n) = s[search..].find(open) {
        let at = search + n;
        let start = at.saturating_sub(1);
        let Some(end) = s[..at].ends_with('$').then(|| token_end(s, at, open, close)).flatten() else {
            search = at + open.len_utf8();
            continue;
        };
        out.text.push_str(&unmask(&s[from..start]));
        let token = unmask(&s[start..end]);
        match substitute::vars(&token).as_slice() {
            [var] if var.at == 0 && var.written.len() == token.len() => match substitute::value(var, get) {
                Ok((value, read)) => {
                    out.text.push_str(&value);
                    out.read.extend(read);
                }
                Err(names) => {
                    out.text.push_str(&token);
                    out.unset.extend(names);
                }
            },
            _ => out.text.push_str(&token),
        }
        from = end;
        search = end;
    }
    out.text.push_str(&unmask(&s[from..]));
    out
}

/// A key's value that isn't text, read as its type; where it is text that holds a variable, the
/// variable's value is read as that type ([`held`]).
fn typed<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    d.deserialize_any(Typed::<T> { environment_only: false, of: std::marker::PhantomData })
}

/// [`typed`], with a variable read from the environment alone: the `env` key's.
fn typed_from_environment<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    d.deserialize_any(Typed::<T> { environment_only: true, of: std::marker::PhantomData })
}

/// [`typed`], for a list that is empty when absent, or empty.
fn typed_list<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    Ok(d.deserialize_any(Typed::<T> { environment_only: false, of: std::marker::PhantomData })?.unwrap_or_default())
}

/// Reads a value as `T` from whatever the parse found, so that a variable in it is read in place, and
/// the parse places any error at the value.
struct Typed<T> {
    environment_only: bool,
    of: std::marker::PhantomData<T>,
}

impl<'de, T: serde::de::DeserializeOwned> serde::de::Visitor<'de> for Typed<T> {
    type Value = Option<T>;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a value")
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Option<T>, E> {
        Ok(None)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Option<T>, E> {
        self.visit_unit()
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Option<T>, E> {
        if masked(v) {
            return held::<T>(v, self.environment_only).map_err(E::custom);
        }
        T::deserialize(serde::de::value::StrDeserializer::<E>::new(v)).map(Some)
    }
    fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Option<T>, E> {
        T::deserialize(serde::de::value::BoolDeserializer::<E>::new(v)).map(Some)
    }
    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Option<T>, E> {
        T::deserialize(serde::de::value::I64Deserializer::<E>::new(v)).map(Some)
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Option<T>, E> {
        T::deserialize(serde::de::value::U64Deserializer::<E>::new(v)).map(Some)
    }
    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Option<T>, E> {
        T::deserialize(serde::de::value::F64Deserializer::<E>::new(v)).map(Some)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, seq: A) -> Result<Option<T>, A::Error> {
        T::deserialize(serde::de::value::SeqAccessDeserializer::new(seq)).map(Some)
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, _: A) -> Result<Option<T>, A::Error> {
        Err(serde::de::Error::invalid_type(serde::de::Unexpected::Map, &self))
    }
    fn visit_enum<A: serde::de::EnumAccess<'de>>(self, data: A) -> Result<Option<T>, A::Error> {
        T::deserialize(serde::de::value::EnumAccessDeserializer::new(data)).map(Some)
    }
}

/// The file's text with the braces of each `${VAR}` written as two characters the text doesn't hold,
/// so that YAML reads the file's own structure, a variable's `{` opening nothing in a flow mapping,
/// and every value as text that holds the variable, whose braces [`Masked::unmasked`] gives back.
struct Masked {
    text: String,
    open: char,
    close: char,
    /// Where each masked brace is in `text`, in order.
    braces: Vec<usize>,
}

impl Masked {
    fn new(text: &str, held: &std::collections::HashSet<char>) -> Option<Masked> {
        // The marks are two characters the file never holds: not in its text, and not spelled by
        // one of its escapes (`\uE000`, `\U0000E000`), so that every mark its own values hold is
        // one the masking put there; nor one a variable's value was found to hold (`held`). The
        // Private Use Area holds 6,400 characters; a file and values meeting all but one are none.
        let pua = |c: &char| ('\u{E000}'..='\u{F8FF}').contains(c);
        let mut met: std::collections::HashSet<char> = text.chars().filter(pua).chain(held.iter().copied()).collect();
        for (at, _) in text.match_indices('\\') {
            let after = &text[at + 1..];
            let digits = if after.starts_with('u') { 4 } else if after.starts_with('U') { 8 } else { continue };
            if let Some(c) = after.get(1..1 + digits).and_then(|hex| u32::from_str_radix(hex, 16).ok()).and_then(char::from_u32).filter(pua) {
                met.insert(c);
            }
        }
        let mut free = ('\u{E000}'..='\u{F8FF}').filter(|c| !met.contains(c));
        let (open, close) = (free.next()?, free.next()?);
        fn braces(text: &str, base: usize, out: &mut Vec<(usize, bool)>) {
            for var in substitute::file_vars(text) {
                out.push((base + var.at + 1, true));
                out.push((base + var.at + var.written.len() - 1, false));
                if let Some(fallback) = var.fallback {
                    braces(fallback, base + (fallback.as_ptr() as usize - text.as_ptr() as usize), out);
                }
            }
        }
        let mut found = Vec::new();
        braces(text, 0, &mut found);
        found.sort_unstable();
        let mut out = String::with_capacity(text.len() + 4 * found.len());
        let mut at = Vec::with_capacity(found.len());
        let mut from = 0;
        for (brace, opens) in found {
            out.push_str(&text[from..brace]);
            at.push(out.len());
            out.push(if opens { open } else { close });
            from = brace + 1;
        }
        out.push_str(&text[from..]);
        Some(Masked { text: out, open, close, braces: at })
    }

    /// The offset in the file's text of `at` in this one: a brace's own, anywhere inside it.
    fn original(&self, at: usize) -> usize {
        let width = self.open.len_utf8();
        let mut shift = 0;
        for &brace in &self.braces {
            if at <= brace {
                break;
            }
            if at < brace + width {
                return brace - shift;
            }
            shift += width - 1;
        }
        at - shift
    }

    /// `s` with its braces given back, read from this text.
    fn unmasked(&self, s: &str) -> String {
        s.replace(self.open, "{").replace(self.close, "}")
    }

    /// `s`, a message the parse wrote of this text, with its braces given back, written plainly or
    /// escaped as a string's `{:?}` writes them.
    fn written(&self, s: &str) -> String {
        let escaped = |c: char| format!("\\u{{{:x}}}", c as u32);
        self.unmasked(&s.replace(&escaped(self.open), "{").replace(&escaped(self.close), "}"))
    }

    /// The file masked and parsed as `T`, a key that isn't text reading a variable with `variables`,
    /// and read again with other marks wherever a variable's value turns out to hold one.
    fn parse<T: serde::de::DeserializeOwned>(text: &str, variables: Variables) -> Result<(Masked, T), ConfigError> {
        let mut held = std::collections::HashSet::new();
        loop {
            let Some(masked) = Masked::new(text, &held) else {
                return Err(ConfigError { message: "the file and the values its variables hold use every character of Unicode's Private Use Area, two of which Reylo marks a variable with".to_string(), start: 0, end: 0, unset: None });
            };
            match masked.parse_once(text, variables) {
                Ok(read) => return Ok((masked, read)),
                Err(Ok(error)) => return Err(error),
                // Each mark found is one `held` didn't have, so this ends.
                Err(Err(met)) => held.extend(met),
            }
        }
    }

    /// The file parsed as `T` with these marks, or the marks a variable's value turned out to hold.
    fn parse_once<T: serde::de::DeserializeOwned>(&self, text: &str, variables: Variables) -> Result<T, Result<ConfigError, Vec<char>>> {
        struct Done;
        impl Drop for Done {
            fn drop(&mut self) {
                READING.with(|reading| reading.borrow_mut().take());
            }
        }
        READING.with(|reading| {
            *reading.borrow_mut() = Some(Reading { open: self.open, close: self.close, environment: variables.environment.cloned().unwrap_or_default(), files: variables.files.cloned().unwrap_or_default(), unset: Vec::new(), met: Vec::new() })
        });
        let _done = Done;
        let read = yaml_serde::from_str::<T>(&self.text);
        let met = READING.with(|reading| reading.borrow_mut().as_mut().map(|reading| std::mem::take(&mut reading.met))).unwrap_or_default();
        if !met.is_empty() {
            return Err(Err(met));
        }
        read.map_err(|e| {
            let start = self.original(e.location().map_or(0, |l| l.index()));
            let message = message(&e);
            let unset = READING.with(|reading| reading.borrow_mut().as_mut().map(|reading| std::mem::take(&mut reading.unset))).unwrap_or_default();
            Ok(match message.strip_suffix(UNSET).and_then(|key| key.strip_suffix(": ")) {
                Some(key) if !unset.is_empty() => {
                    let end = text[start.min(text.len())..].find(['\n']).map_or(text.len(), |n| start + n);
                    unset_error(key, &unset, start, end)
                }
                _ => error(text, start, &self.written(&message)),
            })
        })
    }

    /// The project with each variable left in its text substituted, in each string of the library's
    /// keys, through their serialized form, so that a key added later is read too, and of the sections
    /// only other hosts read: the environment's, then the files', and for `env` the environment's
    /// alone; a command key's left as written for its host. The keys of a mapping are given back as
    /// written.
    fn substituted(&self, project: ProjectSettings<MigrationFile>, variables: Variables) -> Result<(Project, Option<Vec<String>>), ConfigError> {
        fn walk(value: &mut yaml_serde::Value, key: &str, text: &mut dyn FnMut(&str, &str) -> String, name: &dyn Fn(&str) -> String) {
            use yaml_serde::Value;
            match value {
                Value::String(s) => *s = text(key, s),
                Value::Sequence(items) => items.iter_mut().for_each(|item| walk(item, key, text, name)),
                Value::Mapping(map) => {
                    for (k, mut v) in std::mem::take(map) {
                        let k = match k {
                            Value::String(s) => Value::String(name(&s)),
                            other => other,
                        };
                        let child = match &k {
                            Value::String(s) if key.is_empty() => s.clone(),
                            Value::String(s) => format!("{key}.{s}"),
                            _ => key.to_string(),
                        };
                        walk(&mut v, &child, text, name);
                        map.insert(k, v);
                    }
                }
                Value::Tagged(tagged) => walk(&mut tagged.value, key, text, name),
                _ => {}
            }
        }
        let environment = |name: &str| variables.environment.and_then(|e| e.get(name).cloned());
        let everywhere = |name: &str| environment(name).or_else(|| variables.files.and_then(|f| f.get(name).cloned()));
        let mut unset: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut text = |key: &str, s: &str| {
            if COMMAND_KEYS.contains(&key) {
                return self.unmasked(s);
            }
            let read = substituted(s, self.open, self.close, if key == "env" { &environment } else { &everywhere });
            let names = unset.entry(key.to_string()).or_default();
            for name in read.unset {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            read.text
        };
        let name = |s: &str| self.unmasked(s);
        let [mut schema, mut rest, mut api] = [project.schema.clone(), project.rest.clone(), project.api.clone()];
        for (key, value) in [("$schema", &mut schema), ("rest", &mut rest), ("api", &mut api)] {
            if let Some(value) = value {
                walk(value, key, &mut text, &name);
            }
        }
        let mut project = project;
        let allow = match project.migrate.allow.take() {
            None => Some(Vec::new()),
            Some(RuleExceptions::All) => None,
            Some(RuleExceptions::Names(rules)) => Some(rules.iter().map(|rule| text("migrate.allow", rule)).collect()),
        };
        let mut value = yaml_serde::to_value(&project).expect("the project serializes");
        walk(&mut value, "", &mut text, &name);
        let own: Project = yaml_serde::from_value(value).map_err(|e| ConfigError { message: message(&e), start: 0, end: 0, unset: None })?;
        Ok((Project { schema, rest, api, unset, ..own }, allow))
    }
}

/// Checks each entry under `generators:`: a non-empty name and a non-empty command list whose program
/// (`command[0]`) is non-empty. Whether a `reylo` command names a built-in generator is checked when
/// that generator runs, so an entry a later version adds leaves every other command reading the file.
fn validate_generators(text: &str, generators: &BTreeMap<String, Vec<String>>) -> Result<(), ConfigError> {
    let section = text.find("generators:").unwrap_or(0);
    let locate = |needle: &str| -> (usize, usize) {
        let start = text[section..].find(needle).map_or(section, |rel| section + rel);
        let end = (start + needle.len()).min(text.len());
        (start, end)
    };
    for (name, cmd) in generators {
        if name.trim().is_empty() || name.starts_with('-') {
            let (start, end) = (section, (section + "generators:".len()).min(text.len()));
            return Err(ConfigError { message: format!("invalid generator name `{name}`: a generator name must be non-empty and cannot start with `-`"), start, end, unset: None });
        }
        if cmd.is_empty() || cmd[0].trim().is_empty() {
            let (start, end) = locate(name);
            return Err(ConfigError { message: format!("generator `{name}` must specify a non-empty command list"), start, end, unset: None });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_library_keys_and_leaves_the_later_sections_alone() {
        let p = parse("url: ${DATABASE_URL}\ndirect_url: ${DIRECT_URL}\nenv: [.env]\nallow_untyped_params: true\nallow_nested_arrays: true\nsqlcommenter: false\napi:\n  routes: api\nrest:\n  anything: { x: 1 }\n").unwrap();
        assert_eq!(p.url.as_deref(), Some("${DATABASE_URL}"));
        assert_eq!(p.direct_url.as_deref(), Some("${DIRECT_URL}"));
        assert_eq!(p.env, Some(vec![".env".to_string()]));
        assert_eq!(p.allow_untyped_params, Some(true));
        assert_eq!(p.allow_nested_arrays, Some(true));
        assert_eq!(p.sqlcommenter, Some(false));
        assert!(p.api.is_some() && p.rest.is_some());
        // What a host reads back: the later sections are not its business.
        // `url` names a variable nothing sets here, and a host that reads it says so; `direct_url`'s are its host's.
        assert_eq!(serde_json::to_value(&p).unwrap(), serde_json::json!({ "url": "${DATABASE_URL}", "direct_url": "${DIRECT_URL}", "env": [".env"], "allow_untyped_params": true, "allow_nested_arrays": true, "sqlcommenter": false, "unset": { "url": ["DATABASE_URL"] } }));
        assert_eq!(parse("").unwrap(), Project::default());
        assert_eq!(parse("# nothing yet\n").unwrap(), Project::default());
    }

    #[test]
    fn a_merge_key_is_an_ordinary_key_not_a_source_of_settings() {
        let e = parse("<<: {dir: db}\n").unwrap_err();
        assert!(e.message.starts_with("unknown field `<<`"), "{}", e.message);
        assert_eq!((e.start, e.end), (0, 2));
        let p = parse("api: {<<: {dir: db}}\n").unwrap();
        assert_eq!(p.api.unwrap()["<<"]["dir"].as_str(), Some("db"));
    }

    #[test]
    fn reads_the_migrations_keys() {
        let p = parse("dir: db\nshadow_url: ${SHADOW_URL}\n").unwrap();
        assert_eq!(serde_json::to_value(&p).unwrap(), serde_json::json!({ "dir": "db", "shadow_url": "${SHADOW_URL}", "unset": { "shadow_url": ["SHADOW_URL"] } }));
        assert_eq!(p.migrate.strict_checks, None);
        let off = parse("migrate:\n  strict_checks: false\n").unwrap();
        assert_eq!(off.migrate.strict_checks, Some(false));
        assert_eq!(serde_json::to_value(&off).unwrap(), serde_json::json!({ "migrate": { "strict_checks": false } }));
        let on = parse("migrate:\n  strict_checks: true\n").unwrap();
        assert_eq!(on.migrate.strict_checks, Some(true));
        assert!(parse("migrate:\n  strict_checks: always\n").is_err());
        let (_, rules) = read_with_rules("migrate:\n  allow: [missing-primary-key, int-key]\n", Variables::default()).unwrap();
        assert_eq!(rules.unwrap(), ["missing-primary-key", "int-key"]);
        let (project, rules) = read_with_rules("migrate:\n  allow: [${RULE:-int-key}]\n  strict_checks: true\n", Variables::default()).unwrap();
        assert_eq!(rules.unwrap(), ["int-key"]);
        assert_eq!(project.migrate, Migrate { schema: None, exclude: Exclude::default(), strict_checks: Some(true) });
        assert!(parse("migrate:\n  allow: true\n").is_err());
        assert!(parse("migrate: { allow: any }").is_err());
        for text in ["", "migrate: {}", "migrate: { allow: [] }"] {
            assert_eq!(read_with_rules(text, Variables::default()).unwrap().1, Some(vec![]));
        }
        for text in ["migrate: { allow: all }", "migrate:\n  allow: ${RULES:-all}\n"] {
            assert_eq!(read_with_rules(text, Variables::default()).unwrap().1, None);
        }
        assert!(parse("migrate:\n  lock: true\n").is_err(), "the lock is always kept, and needs no setting");
        assert_eq!(parse("shadow_url: null\n").unwrap().shadow_url, None, "null is the default the docs show");
    }

    #[test]
    fn reads_what_the_migrations_leave_out() {
        let p = parse("migrate:\n  exclude:\n    schemas: [hdb_catalog]\n    tables: [public.flow_*]\n    triggers: [public.orders.notify_*]\n").unwrap();
        assert_eq!(p.migrate.exclude.schemas, ["hdb_catalog"]);
        assert_eq!(p.migrate.exclude.tables, ["public.flow_*"]);
        assert_eq!(p.migrate.exclude.triggers, ["public.orders.notify_*"]);
        assert!(p.migrate.exclude.functions.is_empty());
        // A type of object with no list of its own is an error, so a typo does not pass for one.
        assert!(parse("migrate:\n  exclude:\n    views: [v]\n").is_err());
        assert!(parse("migrate:\n  exclude: [public.x]\n").is_err(), "a list per type, never one list");
    }

    #[test]
    fn reads_the_schema_as_written() {
        let p = parse("migrate:\n  schema: $(npx drizzle-kit export)\n").unwrap();
        assert_eq!(p.migrate.schema.as_deref(), Some("$(npx drizzle-kit export)"));
        let p = parse("migrate:\n  schema: |\n    create table t (id int);\n    $(cat gen.sql)\n").unwrap();
        assert_eq!(p.migrate.schema.as_deref(), Some("create table t (id int);\n$(cat gen.sql)\n"));
        assert_eq!(serde_json::to_value(&p).unwrap(), serde_json::json!({ "migrate": { "schema": "create table t (id int);\n$(cat gen.sql)\n" } }));
        assert!(parse("migrate:\n  schema: [a.sql, b.sql]\n").is_err(), "one text, never a list of files");
        // A variable in it is kept as written, as in every key of the library's.
        let p = parse("direct_url: ${DATABASE_URL}\nmigrate:\n  schema: create schema ${SCHEMA};\n").unwrap();
        assert_eq!(p.migrate.schema.as_deref(), Some("create schema ${SCHEMA};"));
    }

    #[test]
    fn a_key_the_library_does_not_know_is_an_error_at_its_place() {
        let text = "url: postgres://x/db\ndialect: sqlite\n";
        let e = parse(text).unwrap_err();
        assert!(e.message.starts_with("unknown field `dialect`"), "{}", e.message);
        assert_eq!(&text[e.start..e.end], "dialect");
        // The types section was removed on 2026-10-20: it is a key like any other the library
        // does not know (the loader refuses it before the engine reads the file, with its own
        // message).
        let text = "url: postgres://x/db\ntypes:\n  dates: temporal\n";
        let e = parse(text).unwrap_err();
        assert!(e.message.starts_with("unknown field `types`"), "{}", e.message);
        assert_eq!(&text[e.start..e.end], "types");
        let text = "cli:\n  include: [\"src/**/*.sql\"]\n";
        let e = parse(text).unwrap_err();
        assert_eq!(e.message, "unknown field `cli`: the section said which files reylo generate analyzed, and went with it in 0.8.0; delete it");
        assert_eq!(&text[e.start..e.end], "cli");
        let e = parse("allow_untyped_params: sometimes\n").unwrap_err();
        assert!(e.message.contains("invalid type"), "{}", e.message);
        // The old names have no alias: each is unknown, and its error says what to write instead.
        let e = parse("strict_params: false\n").unwrap_err();
        assert_eq!(e.message, "unknown field `strict_params`: the key is `allow_untyped_params` since 0.8.0, and reads the other way round: write `allow_untyped_params: true` for `strict_params: false`, and delete `strict_params: true`, the default");
        let text = "url: postgres://x/db\nstrict: true\n";
        let e = parse(text).unwrap_err();
        assert_eq!(e.message, "unknown field `strict`: the key is `allow_untyped_params` since 0.8.0, and reads the other way round: write `allow_untyped_params: true` for `strict: false`, and delete `strict: true`, the default");
        assert_eq!(&text[e.start..e.end], "strict");
    }

    #[test]
    fn js_brand_ids_is_a_boolean_and_survives_on_its_own() {
        for enabled in [true, false] {
            let parsed = parse(&format!("js:\n  brand_ids: {enabled}\n")).unwrap();
            assert_eq!(serde_json::to_value(parsed).unwrap(), serde_json::json!({ "js": { "brand_ids": enabled } }));
        }
        assert!(parse("js:\n  brand_ids: 'false'\n").is_err());
        let e = parse("js:\n  brand_ids: ${BRAND_IDS}\n").unwrap_err();
        assert_eq!(e.unset.unwrap().key, "js.brand_ids");
    }

    #[test]
    fn js_codecs_name_a_typescript_type_per_family() {
        let text = "js:\n  codecs:\n    decimal: number\n    bytes: string\n    date: Temporal.PlainDate\n    time: Temporal.PlainTime\n    datetime: Temporal.PlainDateTime\n    instant: Temporal.Instant\n    duration: Temporal.Duration\n    set: Array\n";
        let p = parse(text).unwrap();
        assert_eq!(p.js.codecs.instant, Some(InstantCodec::Temporal));
        assert_eq!(p.js.codecs.set, Some(SetCodec::Array));
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            serde_json::json!({ "js": { "codecs": { "decimal": "number", "bytes": "string", "date": "Temporal.PlainDate", "time": "Temporal.PlainTime", "datetime": "Temporal.PlainDateTime", "instant": "Temporal.Instant", "duration": "Temporal.Duration", "set": "Array" } } })
        );
        // A default spelled out is a setting like any other; an empty section reads back as none.
        assert_eq!(serde_json::to_value(parse("js:\n  codecs:\n    set: Set\n    bytes: Uint8Array\n").unwrap()).unwrap(), serde_json::json!({ "js": { "codecs": { "set": "Set", "bytes": "Uint8Array" } } }));
        let blood = parse("blood:\n  codecs:\n    decimal: decimal.Decimal\n    instant: str\n").unwrap();
        assert_eq!(serde_json::to_value(&blood).unwrap(), serde_json::json!({ "blood": { "codecs": { "decimal": "decimal.Decimal", "instant": "str" } } }));
        for refused in ["blood:\n  codecs:\n    decimal: f64\n", "blood:\n  codecs:\n    bytes: str\n", "blood:\n  codec: {}\n"] {
            assert!(parse(refused).is_err(), "{refused}");
        }
        assert_eq!(parse("blood:\n  codecs:\n    bytes: str\n").unwrap_err().message, "blood.codecs: `bytes` has one type in Blood, `Vec<u8>`, so there is none to pick; delete it");
        assert_eq!(serde_json::to_value(parse("js:\n  codecs: {}\n").unwrap()).unwrap(), serde_json::json!({}));
        // The drivers a query's module held were named there once.
        assert_eq!(parse("js:\n  drivers: [d1, node:sqlite]\n").unwrap_err().message, "unknown field `drivers`: a query runs on the adapter its app imports, such as reylo/adapters/pg, so a bundle holds that driver's code alone; delete it");
        // A family or a type the section does not know is an error that names what it takes.
        // A decimal library is named by its package.
        for (library, codec) in [("decimal.js", DecimalCodec::DecimalJs), ("bignumber.js", DecimalCodec::BigNumberJs), ("big.js", DecimalCodec::BigJs)] {
            let p = parse(&format!("js:\n  codecs:\n    decimal: {library}\n")).unwrap();
            assert_eq!(p.js.codecs.decimal, Some(codec));
            assert_eq!(serde_json::to_value(&p).unwrap(), serde_json::json!({ "js": { "codecs": { "decimal": library } } }));
        }
        // A vector's typed array, a geometry's GeoJSON and a network address's library.
        let p = parse("js:\n  codecs:\n    vector: TypedArray\n    geometry: GeoJSON\n    inet: ip-address\n").unwrap();
        assert_eq!((p.js.codecs.vector, p.js.codecs.geometry, p.js.codecs.inet), (Some(VectorCodec::TypedArray), Some(GeometryCodec::GeoJson), Some(InetCodec::IpAddress)));
        assert_eq!(serde_json::to_value(&p).unwrap(), serde_json::json!({ "js": { "codecs": { "vector": "TypedArray", "geometry": "GeoJSON", "inet": "ip-address" } } }));
        // Every family names its default too, but a geometry, whose default is its database's own encoding.
        let p = parse("js:\n  codecs:\n    vector: Array\n    inet: string\n    zoned_datetime: Temporal.ZonedDateTime\n").unwrap();
        assert_eq!((p.js.codecs.vector, p.js.codecs.inet, p.js.codecs.zoned_datetime), (Some(VectorCodec::Array), Some(InetCodec::String), Some(ZonedDateTimeCodec::Temporal)));
        let e = parse("js:\n  codecs:\n    vector: Float32Array\n").unwrap_err();
        assert!(e.message.contains("unknown variant `Float32Array`, expected `Array` or `TypedArray`"), "{}", e.message);
        let e = parse("js:\n  codecs:\n    decimal: Decimal\n").unwrap_err();
        assert!(e.message.contains("unknown variant `Decimal`, expected one of `string`, `number`, `decimal.js`, `bignumber.js`, `big.js`"), "{}", e.message);
        let e = parse("js:\n  codecs:\n    instant: Date\n").unwrap_err();
        assert!(e.message.contains("unknown variant `Date`, expected `string` or `Temporal.Instant`"), "{}", e.message);
        let e = parse("js:\n  codecs:\n    decimal: number\n    interval: Temporal.Duration\n").unwrap_err();
        assert!(e.message.contains("unknown field `interval`"), "{}", e.message);
        // A 64-bit integer is always a bigint.
        let e = parse("js:\n  codecs:\n    int64: string\n").unwrap_err();
        assert!(e.message.contains("unknown field `int64`"), "{}", e.message);
        let e = parse("js:\n  codecs:\n    local_datetime: Temporal.PlainDateTime\n").unwrap_err();
        assert!(e.message.contains("unknown field `local_datetime`"), "{}", e.message);
        let e = parse("js:\n  decode: {}\n").unwrap_err();
        assert!(e.message.contains("unknown field `decode`, expected `codecs` or `brand_ids`"), "{}", e.message);
    }

    #[test]
    fn go_codecs_name_a_go_type_per_family() {
        let text = "go:\n  codecs:\n    decimal: github.com/shopspring/decimal.Decimal\n    uuid: uuid.UUID\n    duration: time.Duration\n    inet: net/netip.Addr\n";
        assert_eq!(
            serde_json::to_value(parse(text).unwrap()).unwrap(),
            serde_json::json!({ "go": { "codecs": { "decimal": "github.com/shopspring/decimal.Decimal", "uuid": "uuid.UUID", "duration": "time.Duration", "inet": "net/netip.Addr" } } })
        );
        assert_eq!(serde_json::to_value(parse("go:\n  codecs: {}\n").unwrap()).unwrap(), serde_json::json!({}));
        // A type is one of a family's own: no other import path, and no short name, which two packages share.
        for (family, refused) in [("decimal", "decimal.Decimal"), ("decimal", "float64"), ("uuid", "example.com/ids.ID"), ("date", "string"), ("inet", "netip.Addr")] {
            let e = parse(&format!("go:\n  codecs:\n    {family}: {refused}\n")).unwrap_err();
            assert!(e.message.contains(&format!("unknown variant `{refused}`, expected ")), "{}", e.message);
        }
        assert!(parse("go:\n  codecs:\n    bytes: string\n").unwrap_err().message.contains("unknown field `bytes`"));
        assert!(parse("go:\n  types: {}\n").unwrap_err().message.contains("unknown field `types`, expected `codecs`"));
    }

    #[test]
    fn rust_codecs_name_a_crate_per_family() {
        let p = parse("rust:\n  codecs:\n    dates: chrono\n    decimal: bigdecimal\n    inet: ipnet\n").unwrap();
        assert_eq!(p.rust.codecs, RustCodecs { dates: Some(RustDates::Chrono), decimal: Some(RustDecimal::BigDecimal), inet: Some(RustInet::IpNet) });
        assert_eq!(serde_json::to_value(&p).unwrap(), serde_json::json!({ "rust": { "codecs": { "dates": "chrono", "decimal": "bigdecimal", "inet": "ipnet" } } }));
        for (text, dates) in [("jiff", RustDates::Jiff), ("chrono", RustDates::Chrono), ("time", RustDates::Time)] {
            assert_eq!(parse(&format!("rust:\n  codecs:\n    dates: {text}\n")).unwrap().rust.codecs.dates, Some(dates));
        }
        assert_eq!(parse("rust:\n  codecs: { decimal: rust_decimal, inet: ipnetwork }\n").unwrap().rust.codecs, RustCodecs { dates: None, decimal: Some(RustDecimal::RustDecimal), inet: Some(RustInet::IpNetwork) });
        assert_eq!(serde_json::to_value(parse("rust:\n  codecs: {}\n").unwrap()).unwrap(), serde_json::json!({}));
        // No path to a type of the project's own, and no family of another language's.
        for (text, says) in [
            ("dates: crate::Day", "unknown variant `crate::Day`, expected one of `jiff`, `chrono`, `time`"),
            ("decimal: rust_decimal::Decimal", "unknown variant `rust_decimal::Decimal`, expected `rust_decimal` or `bigdecimal`"),
            ("uuid: crate::Key", "unknown field `uuid`, expected one of `dates`, `decimal`, `inet`"),
            ("instant: jiff", "unknown field `instant`"),
        ] {
            let e = parse(&format!("rust:\n  codecs:\n    {text}\n")).unwrap_err();
            assert!(e.message.contains(says), "{}", e.message);
        }
        let read = |text: &str, set: &[(&str, &str)]| {
            let set: HashMap<String, String> = set.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            read(text, Variables { environment: Some(&set), files: None })
        };
        let text = "rust:\n  codecs:\n    dates: ${DATES}\n";
        assert_eq!(read(text, &[("DATES", "time")]).unwrap().rust.codecs.dates, Some(RustDates::Time));
        assert_eq!(read(text, &[]).unwrap_err().unset.unwrap().key, "rust.codecs.dates");
    }

    #[test]
    fn a_framework_project_file_reads_with_its_schema_and_api_section() {
        let text = "$schema: https://example.test/reylo.schema.json\nurl: ${DATABASE_URL}\nenv: [.env.local, .env]\napi:\n  authenticators:\n    clerk:\n      jwt:\n        jwks: ${JWKS_URL}\n  codegen:\n    typescript: { out: web/src/api }\n";
        let p = parse(text).unwrap();
        assert_eq!(p.url.as_deref(), Some("${DATABASE_URL}"));
        assert!(p.schema.is_some() && p.api.is_some());
        // Neither `$schema` nor `api` is the host's to read back.
        assert_eq!(serde_json::to_value(&p).unwrap(), serde_json::json!({ "url": "${DATABASE_URL}", "env": [".env.local", ".env"], "unset": { "url": ["DATABASE_URL"], "api.authenticators.clerk.jwt.jwks": ["JWKS_URL"] } }));
    }

    #[test]
    fn a_placeholder_in_a_flow_mapping_parses_and_reads_back_as_written() {
        let text = "url: ${DATABASE_URL}\ndirect_url: \"${DIRECT_URL}\"\nenv: [${ENV_FILE}, .env]\napi:\n  authenticators:\n    clerk:\n      jwt: { from: { header: Authorization, scheme: Bearer }, jwks: ${JWKS_URL}, issuer: ${ISSUER} }\n";
        let p = parse(text).unwrap();
        assert_eq!(p.url.as_deref(), Some("${DATABASE_URL}"));
        assert_eq!(p.direct_url.as_deref(), Some("${DIRECT_URL}"));
        assert_eq!(p.env, Some(vec!["${ENV_FILE}".to_string(), ".env".to_string()]));
        assert_eq!(p.api.unwrap()["authenticators"]["clerk"]["jwt"]["jwks"].as_str(), Some("${JWKS_URL}"));
        // The offsets of an error still point into the text as written.
        let text = "url: ${DATABASE_URL}\napi: { a: ${X} }\ndialect: x\n";
        let e = parse(text).unwrap_err();
        assert_eq!(&text[e.start..e.end], "dialect");
        // Text that looks like a marker is text.
        assert_eq!(parse("url: $<x>\napi: { a: ${X} }\n").unwrap().url.as_deref(), Some("$<x>"));
    }

    #[test]
    fn reads_and_validates_generators() {
        let text = "generators:\n  zod: [node, scripts/gen-zod.ts, --out, src/zod.ts]\n  py: [uvx, reylo-gen-python, --banner, \"${BANNER}\"]\n";
        let p = parse(text).unwrap();
        assert_eq!(p.generators.len(), 2);
        assert_eq!(p.generators["zod"], ["node", "scripts/gen-zod.ts", "--out", "src/zod.ts"]);
        assert_eq!(p.generators["py"], ["uvx", "reylo-gen-python", "--banner", "${BANNER}"]);
        // A built-in generator runs as an entry's command, under any name, the built-in's own included.
        let p = parse("generators:\n  typescript: [reylo, generate:typescript, src/queries, --out, src/queries.ts]\n  rust: [reylo, generate:rust-sqlx, --out, src/queries.rs]\n").unwrap();
        assert_eq!(p.generators["typescript"][..2], ["reylo", "generate:typescript"]);
        assert_eq!(p.generators["rust"][..2], ["reylo", "generate:rust-sqlx"]);
        // A reylo command that names no built-in is left for `reylo generate` to refuse, so the rest of
        // Reylo still reads the file; an empty command is refused here.
        assert!(parse("generators:\n  ts: [reylo, generate:typescipt, --out, q.ts]\n").is_ok());
        let e = parse("generators:\n  empty: []\n").unwrap_err();
        assert!(e.message.contains("non-empty command"), "{}", e.message);
        // Legacy `{ command, options }` mapping form gives a targeted migration error.
        let e = parse("generators:\n  py:\n    command: [uvx, reylo-gen-python]\n    options:\n      out: app/queries.py\n").unwrap_err();
        assert!(e.message.contains("generators.py") && e.message.contains("removed"), "{}", e.message);
        // Error span points into `generators:`, not an earlier occurrence of the same name.
        let text = "url: postgres://localhost/zod\ngenerators:\n  zod: []\n";
        let e = parse(text).unwrap_err();
        assert!(e.start > text.find("generators:").unwrap(), "span {}..{} should be inside generators", e.start, e.end);
        assert_eq!(&text[e.start..e.end], "zod");
    }

    fn set(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn substitutes_every_key_in_the_text_before_it_parses() {
        let environment = set(&[("STRICT", "false"), ("DIR", "db"), ("DECIMAL", "number"), ("TABLES", "[a, b]"), ("SHADOW", "postgres://s/x"), ("TOKEN", "t0k")]);
        let text = "dir: ${DIR}\nshadow_url: ${SHADOW}\nallow_untyped_params: ${LOOSE:-true}\njs:\n  codecs:\n    decimal: ${DECIMAL}\nmigrate:\n  strict_checks: ${STRICT}\n  exclude:\n    tables: ${TABLES}\n    schemas: [${SCHEMA:-audit}]\ngenerators:\n  py: [uvx, gen, --token, \"${TOKEN}\"]\n";
        let p = read(text, Variables { environment: Some(&environment), files: None }).unwrap();
        assert_eq!((p.dir.as_deref(), p.shadow_url.as_deref()), (Some("db"), Some("postgres://s/x")));
        assert_eq!((p.allow_untyped_params, p.migrate.strict_checks, p.js.codecs.decimal), (Some(true), Some(false), Some(DecimalCodec::Number)));
        assert_eq!(p.migrate.exclude.tables, ["a", "b"]);
        assert_eq!(p.migrate.exclude.schemas, ["audit"]);
        assert_eq!(p.generators["py"], ["uvx", "gen", "--token", "t0k"]);
        assert!(p.unset.is_empty());
        // The environment wins over the files, which set what it doesn't.
        let files = set(&[("STRICT", "true"), ("LOOSE", "false")]);
        let p = read(text, Variables { environment: Some(&environment), files: Some(&files) }).unwrap();
        assert_eq!((p.migrate.strict_checks, p.allow_untyped_params), (Some(false), Some(false)));
    }

    #[test]
    fn a_value_that_needs_a_variable_nothing_sets_is_kept_and_named_for_the_host_that_reads_it() {
        let text = "shadow_url: ${SHADOW_URL}\ndir: db-${STAGE}\nmigrate:\n  exclude:\n    tables: [kept, ${EXTRA}]\ngenerators:\n  py: [uvx, gen, \"${TOKEN:-${API_TOKEN}}\"]\n# direct_url: ${OLD_URL}\n";
        let p = parse(text).unwrap();
        assert_eq!((p.shadow_url.as_deref(), p.dir.as_deref()), (Some("${SHADOW_URL}"), Some("db-${STAGE}")));
        assert_eq!(p.migrate.exclude.tables, ["kept", "${EXTRA}"]);
        assert_eq!(p.generators["py"], ["uvx", "gen", "${TOKEN:-${API_TOKEN}}"]);
        // A variable in a comment is no key's.
        assert_eq!(serde_json::to_value(&p.unset).unwrap(), serde_json::json!({ "shadow_url": ["SHADOW_URL"], "dir": ["STAGE"], "migrate.exclude.tables": ["EXTRA"], "generators.py": ["API_TOKEN"] }));
    }

    #[test]
    fn a_value_that_is_not_text_is_refused_naming_the_variable_it_needs() {
        for (text, key) in [("migrate:\n  strict_checks: ${STRICT}\n", "migrate.strict_checks"), ("js:\n  codecs:\n    decimal: ${DECIMAL}\n", "js.codecs.decimal"), ("migrate:\n  exclude: { tables: ${TABLES} }\n", "migrate.exclude.tables"), ("migrate:\n  allow: ${RULES}\n", "migrate.allow"), ("allow_untyped_params: ${A:-${B}}\n", "allow_untyped_params")] {
            let e = parse(text).unwrap_err();
            assert!(text[e.start..e.end].starts_with("${"), "{text}: {}", &text[e.start..e.end]);
            assert_eq!(e.unset.map(|u| u.key), Some(key.to_string()), "{text}");
        }
        let e = parse("allow_untyped_params: ${A:-${B}}\n").unwrap_err();
        assert_eq!((e.message.as_str(), e.unset.unwrap().names), ("\"allow_untyped_params\" names ${B}, which nothing sets", vec!["B".to_string()]));
        // A value that is set and still isn't a boolean is the parse's own error, at the variable.
        let environment = set(&[("STRICT", "sometimes")]);
        let text = "dir: ${DIR:-db}\nmigrate: { strict_checks: ${STRICT} }\n";
        let e = read(text, Variables { environment: Some(&environment), files: None }).unwrap_err();
        assert!(e.unset.is_none() && e.message.contains("invalid type: string \"sometimes\", expected a boolean"), "{}", e.message);
        assert!(text[e.start..].starts_with("${STRICT}"));
    }

    #[test]
    fn a_command_keys_variables_are_its_hosts() {
        // Its host cuts out each command first, so that a value is never read as one.
        let environment = set(&[("PASS", "a$(touch x)b"), ("HOST", "h")]);
        let text = "direct_url: postgres://u:${PASS}@${HOST}/$(pass show ${ITEM})\nmigrate:\n  schema: $(cat ${FILE})\nshadow_url: postgres://${HOST}/x\n";
        let p = read(text, Variables { environment: Some(&environment), files: None }).unwrap();
        assert_eq!(p.direct_url.as_deref(), Some("postgres://u:${PASS}@${HOST}/$(pass show ${ITEM})"));
        assert_eq!(p.migrate.schema.as_deref(), Some("$(cat ${FILE})"));
        assert_eq!(p.shadow_url.as_deref(), Some("postgres://h/x"));
        assert!(p.unset.is_empty());
    }

    #[test]
    fn a_value_is_text_where_it_stands_and_never_read_for_variables_again() {
        let environment = set(&[("D", "${OTHER} \u{E000}0\u{E000}"), ("LONG", "a-value-longer-than-its-variable")]);
        let at = |text| read(text, Variables { environment: Some(&environment), files: None });
        assert_eq!(at("dir: ${D}\n").unwrap().dir.as_deref(), Some("${OTHER} \u{E000}0\u{E000}"));
        // An error is placed in the file as written.
        let text = "dir: ${LONG}\nurl: ${LONG}\ndialect: x\n";
        let e = at(text).unwrap_err();
        assert_eq!(&text[e.start..e.end], "dialect");
    }

    #[test]
    fn a_variable_is_a_value_of_its_key_and_takes_its_type() {
        let at = |text: &str, pairs: &[(&str, &str)]| read(text, Variables { environment: Some(&set(pairs)), files: None });
        // What a variable holds is never another key, so it can't write one that runs a command, drop one or end its own.
        let p = at("dir: ${REYLO_DIR:-reylo}\nmigrate:\n  exclude: { tables: [audit_*] }\n", &[("REYLO_DIR", "reylo\ndirect_url: $(touch pwned)")]).unwrap();
        assert_eq!((p.dir.as_deref(), p.direct_url.as_deref(), p.migrate.exclude.tables.as_slice()), (Some("reylo\ndirect_url: $(touch pwned)"), None, ["audit_*".to_string()].as_slice()));
        let p = at("generators:\n  py: [uvx, gen, --token, ${TOKEN}]\n", &[("TOKEN", "x]\n  pwn: [sh, -c, touch pwned]\n  z: [y")]).unwrap();
        assert_eq!(p.generators.keys().collect::<Vec<_>>(), ["py"]);
        assert_eq!(p.generators["py"][3], "x]\n  pwn: [sh, -c, touch pwned]\n  z: [y");
        for (text, value) in [
            ("migrate: { strict_checks: ${S:-true}, schema: \"create table t (id int);\" }\n", "true, schema: \"$(touch pwned)\" } #"),
            ("migrate: { strict_checks: ${S:-true}, exclude: { tables: [audit_*] } }\n", "false } #"),
            ("migrate:\n  strict_checks: ${S}\n", "true, schema: \"$(touch pwned)\""),
        ] {
            let e = at(text, &[("S", value)]).unwrap_err();
            assert!(e.message.starts_with("migrate.strict_checks: "), "{text}: {}", e.message);
            assert!(text[e.start..].starts_with("${S"), "{text}");
        }
        let p = at("dir: ${REYLO_DIR}\ndirect_url: postgres://localhost/dev\nmigrate:\n  exclude:\n    tables: [audit_*]\nshadow_url: ${SHADOW_URL}\n", &[("REYLO_DIR", "'db"), ("SHADOW_URL", "postgres://s'")]).unwrap();
        assert_eq!((p.dir.as_deref(), p.direct_url.as_deref(), p.shadow_url.as_deref(), p.migrate.exclude.tables.len()), (Some("'db"), Some("postgres://localhost/dev"), Some("postgres://s'"), 1));
        // A key of text takes the text, as the variable holds it, whatever it looks like.
        let p = at("dir: ${D}\nurl: ${U}\nshadow_url: ${N}\nmigrate:\n  exclude: { schemas: [${S}, \"${Q}\", db-${Q}], functions: [${N}] }\n", &[("D", "0x10"), ("U", "{a: b}"), ("N", ""), ("S", "x, y"), ("Q", "a\\nb\"c 'd # e")]).unwrap();
        assert_eq!((p.dir.as_deref(), p.url.as_deref(), p.shadow_url.as_deref()), (Some("0x10"), Some("{a: b}"), Some("")));
        assert_eq!(p.migrate.exclude.schemas, ["x, y", "a\\nb\"c 'd # e", "db-a\\nb\"c 'd # e"]);
        assert_eq!(p.migrate.exclude.functions, [""]);
        let p = at("url: |-\n  ${Q}\n", &[("Q", "a: b # c")]).unwrap();
        assert_eq!(p.url.as_deref(), Some("a: b # c"));
        // A key that isn't text reads the value as its type, quoted or not: a boolean, a list, a name.
        let p = at("allow_untyped_params: \"${B}\"\nallow_nested_arrays: ${B}\nsqlcommenter: ${E}\nmigrate:\n  exclude: { tables: ${T} }\njs:\n  codecs: { decimal: '${C}' }\n", &[("B", "true"), ("E", ""), ("T", "[a, 'b c', 1.10]"), ("C", "number")]).unwrap();
        assert_eq!((p.allow_untyped_params, p.allow_nested_arrays, p.sqlcommenter, p.js.codecs.decimal), (Some(true), Some(true), None, Some(DecimalCodec::Number)));
        assert_eq!(p.migrate.exclude.tables, ["a", "b c", "1.10"]);
        let e = at("js:\n  codecs:\n    decimal: ${C}\n", &[("C", "Decimal")]).unwrap_err();
        assert!(e.message.starts_with("js.codecs.decimal: unknown variant `Decimal`, expected one of"), "{}", e.message);
        // What the file writes itself is read as it was, numbers in their own spelling.
        let p = at("dir: 1.10\nurl: ${U}\nmigrate:\n  exclude: { tables: [~, 0x10] }\n", &[("U", "x")]).unwrap();
        assert_eq!((p.dir.as_deref(), p.migrate.exclude.tables.as_slice()), (Some("1.10"), ["~".to_string(), "0x10".to_string()].as_slice()));
        // A generator's arguments are each text, and a whole command a variable holds is a list.
        let p = at("generators:\n  g: [node, gen.js, --strict, ${STRICT:-true}, ${EXTRA:-}]\n  h: ${H}\n", &[("H", "[sh, -c, echo]")]).unwrap();
        assert_eq!((p.generators["g"].as_slice(), p.generators["h"].as_slice()), (["node", "gen.js", "--strict", "true", ""].map(String::from).as_slice(), ["sh", "-c", "echo"].map(String::from).as_slice()));
        // A character an escape spells, or a variable's value holds, is kept as it is, whatever marks the braces.
        let p = at("dir: \"\\uE000scratch\\U0000E001\"\nurl: ${U}\nmigrate:\n  exclude:\n    tables: ${T}\n", &[("U", "\u{E003}${X}"), ("T", "[a\u{E002}b, \"c\\uE004d\"]")]).unwrap();
        assert_eq!((p.dir.as_deref(), p.url.as_deref(), p.migrate.exclude.tables.as_slice()), (Some("\u{E000}scratch\u{E001}"), Some("\u{E003}${X}"), ["a\u{E002}b".to_string(), "c\u{E004}d".to_string()].as_slice()));
        // So is one a fallback's escape spells only once YAML has read the file.
        assert_eq!(env_files("env: \"${FILES:-[\\\".env.stage\\x5CuE000\\\"]}\"\n", &HashMap::new()).unwrap(), Some(vec![".env.stage\u{E000}".to_string()]));
        // A file and values that leave no two characters to mark a variable with are refused, never read again and again.
        let crowded: String = ('\u{E000}'..'\u{F8FE}').collect();
        let e = at(&format!("# {crowded}\nmigrate:\n  exclude:\n    tables: ${{T}}\n"), &[("T", "[\"\u{F8FE}\"]")]).unwrap_err();
        assert!(e.message.contains("Private Use Area"), "{}", e.message);
        // A key is never a variable's.
        let e = at("${KEY}: true\n", &[("KEY", "sqlcommenter")]).unwrap_err();
        assert!(e.message.starts_with("unknown field `${KEY}`"), "{}", e.message);
        // YAML reads the file's own structure, a variable included: a fallback can't take in a quote, a comma or a comment.
        let p = at("direct_url: ${DATABASE_URL:-postgres://localhost/dev # or $(op read op://v/db/pw) {see docs}\n", &[]).unwrap();
        assert_eq!(p.direct_url.as_deref(), Some("${DATABASE_URL:-postgres://localhost/dev"));
        let p = at("{direct_url: \"${A:-postgres://h/db\", dir: \"$(touch pwned)}\"}\n", &[]).unwrap();
        assert_eq!((p.direct_url.as_deref(), p.dir.as_deref()), (Some("${A:-postgres://h/db"), Some("$(touch pwned)}")));
        let p = at("dir: \"${D:-C:\\\\db}\"\nurl: '${P:-it''s}'\n", &[]).unwrap();
        assert_eq!((p.dir.as_deref(), p.url.as_deref()), (Some("C:\\db"), Some("it's")));
        // A fallback runs to the end of its line at most, so one left open in a comment hides no key.
        let p = parse("# A fallback reads ${VAR:-value\ndirect_url: postgres://localhost/dev\nmigrate:\n  exclude: { tables: [audit_*] }\n").unwrap();
        assert_eq!((p.direct_url.as_deref(), p.migrate.exclude.tables.as_slice()), (Some("postgres://localhost/dev"), ["audit_*".to_string()].as_slice()));
        let p = at("dir: ${REYLO_DIR:-db\nurl: postgres://localhost/dev\n", &[("REYLO_DIR", "x")]).unwrap();
        assert_eq!((p.dir.as_deref(), p.url.as_deref()), (Some("${REYLO_DIR:-db"), Some("postgres://localhost/dev")));
        // So one that spans a block's lines is text, which a command key keeps as written for its host to read; an escaped line break is the fallback's own.
        let p = at("url: |\n  ${U:-a\n  b}\nmigrate:\n  schema: |\n    ${S:-\n    create table t (id int);\n    }\n", &[]).unwrap();
        assert_eq!((p.url.as_deref(), p.migrate.schema.as_deref()), (Some("${U:-a\nb}\n"), Some("${S:-\ncreate table t (id int);\n}\n")));
        assert_eq!(at("url: \"${U:-a\\nb}\"\n", &[]).unwrap().url.as_deref(), Some("a\nb"));
        // A variable nothing sets is named, quoted, after other text, or after an anchor.
        for text in ["js:\n  codecs:\n    decimal: \"${DECIMAL}\"\n", "js:\n  brand_ids: ${BRAND}x\n", "migrate:\n  strict_checks: ${A:-tr}${B}\n", "migrate:\n  strict_checks: &a ${S}\n"] {
            assert!(parse(text).unwrap_err().unset.is_some(), "{text}");
        }
        // A tag on a key leaves it the key it is, so a command key keeps its variables for its host.
        let p = at("! direct_url: ${DATABASE_URL}\nmigrate:\n  !k schema: ${SCHEMA}\n", &[("DATABASE_URL", "$(touch pwned)"), ("SCHEMA", "x")]).unwrap();
        assert_eq!((p.direct_url.as_deref(), p.migrate.schema.as_deref()), (Some("${DATABASE_URL}"), Some("${SCHEMA}")));
        // An alias is read where it stands, as its own key reads it.
        let p = at("dir: &d ${D}\ndirect_url: *d\n", &[("D", "db")]).unwrap();
        assert_eq!((p.dir.as_deref(), p.direct_url.as_deref()), (Some("db"), Some("${D}")));
        // An error is placed in the file as written, multi-byte text before it included.
        let text = "url: \u{1F600}${X}\ndialect: x\n";
        let e = at(text, &[]).unwrap_err();
        assert_eq!(&text[e.start..e.end], "dialect");
        // A list left empty is empty, written so or held so.
        let p = at("migrate:\n  exclude:\n    tables:\n    schemas: ${S}\n    functions: [${F}]\n", &[("S", ""), ("F", "f")]).unwrap();
        assert_eq!((p.migrate.exclude.tables.len(), p.migrate.exclude.schemas.len(), p.migrate.exclude.functions.as_slice()), (0, 0, ["f".to_string()].as_slice()));
        // Only a variable the file writes is read: never one a value holds, or one YAML's escapes write.
        let p = at("migrate:\n  exclude: { tables: ${T} }\ndir: \"\\x24{HOME}\"\n", &[("T", "['a_${X}']"), ("HOME", "/home")]).unwrap();
        assert_eq!((p.migrate.exclude.tables.as_slice(), p.dir.as_deref()), (["a_${X}".to_string()].as_slice(), Some("${HOME}")));
        assert!(p.unset.is_empty());
        // A variable beside other text in a key that isn't text is that text, never YAML of its own.
        for text in ["migrate:\n  strict_checks: '${S:-true} # off'\n", "js:\n  brand_ids: '[${D:-true}]'\n", "js:\n  codecs:\n    decimal: { number: }\n"] {
            assert!(at(text, &[]).is_err(), "{text}");
        }
        // A whole command a variable holds is a list, and nothing set names its key.
        let e = at("generators:\n  g: ${CMD}\n", &[]).unwrap_err();
        assert_eq!((e.unset.as_ref().map(|u| u.key.as_str()), text_of(&e)), (Some("generators.g"), "${CMD}".to_string()));
        let e = at("generators:\n  g: ${CMD}\n", &[("CMD", "sh -c x")]).unwrap_err();
        assert!(e.message.starts_with("generators.g: "), "{}", e.message);
        let e = at("generators:\n  g: hello\n", &[]).unwrap_err();
        assert!(e.message.starts_with("generators.g: invalid type: string \"hello\""), "{}", e.message);
        // A command's program set empty refuses only the generator that runs it.
        assert_eq!(at("generators:\n  g: [${PROG}, x]\n", &[("PROG", "")]).unwrap().generators["g"], ["", "x"]);
    }

    /// The text of the file an error is placed at, for the file `generators:\n  g: ${CMD}\n`.
    fn text_of(e: &ConfigError) -> String {
        "generators:\n  g: ${CMD}\n"[e.start..e.end].to_string()
    }

    #[test]
    fn the_env_files_read_the_environment_alone() {
        let environment = set(&[("STAGE", "test")]);
        let text = "env: [.env.${STAGE}, .env]\ndir: ${FROM_A_FILE}\nmigrate: { strict_checks: ${ALSO_FROM_A_FILE} }\n";
        assert_eq!(env_files(text, &environment).unwrap(), Some(vec![".env.test".to_string(), ".env".to_string()]));
        assert_eq!(env_files("dir: db\n", &environment).unwrap(), None);
        assert_eq!(env_files("env: [.env.${STAGE:-local}]\n", &HashMap::new()).unwrap(), Some(vec![".env.local".to_string()]));
        let e = env_files("env: [.env.${MODE}]\n", &HashMap::new()).unwrap_err();
        assert_eq!(e.unset, Some(Unset { key: "env".into(), names: vec!["MODE".into()] }));
        // A file's variable never moves the files it is read from.
        let files = set(&[("STAGE", "prod")]);
        assert_eq!(read("env: [.env.${STAGE:-local}]\n", Variables { environment: Some(&HashMap::new()), files: Some(&files) }).unwrap().env, Some(vec![".env.local".to_string()]));
    }
}
