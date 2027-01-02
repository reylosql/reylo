//! Reylo's Rust modules. A build script writes them into Cargo's `OUT_DIR` with `rust_sqlx()` (the
//! `generate` feature, a default one), so that no generated file is committed, and the crate
//! includes the file:
//!
//! ```ignore
//! // src/main.rs
//! mod queries {
//!     include!(concat!(env!("OUT_DIR"), "/queries.rs"));
//! }
//! ```
//!
//! The public API is `rust_sqlx()`, `rust_tokio_postgres()`, `rust_tiberius()`, `rust_clickhouse()` and what each returns. Every other item is hidden from
//! these docs: it belongs to Reylo's own crates and can change in any release.
//!
//! Each statement's module holds:
//!
//! - `Params`, a struct of the statement's parameters, one field per `:name` (a text parameter a
//!   `&str`), whose `run(executor)` runs the statement on sqlx and returns what the cardinality
//!   says: `Row` for one row, `Option<Row>` for at most one, `Vec<Row>` for many, and the affected
//!   row count for a write that returns none; `stream(executor)` for many rows, one at a time; and
//!   `Query`, the same struct by another name, so a call reads `get_user::Query { id: 2 }.run(&pool)`;
//! - `Row`, one row, each field typed from the column's type descriptor (`spec/`): a nullable
//!   column `Option<T>`, an array whose elements may be NULL `Vec<Option<T>>`, a
//!   `json_build_object` a struct of its fields; none for a write that returns no rows;
//! - `SQL`, the statement, without the comment it is sent with;
//! - an enum per database enum the statement reads or binds, and a struct per JSON object it builds.

#[doc(hidden)]
pub mod clauses;
mod names;
mod sqlcommenter;
mod clickhouse;
mod tiberius;
mod tokio_postgres;
mod types;
#[cfg(feature = "analyze")]
mod cache;
/// The crates a package's own manifest turns on. A macro needs less of it than the generator does.
#[cfg(feature = "analyze")]
#[cfg_attr(not(feature = "generate"), allow(dead_code))]
#[doc(hidden)]
pub mod packages;

/// A statement's analysis, from the project's database or `reylo/.cache/`.
#[cfg(feature = "analyze")]
#[doc(hidden)]
pub mod analysis;
/// The `.sql` files a path, a directory or a glob names, for `reylo generate:rust-sqlx`.
#[cfg(feature = "generate")]
#[doc(hidden)]
pub mod files;
/// The modules written to files, as `reylo generate:rust-sqlx` writes them; a build script's are
/// `rust_sqlx()`'s.
#[cfg(feature = "generate")]
#[doc(hidden)]
pub mod generate;
/// The modules a build script writes.
#[cfg(feature = "generate")]
mod builder;
#[cfg(feature = "generate")]
pub use builder::{rust_clickhouse, rust_sqlx, rust_tiberius, rust_tokio_postgres, RustClickhouse, RustSqlx, RustTiberius, RustTokioPostgres};

/// Where a statement's byte stands in the string literal that holds it.
#[doc(hidden)]
pub mod place;
/// The items as a file shows them, the prelude's names written short.
#[doc(hidden)]
pub mod readable;
/// A statement's Rust types as the docs' inference cards and the playground show them.
#[cfg(feature = "shown")]
#[doc(hidden)]
pub mod shown;

#[doc(hidden)]
pub use names::variants;
#[doc(hidden)]
pub use types::{enum_impl, enum_tokens, postgres_enum_tokens, postgres_impls, text_impls, SharedEnum, Types};

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use reylo_engine_core::api::{Column, Param};
#[doc(hidden)]
pub use reylo_engine_core::config::{Project, RustCodecs};
use serde_json::Value;
use std::collections::BTreeSet;
use syn::Ident;

/// The database a statement is written for.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialect {
    Postgres,
    Sqlite,
    Mysql,
    Sqlserver,
    Clickhouse,
}

impl Dialect {
    /// The engine's database as the crate's.
    pub fn of_engine(dialect: reylo_engine_core::dialect::Dialect) -> Dialect {
        use reylo_engine_core::dialect::Dialect as Engine;
        match dialect {
            Engine::Postgres => Dialect::Postgres,
            Engine::Sqlite => Dialect::Sqlite,
            Engine::Mysql => Dialect::Mysql,
            Engine::Sqlserver => Dialect::Sqlserver,
            Engine::Clickhouse => Dialect::Clickhouse,
        }
    }
}

/// Which crate's types the items use for dates and times.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dates {
    Chrono,
    Time,
}

/// Which crate's type the items use for a decimal.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decimals {
    RustDecimal,
    BigDecimal,
}

/// Which crate's type the items use for an inet or a cidr.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Networks {
    IpNetwork,
    IpNet,
}

/// The driver the items run a query on, which the macro's path names.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Driver {
    #[default]
    Sqlx,
    /// Postgres alone.
    TokioPostgres,
    /// SQL Server alone.
    Tiberius,
    /// ClickHouse alone, on the crate of its name.
    Clickhouse,
}

impl Driver {
    /// The one driver `dialect`'s statements run on, where it has one of its own.
    #[cfg(feature = "shown")]
    pub(crate) fn of(dialect: Dialect) -> Option<Driver> {
        match dialect {
            Dialect::Sqlserver => Some(Driver::Tiberius),
            Dialect::Clickhouse => Some(Driver::Clickhouse),
            Dialect::Postgres | Dialect::Mysql | Dialect::Sqlite => None,
        }
    }

    /// Why a statement of `dialect` doesn't run on the driver, where it doesn't.
    fn refuses(self, dialect: Dialect) -> Option<&'static str> {
        match (self, dialect) {
            (Driver::TokioPostgres, Dialect::Postgres) | (Driver::Tiberius, Dialect::Sqlserver) | (Driver::Clickhouse, Dialect::Clickhouse) => None,
            (_, Dialect::Clickhouse) => Some("ClickHouse's queries run on the clickhouse crate: write this one with reylo::query! or #[reylo::sql], or generate it with reylo generate:rust-clickhouse"),
            (_, Dialect::Sqlserver) => Some("SQL Server's queries run on tiberius: write this one with reylo::query! or #[reylo::sql], or generate it with reylo generate:rust-tiberius"),
            (Driver::Sqlx, _) => None,
            (Driver::TokioPostgres, _) => Some("reylo::tokio_postgres runs Postgres's queries alone: use reylo::query! or #[reylo::sql]"),
            (Driver::Tiberius, _) => Some("tiberius runs SQL Server's queries alone: generate this one with reylo generate:rust-sqlx"),
            (Driver::Clickhouse, _) => Some("the clickhouse crate runs ClickHouse's queries alone: generate this one with reylo generate:rust-sqlx"),
        }
    }
}

/// The crates the generated items may name beside sqlx, each enabled in `reylo` by the feature of
/// the same name. A statement whose types need one that is off fails, saying which to enable.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Options {
    pub dates: Option<Dates>,
    pub uuid: bool,
    pub decimals: Option<Decimals>,
    /// pgvector's `vector` and `halfvec` as the crate's own `pgvector::Vector` and `pgvector::HalfVector`.
    pub pgvector: bool,
    pub networks: Option<Networks>,
    pub mac_address: bool,
    pub bit_vec: bool,
    /// Whether the crate runs on `reylo`'s `sqlx_0_8` feature (sqlx 0.8), where MySQL's `0xf2`
    /// `VECTOR` column type is rejected before any decoder runs.
    pub sqlx_0_8: bool,
    pub driver: Driver,
}

/// What the query's module, as the crate wrote it, holds in place of the generated items.
#[doc(hidden)]
#[derive(Default)]
pub struct Overrides {
    /// The row: the crate's own struct (`pub use crate::jobs::QueryJob as Row;`), or some of its
    /// fields' types (`pub struct Row { pub status: crate::jobs::JobStatus }`).
    pub row: Option<RowOverride>,
    /// Some of the parameters' types (`pub struct Params { pub status: crate::jobs::JobStatus }`).
    pub params: Option<Partial>,
    /// The names of the crate's own items in the module, which the generated ones leave to them.
    pub taken: BTreeSet<String>,
    /// The names those items have from outside the module: each a `use` brings in, and each macro they call that is none
    /// of the module's own, which leave their names to them.
    pub used: BTreeSet<String>,
    /// What the module's own macros go by.
    pub queryable: Option<clauses::Queryable>,
}

#[doc(hidden)]
pub enum RowOverride {
    /// The module names the crate's own struct `Row`, filled field by field: a column of an enum
    /// through `reylo::Enum::cast`, one of bytes or text into a `Uuid` as the UUID it holds, any other
    /// through `Into`.
    Whole,
    Partial(Partial),
}

/// A struct the crate wrote with some of the fields: its attributes, which stand in for the
/// generated ones, and those fields, whose types stand in for the generated ones.
#[doc(hidden)]
pub struct Partial {
    pub attrs: Vec<syn::Attribute>,
    pub vis: syn::Visibility,
    pub fields: Vec<PartialField>,
    pub span: Span,
}

#[doc(hidden)]
pub struct PartialField {
    pub name: String,
    pub attrs: Vec<syn::Attribute>,
    pub vis: syn::Visibility,
    pub ty: syn::Type,
}

/// A statement's module: its items, and in a generated file, the Postgres enum types it reads from
/// the file's schema modules.
#[doc(hidden)]
pub struct Generated {
    pub tokens: TokenStream,
    pub shared: Vec<SharedEnum>,
}

/// The items of a statement's module, from its analysis (the engine's `Analysis`, as JSON). An
/// error stands at `span`: the macro's statement, or the call site of a generator.
#[doc(hidden)]
pub fn items(dialect: Dialect, options: Options, analysis: &Value, span: Span) -> syn::Result<TokenStream> {
    Ok(module(dialect, options, analysis, span, &Overrides::default(), false)?.tokens)
}

/// The items of a statement's module, with the crate's own items standing in for some of them; with
/// `shared`, each Postgres enum type is read from `__reylo_shared_root::<schema>`, which the
/// generator that writes the file points at its schema modules.
///
/// Every path the items name is written in full (`::core::option::Option`, `::reylo::sqlx`), since
/// the macro puts them beside the crate's own items, which may shadow a prelude name.
#[doc(hidden)]
pub fn module(dialect: Dialect, options: Options, analysis: &Value, span: Span, overrides: &Overrides, shared: bool) -> syn::Result<Generated> {
    Features::from(options).module(dialect, analysis, span, overrides, shared)
}

/// The crates a module uses, one for each family of values.
#[doc(hidden)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Features {
    pub options: Options,
    pub jiff: bool,
    /// Whether a duration is sqlx's own type though jiff is on: the crate asks for no date library, so
    /// another crate in the build turned jiff on, and built alone its durations are sqlx's.
    pub sqlx_durations: bool,
    /// What the project file asks for, which an error names where its feature is off.
    pub codecs: RustCodecs,
    /// Whether a Postgres array is typed with any number of dimensions, as its `allow_nested_arrays` says.
    pub nested_arrays: bool,
}

/// Whether an analysis holds a duration anywhere, the one date or time sqlx has a type of its own for.
#[doc(hidden)]
pub fn holds_duration(analysis: &Value) -> bool {
    match analysis {
        Value::Object(map) => map.get("kind").is_some_and(|kind| kind == "duration") || map.values().any(holds_duration),
        Value::Array(items) => items.iter().any(holds_duration),
        _ => false,
    }
}

/// Every crate `reylo`'s features turn on. Several may hold one family, since Cargo merges the features
/// every crate in a build asks for: [`Enabled::features`] picks between them.
#[doc(hidden)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Enabled(u16);

impl Enabled {
    const NAMES: [&'static str; 12] = ["jiff", "chrono", "time", "uuid", "rust_decimal", "bigdecimal", "pgvector", "ipnetwork", "ipnet", "mac_address", "bit-vec", "sqlx_0_8"];

    /// The crates of the features `on`; any other feature names none.
    pub fn named(on: &[&str]) -> Enabled {
        Enabled(Self::NAMES.iter().enumerate().filter(|(_, name)| on.contains(name)).fold(0, |bits, (i, _)| bits | 1 << i))
    }

    fn has(self, name: &str) -> bool {
        Self::NAMES.iter().position(|n| *n == name).is_some_and(|i| self.0 & 1 << i != 0)
    }

    #[cfg(feature = "analyze")]
    fn or(self, other: Enabled) -> Enabled {
        Enabled(self.0 | other.0)
    }

    #[cfg(feature = "analyze")]
    fn and(self, other: Enabled) -> Enabled {
        Enabled(self.0 & other.0)
    }

    /// The crates that hold one kind of value, the one a module prefers first, as sqlx's own macros
    /// prefer `rust_decimal` and `ipnetwork`.
    const DATES: &'static [&'static str] = &["jiff", "chrono", "time"];
    const DECIMALS: &'static [&'static str] = &["rust_decimal", "bigdecimal"];
    const NETWORKS: &'static [&'static str] = &["ipnetwork", "ipnet"];
    const FAMILIES: [&'static [&'static str]; 3] = [Self::DATES, Self::DECIMALS, Self::NETWORKS];

    fn first(self, family: &[&'static str]) -> Option<&'static str> {
        family.iter().copied().find(|name| self.has(name))
    }

    /// Whether the crate's own manifest says more than these do of the types a statement takes: two crates
    /// of one family are on, or jiff is and the statement holds a `duration` ([`Features::sqlx_durations`]).
    pub fn needs_own(self, duration: bool) -> bool {
        self.ambiguous() || duration && self.has("jiff")
    }

    #[cfg(feature = "analyze")]
    pub(crate) fn dates(self) -> bool {
        self.first(Self::DATES).is_some()
    }

    /// Whether two crates of one family are on, one of which another crate in the build may have turned on.
    pub fn ambiguous(self) -> bool {
        Self::FAMILIES.iter().any(|family| family.iter().filter(|name| self.has(name)).count() > 1)
    }

    /// These without the families whose crate would be another with some of `possible` on too.
    #[cfg(feature = "analyze")]
    pub(crate) fn settled(self, possible: Enabled) -> Enabled {
        let possible = self.or(possible);
        let unsettled: Vec<&str> = Self::FAMILIES.iter().filter(|family| self.first(family) != possible.first(family)).flat_map(|family| family.iter().copied()).collect();
        Enabled(self.0 & !Enabled::named(&unsettled).0)
    }

    /// These, with `other`'s crates for each family none of these holds.
    #[cfg(feature = "analyze")]
    pub(crate) fn filled(self, other: Enabled) -> Enabled {
        let missing: Vec<&str> = Self::FAMILIES.iter().filter(|family| self.first(family).is_none()).flat_map(|family| family.iter().copied()).collect();
        self.or(Enabled(other.0 & Enabled::named(&missing).0))
    }

    /// The crate a module uses for each kind of value, of those on in the build: the one the project's
    /// `rust.codecs` names, and only that one, so that a feature left off is an error at the value rather
    /// than another crate's type; else the first the crate itself turns on, `own`, so that its types stay
    /// the same whatever else is built with it; else the first that is on.
    pub fn features(self, own: Enabled, project: &Project) -> Features {
        let codecs = project.rust.codecs;
        let pick = |family: &[&'static str], asked: Option<&'static str>| match asked {
            Some(name) => Some(name).filter(|name| self.has(name)),
            None => own.first(family).filter(|name| self.has(name)).or_else(|| self.first(family)),
        };
        let dates = pick(Self::DATES, codecs.dates.map(|krate| krate.name()));
        let options = Options {
            dates: match dates {
                Some("chrono") => Some(Dates::Chrono),
                Some("time") => Some(Dates::Time),
                _ => None,
            },
            uuid: self.has("uuid"),
            decimals: pick(Self::DECIMALS, codecs.decimal.map(|krate| krate.name())).map(|name| if name == "bigdecimal" { Decimals::BigDecimal } else { Decimals::RustDecimal }),
            pgvector: self.has("pgvector"),
            networks: pick(Self::NETWORKS, codecs.inet.map(|krate| krate.name())).map(|name| if name == "ipnet" { Networks::IpNet } else { Networks::IpNetwork }),
            mac_address: self.has("mac_address"),
            bit_vec: self.has("bit-vec"),
            sqlx_0_8: self.has("sqlx_0_8"),
            driver: Driver::default(),
        };
        Features { options, jiff: dates == Some("jiff"), sqlx_durations: false, codecs, nested_arrays: project.allow_nested_arrays == Some(true) }
    }
}

impl From<Options> for Features {
    fn from(options: Options) -> Self {
        Features { options, jiff: false, sqlx_durations: false, codecs: RustCodecs::default(), nested_arrays: false }
    }
}

impl Features {
    /// These, for queries on `driver`.
    pub fn on(self, driver: Driver) -> Features {
        Features { options: Options { driver, ..self.options }, ..self }
    }

    pub fn module(self, dialect: Dialect, analysis: &Value, span: Span, overrides: &Overrides, shared: bool) -> syn::Result<Generated> {
        generate_items(dialect, self, analysis, span, overrides, if shared { Target::Shared } else { Target::Module })
    }

    pub fn expression(self, dialect: Dialect, analysis: &Value, span: Span, args: &Arguments, inputs: TokenStream) -> syn::Result<TokenStream> {
        Ok(generate_items(dialect, self, analysis, span, &Overrides::default(), Target::Expression(args, inputs))?.tokens)
    }

    /// A clause of the query `id`, from the analysis of the statement that checks it.
    pub fn clause(self, dialect: Dialect, (clause, id): (&clauses::Clause, &TokenStream), analysis: &Value, span: Span, args: &Arguments, inputs: TokenStream) -> syn::Result<TokenStream> {
        Ok(generate_items(dialect, self, analysis, span, &Overrides::default(), Target::Clause(clause, id, args, inputs))?.tokens)
    }
}

type Arguments = syn::punctuated::Punctuated<syn::Expr, syn::Token![,]>;

enum Target<'a> {
    Module,
    Shared,
    Expression(&'a Arguments, TokenStream),
    Clause(&'a clauses::Clause, &'a TokenStream, &'a Arguments, TokenStream),
}

/// The same items in a block of their own. Leave the arguments outside the module and
/// in call order: Rust checks each expression against its field and evaluates it once.
#[doc(hidden)]
pub fn expression(dialect: Dialect, options: Options, analysis: &Value, span: Span, args: &Arguments, inputs: TokenStream) -> syn::Result<TokenStream> {
    Features::from(options).expression(dialect, analysis, span, args, inputs)
}

/// As in `format!`, a name in the literal refers to the local of that name unless
/// the call supplies it explicitly. Only the engine decides what is a placeholder.
fn arguments(args: &Arguments, params: &[Param], positional: bool, span: Span) -> syn::Result<Vec<(Ident, TokenStream)>> {
    use syn::ext::IdentExt;
    let count = params.len();
    if (positional || count == 0) && args.len() != count {
        return Err(syn::Error::new(span, format!("SQL argument count: expected {count}, got {}", args.len())));
    }
    let mut fields = Vec::new();
    let mut explicit = BTreeSet::new();
    for (i, mut arg) in args.iter().enumerate() {
        // A macro_rules! wrapper forwarding an expr adds invisible delimiters.
        while let syn::Expr::Group(group) = arg {
            arg = &group.expr;
        }
        if positional {
            if matches!(arg, syn::Expr::Assign(_)) {
                return Err(syn::Error::new_spanned(arg, "the statement uses positional parameters: pass each value without a name"));
            }
            let field = format_ident!("_{}", i + 1);
            fields.push((field, quote!(#arg)));
        } else {
            let syn::Expr::Assign(a) = arg else {
                let name = params.first().map_or("id", |param| param.name.as_str());
                return Err(syn::Error::new_spanned(arg, format!("the statement uses named parameters: pass `{name} = value` for `:{name}`, or omit the argument to use the local `{name}`")));
            };
            let field = match &*a.left {
                syn::Expr::Path(p) if p.qself.is_none() => p.path.get_ident(),
                _ => None,
            }.ok_or_else(|| syn::Error::new_spanned(&a.left, "name the argument, as `id = user.id`"))?;
            explicit.insert(field.unraw().to_string());
            let value = &a.right;
            fields.push((field.clone(), quote!(#value)));
        }
    }
    if !positional {
        for param in params.iter().filter(|p| !explicit.contains(&p.name)) {
            let mut field = field_ident(&param.name, span)?;
            // Resolve in the literal's context, including when it came through macro_rules!.
            field.set_span(span);
            fields.push((field.clone(), quote!(#field)));
        }
    }
    Ok(fields)
}

/// `value` as the text a list or a clause keeps, an error about it standing where it is written.
#[doc(hidden)]
pub fn kept_text(value: TokenStream) -> TokenStream {
    let at = value.clone().into_iter().next().map_or_else(Span::call_site, |token| token.span());
    quote_spanned!(at=> ::reylo::__private::ClauseText::text(#value))
}

/// [`kept_text`] of one that may be null, whose `None` alone says nothing of its type.
#[doc(hidden)]
pub fn kept_text_or_null(value: TokenStream) -> TokenStream {
    if value.to_string() == "None" {
        return quote!(::core::option::Option::None);
    }
    let text = kept_text(quote!(text));
    quote!(::core::option::Option::map(#value, |text| #text))
}

/// Whether a MySQL statement has a `||` outside its strings, names and comments, as the session that typed it reads
/// them. sqlx sets `PIPES_AS_CONCAT` on each connection it opens, so the statement would run as another than the one
/// the database typed.
fn has_pipes(analysis: &Value) -> bool {
    use reylo_engine_core::lex::{lex_mysql, MysqlText, Named};
    let sql = analysis["rewritten"]["sql"].as_str().unwrap_or_default();
    // Recorded where another session would read the statement otherwise.
    let mode = &analysis["sqlMode"];
    let session = MysqlText { backslash_escapes: mode["backslashEscapes"] != false, ansi_quotes: mode["ansiQuotes"] == true };
    let Ok(lexed) = lex_mysql(sql, Named::Dialect, session) else { return sql.contains("||") };
    let starts = std::iter::once(0).chain(lexed.opaque.iter().map(|&(_, end)| end));
    let ends = lexed.opaque.iter().map(|&(start, _)| start).chain([sql.len()]);
    starts.zip(ends).any(|(start, end)| sql[start..end].contains("||"))
}

fn generate_items(dialect: Dialect, features: Features, analysis: &Value, span: Span, overrides: &Overrides, target: Target<'_>) -> syn::Result<Generated> {
    let options = features.options;
    if let Some(diagnostics) = analysis["diagnostics"].as_array().filter(|d| !d.is_empty()) {
        let messages: Vec<&str> = diagnostics.iter().filter_map(|d| d["message"].as_str()).collect();
        return Err(syn::Error::new(span, messages.join("\n")));
    }
    if dialect == Dialect::Mysql && has_pipes(analysis) {
        return Err(syn::Error::new(span, "the statement has a `||`, which is OR to MySQL and joins strings on the connections sqlx opens: write `or`, or `concat(a, b)`"));
    }
    let positional = analysis["style"] == "positional";
    let expression = matches!(target, Target::Expression(..));
    // Its values are written where it is, rather than into the fields of a `Query`.
    let inline = expression || matches!(target, Target::Clause(..));
    if positional && !inline {
        return Err(syn::Error::new(span, "name each parameter, `:id`: it becomes a field of `Query`"));
    }
    let read = |key: &str| syn::Error::new(span, format!("the analysis's {key} could not be read: build again where the database can be reached"));
    let mut columns: Vec<Column> = serde_json::from_value(analysis["columns"].clone()).map_err(|_| read("columns"))?;
    let mut params: Vec<Param> = serde_json::from_value(analysis["params"].clone()).map_err(|_| read("params"))?;
    let mut order: Vec<String> = analysis["rewritten"]["order"].as_array().cloned().unwrap_or_default().iter().filter_map(|v| v.as_str().map(String::from)).collect();
    if let Target::Clause(clause, ..) = &target {
        // The rows and the query's own parameters are the query's.
        columns.clear();
        params.retain(|p| !clause.theirs.contains(&p.name));
        order.retain(|name| !clause.theirs.contains(name));
    }
    let doc = names::docs(analysis["comment"].as_str());
    let mut types = Types::with_features(dialect, features, span, matches!(target, Target::Shared));
    let mut conversions = Conversions::default();
    let mut column_traits = Vec::new();

    // The row: one field per column, typed by its descriptor or by the crate's own type for it.
    let row_partial = match &overrides.row {
        Some(RowOverride::Partial(p)) => {
            check_names(p, columns.iter().map(|c| c.name.as_str()), "column", "a column of the statement")?;
            Some(p)
        }
        _ => None,
    };
    let whole_row = matches!(overrides.row, Some(RowOverride::Whole));
    if overrides.row.is_some() && columns.is_empty() {
        return Err(syn::Error::new(span, "the statement returns no rows, so its module has no `Row` for the crate's own to stand in for"));
    }
    let on_tokio = options.driver == Driver::TokioPostgres;
    let on_tds = options.driver == Driver::Tiberius;
    let on_ch = options.driver == Driver::Clickhouse;
    if let Some(why) = options.driver.refuses(dialect) {
        return Err(syn::Error::new(span, why));
    }
    let (db, db_row) = match dialect {
        _ if on_tokio => (quote!(), quote!(::reylo::__private::tokio::Row)),
        Dialect::Sqlserver => (quote!(), quote!(::reylo::__private::tds::Row)),
        Dialect::Clickhouse => (quote!(), quote!()),
        Dialect::Postgres => (quote!(::reylo::sqlx::Postgres), quote!(::reylo::sqlx::postgres::PgRow)),
        Dialect::Sqlite => (quote!(::reylo::sqlx::Sqlite), quote!(::reylo::sqlx::sqlite::SqliteRow)),
        Dialect::Mysql => (quote!(::reylo::sqlx::MySql), quote!(::reylo::sqlx::mysql::MySqlRow)),
    };
    let from = if on_tokio {
        RowFrom { row: db_row.clone(), places: quote!(::reylo::__private::tokio::Places), result: quote!(::reylo::__private::tokio::Result), uuid: quote!(::reylo::__private::tokio::uuid) }
    } else if on_tds {
        RowFrom { row: db_row.clone(), places: quote!(::reylo::__private::tds::Places), result: quote!(::reylo::__private::tds::Result), uuid: quote!(::reylo::__private::tds::uuid) }
    } else {
        RowFrom { row: db_row.clone(), places: quote!(::reylo::__private::Places), result: quote!(::reylo::sqlx::Result), uuid: quote!(::reylo::__private::uuid) }
    };
    let mut column_types = Vec::new();
    let (mut ch_types, mut ch_locals) = (Vec::new(), Vec::new());
    let mut fields = Vec::new();
    let mut gets = Vec::new();
    let mut values = Vec::new();
    for (i, column) in columns.iter().enumerate() {
        let field = field_ident(&column.name, span)?;
        // An enum is named after its column, so it lists what the column holds in every query, not what
        // this one's WHERE leaves of it.
        let shape = types.column(column.whole.as_ref().unwrap_or(&column.ty), column.nullable, &column.name)?;
        let decode = shape.decode_ty();
        let index = proc_macro2::Literal::usize_unsuffixed(i);
        let place = quote!(places.at(#index));
        let local = format_ident!("__reylo_{}", i);
        // A Postgres array is checked by its element, through its domains (`reylo::__private::array`).
        let get = match (dialect, shape.element_decode_ty()) {
            (Dialect::Postgres, Some(element)) => quote!(::reylo::__private::array::<#decode, #element>(row, #place)?),
            _ => match shape.nullable_text().filter(|_| dialect == Dialect::Mysql) {
                Some(text) => quote!(::reylo::__private::text::nullable::<#text>(row, #place)?),
                None => quote!(::reylo::sqlx::Row::try_get::<#decode, _>(row, #place)?),
            },
        };
        let mut read = quote!(let #local = #get;);
        if on_tokio {
            read = shape.tokio_read(&local, &index);
            column_types.push(types.tokio_column(&column.name, column.whole.as_ref().unwrap_or(&column.ty))?);
        } else if on_tds {
            read = shape.tds_read(&local, &index);
        } else if on_ch {
            // The decoder reads each column in the order the server has them.
            ch_types.push(shape.ty());
            ch_locals.push(local.clone());
        } else if !shape.decoded_as_is() {
            let decoded = shape.decode(quote!(#local), &column.name);
            // Typed, since a vector converts into the field's type with `From`, which the crate's
            // own row would take through `Into` again.
            let ty = shape.ty();
            read.extend(quote!(let #local: #ty = #decoded;));
        }
        let own = row_partial.and_then(|p| p.fields.iter().find(|f| f.name == column.name));
        let holds_uuid = shape.holds_uuid(&column.ty);
        // A field the crate declares may be the UUID such a column holds, which the field's type
        // says, so the trait reads the column itself.
        let by_field = (whole_row || own.is_some()) && holds_uuid && options.uuid && !on_ch;
        let mut convert = |at: Span| {
            let ident = format_ident!("__ReyloColumn{}", i, span = at);
            if by_field {
                column_traits.push(column_or_uuid(&ident, column, &shape.ty(), dialect, &from, &place, quote!(#read ::core::result::Result::Ok(#local))));
                let row = if on_tokio || on_tds { quote!(row, places) } else { quote!(row, &places) };
                quote_spanned!(at=> #ident::__reylo_from(#row)?)
            } else {
                column_traits.push(column_into(&ident, column, &shape.ty(), holds_uuid && !on_ch));
                quote_spanned!(at=> #ident::__reylo_from(#local))
            }
        };
        let (ty, value) = if whole_row {
            // The crate's struct: an enum through `reylo::Enum::cast`, whose type the field gives.
            let value = match shape.enumeration() {
                Some(_) => shape.map_leaves(quote!(#local), &|v| quote!(::reylo::Enum::cast(#v))),
                None => convert(span),
            };
            (shape.ty(), value)
        } else if let Some(own) = own {
            let written = &own.ty;
            let value = match shape.enumeration() {
                Some(e) => {
                    let into = conversions.between(e, &shape.leaf_of(written, &column.name)?)?.0;
                    shape.map_leaves(quote!(#local), &|v| quote!(#into(#v)))
                }
                // At the field's type as the crate wrote it, where a mismatch is reported.
                None => convert(syn::spanned::Spanned::span(written)),
            };
            (quote!(#written), value)
        } else {
            (shape.ty(), quote!(#local))
        };
        let (attrs, vis) = field_attrs(own, column.comment.as_deref());
        fields.push(quote!(#attrs #vis #field: #ty));
        values.push(quote!(#field: #value));
        if !by_field {
            gets.push(read);
        }
    }

    // The parameters, one field each, in the order the statement first names them; text is borrowed.
    let params_partial = overrides.params.as_ref();
    if let Some(p) = params_partial {
        check_names(p, params.iter().map(|p| p.name.as_str()), "parameter", "a parameter of the statement")?;
    }
    let ch_declared = if on_ch { clickhouse::declared(analysis) } else { Default::default() };
    let mut param_fields = Vec::new();
    let mut vector_binds = false;
    let mut halfvec_binds = false;
    let mut declared = Vec::new();
    let mut declared_count = 0;
    let mut encodes = std::collections::HashMap::new();
    let mut param_types = std::collections::HashMap::new();
    let mut shapes = Vec::new();
    let mut list_fields = Vec::new();
    let mut borrows = false;
    let mut uses = std::collections::HashMap::new();
    if expression {
        for name in &order {
            *uses.entry(name).or_insert(0) += 1;
        }
    }
    for (i, param) in params.iter().enumerate() {
        let field = if positional {
            if param.name != (i + 1).to_string() {
                return Err(syn::Error::new(span, format!("number positional parameters from 1 without gaps: parameter {} is missing", i + 1)));
            }
            format_ident!("_{}", i + 1)
        } else {
            field_ident(&param.name, span).map_err(|_| {
                let binding = if inline { "pass `id = user.id`" } else { "set `id: user.id` in `Query`" };
                syn::Error::new(span, format!("the parameter `{}` is not a Rust identifier: use a simple placeholder such as `:id` and {binding}", param.name))
            })?
        };
        let (shape, borrowed) = types.param(&param.ty, param.nullable, &param.name)?;
        // A clause outlives the call that makes it, so it keeps its text, as a list does its query's.
        let kept = borrowed.then(|| shape.owned_text());
        let (shape, borrowed) = if matches!(target, Target::Clause(..)) { (kept.clone().unwrap_or(shape), false) } else { (shape, borrowed) };
        if inline && matches!(shape.innermost().1, types::Leaf::Structured { .. }) {
            return Err(syn::Error::new(span, format!("use `#[reylo::sql]` for the structured parameter `{}` so its input type has a name", param.name)));
        }
        let own = params_partial.and_then(|p| p.fields.iter().find(|f| f.name == param.name));
        let check = types.json_check(param, own.is_some());
        let this = quote!(&self.#field);
        // What a JSON value is bound in: sqlx's own wrapper, or on another driver reylo's.
        let json = match options.driver {
            Driver::Sqlx => quote!(::reylo::sqlx::types::Json),
            Driver::TokioPostgres => types.json_writer(&param.ty),
            Driver::Tiberius => quote!(::reylo::__private::tds::TdsJson),
            // ClickHouse declares no parameter as JSON.
            Driver::Clickhouse => quote!(),
        };
        let name = &param.name;
        // What a cast MySQL makes itself holds, past which it would round the value, and a YEAR column, which takes
        // one year for another.
        let limited = dialect == Dialect::Mysql && (types::is_year_column(&param.ty) || param.cast.as_ref().is_some_and(|cast| types::cuts(&param.ty, cast)));
        let limit = if limited { types.limit(&param.ty) } else { None };
        let (ty, encode) = match own {
            Some(own) => {
                let written = &own.ty;
                let encode = match shape.enumeration() {
                    // The crate's enum, named through the traits the analysis's shape holds for the
                    // field, so that an alias of an array of it binds as one; its values convert
                    // by their variants' names.
                    Some(e) => {
                        let index = declared_count;
                        declared_count += 1;
                        let leaf = enum_of(index, &param.name, &shape, written, &mut declared);
                        let from = conversions.between(e, &leaf)?.1;
                        let (ty, kind) = shape.innermost();
                        let convert = |v: TokenStream| match kind {
                            types::Leaf::Label => quote!(<#ty as ::reylo::Enum>::label(#from(#v))),
                            _ if on_tokio => quote!(::reylo::__private::PgBinaryEnum(#from(#v))),
                            _ => quote!(#from(#v)),
                        };
                        bind_shape(index, &shape, this, 0, &convert)
                    }
                    // Any other field the crate declares is bound as the parameter's own type, which
                    // its value converts into through a trait the module holds for the parameter
                    // (`declared_param`), leaf by leaf: sqlx keeps statements prepared by their text
                    // alone, so a value declared as another type would meet a statement of the same
                    // text prepared for this one, and be read as it.
                    None => {
                        let index = declared_count;
                        declared_count += 1;
                        let text = types.takes_label(&param.ty);
                        let (item, codec) = declared_param(index, param, &shape, borrowed, text, check.as_ref(), &json);
                        if let Some(codec) = codec {
                            vector_binds = true;
                            halfvec_binds |= codec == types::Codec::HalfVector;
                        }
                        declared.push(item);
                        bind_declared(index, &param.name, &shape, this, 0, &mut declared, text)
                    }
                };
                (quote!(#written), if on_ch { quote!(&#encode) } else { encode })
            }
            None => {
                borrows |= borrowed;
                // A one-shot query can give sqlx the whole value, including an array or JSON.
                // Repeated placeholders bind once per occurrence. Only sqlx 0.9 can take
                // a reference to the field without borrowing it for the life of a stream.
                let encode = match shape.innermost().1 {
                    _ if check.is_some() => shape.encode_leaves(this, &|_, _, v| check.as_ref().map(|check| check.value(v, &json)).unwrap_or_default()),
                    _ if on_ch => this,
                    _ if on_tokio => shape.tokio_write(this, &|v| quote!(#json(::reylo::__private::written(#name, #v)))),
                    _ if on_tds => shape.tds_write(this, &|v| quote!(#json(::reylo::__private::written(#name, #v)))),
                    types::Leaf::Json(Some(_)) => shape.encode_leaves(this, &|_, _, v| quote!(#json(::reylo::__private::written(#name, #v)))),
                    types::Leaf::Plain | types::Leaf::Json(_) if expression && limit.is_none() && !shape.nests() => match uses.get(&param.name).copied() {
                        Some(2..) if options.sqlx_0_8 => shape.encode(this),
                        Some(2..) => this,
                        _ => quote!(self.#field),
                    },
                    _ => shape.encode(this),
                };
                (shape.ty(), encode)
            }
        };
        let encode = match limit {
            Some(limit) => quote!(::reylo::__private::fit_param(#name, #limit, #encode)),
            None => encode,
        };
        let (attrs, vis) = field_attrs(own, param.comment.as_deref());
        param_fields.push(quote!(#attrs #vis #field: #ty));
        let text = own.is_none().then_some(()).and(kept).map(|kept| (kept.ty(), matches!(kept, types::Shape::Option(_))));
        let (kept, text) = text.map_or_else(|| (ty.clone(), None), |(kept, null)| (kept, Some(null)));
        shapes.push((field.to_string(), shape));
        list_fields.push(clauses::Field { name: field, kept, text });
        match options.driver {
            Driver::Sqlx => {}
            Driver::TokioPostgres => drop(param_types.insert(param.name.clone(), types.pg_type(&param.ty)?)),
            Driver::Tiberius => drop(param_types.insert(param.name.clone(), types.declared(param)?)),
            Driver::Clickhouse => {
                let ty = ch_declared.get(&param.name).ok_or_else(|| read("placeholders"))?;
                param_types.insert(param.name.clone(), quote!(#ty));
            }
        }
        encodes.insert(param.name.clone(), encode);
    }
    let text = analysis["rewritten"]["sql"].as_str().unwrap_or_default().to_string();
    // The statement as it is sent, with the file it is in where the project has it named.
    let sent = analysis["source"].as_str().map(|source| sqlcommenter::tagged(&text, source, dialect));
    let statement = if sent.is_some() { quote!(__REYLO_SENT) } else { quote!(SQL) };
    let sent = sent.map(|sent| quote!(const __REYLO_SENT: &str = #sent;));
    let insert = (dialect == Dialect::Mysql).then(|| mysql_insert(analysis, &text, &params, params_partial)).flatten();
    let rewritten = insert.and_then(|(name, insert)| {
        // The rows are written once: the statement takes the columns they give, then binds them.
        let rows = encodes.insert(name, quote!(&__reylo_rows))?;
        let sql = if options.sqlx_0_8 { quote!(&__reylo_sql) } else { quote!(::reylo::sqlx::AssertSqlSafe(__reylo_sql)) };
        Some((quote!(let __reylo_rows = #rows; let __reylo_sql = #insert.sql(#statement, &__reylo_rows)?;), sql))
    });
    // Bound in the order the rewritten statement numbers them, a parameter written twice bound twice.
    let mut binds = Vec::new();
    let mut made = Vec::new();
    for name in &order {
        let encode = encodes.get(name).cloned().unwrap_or_else(|| {
            let field = field_ident(name, span).map(|f| quote!(#f)).unwrap_or_default();
            quote!(::core::clone::Clone::clone(&self.#field))
        });
        if on_ch {
            let ty = &param_types[name];
            binds.push(quote!(::reylo::__private::ch::Arg::new(#name, #ty, #encode)));
            continue;
        }
        if on_tokio || on_tds {
            let driver = if on_tokio { quote!(tokio) } else { quote!(tds) };
            let (value, ty) = (format_ident!("__reylo_bind_{}", made.len()), &param_types[name]);
            made.push(quote!(let #value = #encode;));
            binds.push(quote!(::reylo::__private::#driver::Arg::new(#name, #ty, &#value)));
            continue;
        }
        binds.push(encode);
    }

    let (before, sql) = rewritten.unwrap_or_else(|| (quote!(), statement.clone()));
    let cardinality = analysis["cardinality"].as_str();
    let (decode, methods) = if on_tokio {
        tokio_postgres::Runs { columns: &column_types, reads: &gets, values: &values, made: &made, args: &binds, statement: &statement, cardinality, expression, borrows }.tokens()
    } else if on_tds {
        let columns: Vec<_> = columns.iter().map(|column| column.name.as_str()).collect();
        let batch = !matches!(analysis["kind"].as_str(), Some("insert" | "update" | "delete" | "merge"));
        tiberius::Runs { columns: &columns, reads: &gets, values: &values, made: &made, args: &binds, statement: &statement, cardinality, expression, borrows, batch }.tokens()
    } else if on_ch {
        let columns: Vec<_> = columns.iter().map(|column| column.name.as_str()).collect();
        clickhouse::Runs { columns: &columns, types: &ch_types, locals: &ch_locals, values: &values, args: &binds, statement: &statement, cardinality, expression }.tokens()
    } else {
        let query = quote!(::reylo::sqlx::query::<#db>(#sql) #(.bind(#binds))*);
        // sqlx 0.8 binds a borrowed value for the life of the query, so a stream of rows lives no longer
        // than the text it was given.
        let outlives = (borrows && (!expression || options.sqlx_0_8)).then(|| quote!('a: 'e,));
        let receiver = if expression { quote!(self) } else { quote!(&self) };
        let (out, run, stream) = if columns.is_empty() {
            (quote!(u64), quote!(#before ::core::result::Result::Ok(#query.execute(db).await?.rows_affected())), quote!())
        } else {
            match cardinality {
                Some("one") => (quote!(Row), quote!(__reylo_decode(&::reylo::__private::exactly_one(#query.fetch(db), SQL).await?)), quote!()),
                Some("at_most_one") => (
                    quote!(::core::option::Option<Row>),
                    quote!(match ::reylo::__private::at_most_one(#query.fetch(db), SQL).await? {
                        ::core::option::Option::Some(row) => ::core::result::Result::Ok(::core::option::Option::Some(__reylo_decode(&row)?)),
                        ::core::option::Option::None => ::core::result::Result::Ok(::core::option::Option::None),
                    }),
                    quote!(),
                ),
                _ => (quote!(::std::vec::Vec<Row>), quote!(#query.fetch_all(db).await?.iter().map(__reylo_decode).collect()), quote! {
                    /// Runs the statement and hands its rows on one at a time, as they arrive.
                    #[allow(dead_code)]
                    pub fn stream<'e, 'c: 'e, E>(#receiver, db: E) -> ::reylo::__private::BoxStream<'e, ::reylo::sqlx::Result<Row>>
                    where
                        #outlives
                        E: 'e + ::reylo::sqlx::Executor<'c, Database = #db>,
                    {
                        ::reylo::__private::rows(#query.fetch(db), __reylo_decode)
                    }
                }),
            }
        };
        let decode = (!columns.is_empty()).then(|| {
            let names = columns.iter().map(|c| &c.name);
            // sqlx names a column it can't read by its place in the row.
            quote! {
                #[allow(clippy::useless_conversion)]
                fn __reylo_decode(row: &#db_row) -> ::core::result::Result<Row, ::reylo::sqlx::Error> {
                    let read = || -> ::core::result::Result<Row, ::reylo::sqlx::Error> {
                        let places = ::reylo::__private::places(row, &[#(#names),*])?;
                        #(#gets)*
                        ::core::result::Result::Ok(Row { #(#values,)* })
                    };
                    read().map_err(|error| ::reylo::__private::named(row, error))
                }
            }
        });
        let methods = quote! {
            /// Runs the statement on a pool, a connection or a transaction.
            #[allow(dead_code)]
            pub async fn run<'e, E>(#receiver, db: E) -> ::reylo::sqlx::Result<#out>
            where
                E: ::reylo::sqlx::Executor<'e, Database = #db>,
            {
                #run
            }
            #stream
        };
        (decode, methods)
    };

    let row = match (&overrides.row, columns.is_empty()) {
        (_, true) | (Some(RowOverride::Whole), _) => quote!(),
        (Some(RowOverride::Partial(p)), false) => {
            let (attrs, vis) = (&p.attrs, &p.vis);
            quote!(#(#attrs)* #vis struct Row { #(#fields,)* })
        }
        (None, false) => {
            let serialize = types.serialize.then(|| quote!(#[derive(::reylo::serde::Serialize)] #[serde(crate = "::reylo::serde")]));
            let compares = types.compares.then(|| quote!(#[derive(::core::cmp::PartialEq)]));
            quote! {
                /// One row of the statement's result.
                #[derive(::core::fmt::Debug, ::core::clone::Clone)]
                #compares
                #serialize
                pub struct Row { #(#fields,)* }
            }
        }
    };
    let lifetime = borrows.then(|| quote!(<'a>));
    let bound = clauses::Values { dialect, driver: options.driver, made: &made, args: &binds };
    // A clause runs with its query alone.
    let (decode, methods, clause) = match &target {
        Target::Clause(clause, id, ..) => (None, quote!(), Some(bound.clause(clause, id, analysis).ok_or_else(|| read("text"))?)),
        _ => (decode, quote!(impl #lifetime Params #lifetime { #methods }), None),
    };
    let params_decl = match params_partial {
        Some(p) => {
            let (attrs, vis) = (&p.attrs, &p.vis);
            if param_fields.is_empty() {
                quote!(#(#attrs)* #vis struct Params;)
            } else {
                quote!(#(#attrs)* #vis struct Params #lifetime { #(#param_fields,)* })
            }
        }
        None if param_fields.is_empty() => quote!(#[derive(::core::fmt::Debug, ::core::clone::Clone)] pub struct Params;),
        None => quote!(#[derive(::core::fmt::Debug, ::core::clone::Clone)] pub struct Params #lifetime { #(#param_fields,)* }),
    };
    let finished = types.finish(&overrides.taken)?;
    let nested = &finished.items;
    let converts = &conversions.tokens;
    let vector_binds = vector_binds.then(|| vector_bind_items(halfvec_binds));
    let vector_wire = finished.vector_wire.then(|| vector_wire_items(finished.halfvec_wire, features.nested_arrays));
    let declared_items = (!declared.is_empty()).then(declared_items);
    // What it returns, for one that returns no list.
    let single = match cardinality {
        _ if columns.is_empty() => Some("no rows"),
        Some("one") => Some("one row"),
        Some("at_most_one") => Some("one row at most"),
        _ => None,
    };
    let queryable = overrides.queryable.as_ref().map(|query| {
        if let Some(rows) = single {
            return query.refused(&format!("it returns {rows}, so run it as {}::Query", query.name), &overrides.used);
        }
        let source = analysis["source"].as_str().map_or_else(String::new, |source| format!(" {}", sqlcommenter::comment(source)));
        let names_list = !overrides.taken.contains("List") && !overrides.used.contains("List") && !finished.has("List");
        clauses::Module { query, values: bound, analysis, columns: &columns, fields: &list_fields, statement: &statement, source, names_list, used: &overrides.used }.items()
    });
    let tokens = quote! {
        #(#nested)*
        #(#converts)*
        #(#column_traits)*
        #vector_binds
        #vector_wire
        #declared_items
        #(#declared)*
        /// The statement, its parameters written as the database's own placeholders.
        #[allow(dead_code)]
        pub const SQL: &str = #text;
        #sent
        #doc
        #params_decl
        /// The query, built from its parameters and run with `run`: another name for `Params`,
        /// so that `get_user::Query { id: 2 }.run(&pool)` reads as the query it runs.
        #[allow(unused_imports)]
        pub use self::Params as Query;
        #row
        #decode
        #methods
        #clause
        #queryable
    };
    let mut tokens = finished.named(tokens);
    let called = match target {
        Target::Expression(args, inputs) => Some((args, inputs, quote!())),
        Target::Clause(_, _, args, inputs) => Some((args, inputs, quote!(.clause()))),
        Target::Module | Target::Shared => None,
    };
    if let Some((args, inputs, called)) = called {
        let (fields, mut values): (Vec<_>, Vec<_>) = arguments(args, &params, positional, span)?.into_iter().unzip();
        if !expression {
            for (field, value) in fields.iter().zip(&mut values) {
                let Some((_, shape)) = shapes.iter().find(|(name, _)| field == name) else { continue };
                // An enum of the clause's own takes each value of the query's, or of the crate's, by its text.
                if shape.enumeration().is_some() {
                    // One already cast, as another query's parameter takes it, has no type to be cast from.
                    let uncast = syn::parse2::<syn::ExprMethodCall>(value.clone()).ok().filter(|call| call.method == "cast" && call.args.is_empty() && call.turbofish.is_none());
                    let given = uncast.map_or_else(|| value.clone(), |call| { let receiver = &call.receiver; quote!(#receiver) });
                    *value = shape.map_leaves(given, &|v| quote!(::reylo::Enum::cast(#v)));
                } else if shape.is_text() {
                    *value = if matches!(shape, types::Shape::Option(_)) { kept_text_or_null(value.clone()) } else { kept_text(value.clone()) };
                } else if matches!(shape, types::Shape::Vec(inner) if matches!(**inner, types::Shape::Leaf { .. }) && inner.is_text()) {
                    let at = value.clone().into_iter().next().map_or(span, |token| token.span());
                    *value = quote_spanned!(at=> ::reylo::__private::ClauseTexts::texts(#value));
                }
            }
        }
        let vars: Vec<_> = (0..fields.len()).map(|i| format_ident!("__arg{}", i)).collect();
        // Evaluate the arguments outside the block. Its module can't shadow a caller's
        // path, and a temporary borrowed by .run() lives to the end of the statement.
        tokens = quote!(({
            mod __reylo_sql { #inputs #tokens }
            |#(#vars),*| __reylo_sql::Params { #(#fields: #vars,)* } #called
        })(#(#values),*));
    }
    Ok(Generated { tokens, shared: finished.shared })
}

/// The parameter whose rows a MySQL insert writes, where one of its members may be left out for its
/// column's default, and the insert (`reylo::__private::Insert`), which writes the statement again with
/// the columns a call gives: MySQL has no default to name inside a `select`, where Postgres's and
/// SQLite's statements hold a copy of it. A struct the module writes gives every member that may be null.
fn mysql_insert(analysis: &Value, text: &str, params: &[Param], declared: Option<&Partial>) -> Option<(String, TokenStream)> {
    use reylo_engine_core::types::Kind;
    let insert = analysis["structured"].as_array()?.first()?;
    let name = insert["name"].as_str()?;
    let (many, fields) = match &params.iter().find(|p| p.name == name)?.ty.kind {
        Kind::Struct(s) => (false, &s.fields),
        Kind::Array(a) => match &a.element.ty.kind {
            Kind::Struct(s) => (true, &s.fields),
            _ => return None,
        },
        _ => return None,
    };
    let own = declared.is_some_and(|p| p.fields.iter().any(|f| f.name == name));
    if !fields.iter().any(|f| f.optional && (own || !f.nullable)) {
        return None;
    }
    let members = fields.iter().map(|f| {
        let (name, optional) = (&f.name, f.optional);
        quote!((#name, #optional))
    });
    // The last first, so that a list written again moves none that is still to be.
    let mut lists: Vec<reylo_engine_core::structured::List> = serde_json::from_value(insert["lists"].clone()).ok()?;
    lists.sort_by_key(|list| std::cmp::Reverse(list.start));
    debug_assert!(lists.iter().all(|list| text.get(list.start..list.end) == Some(&list.entries.join(", "))), "{lists:?} in {text}");
    let lists = lists.iter().map(|list| {
        let (start, end, entries) = (proc_macro2::Literal::usize_unsuffixed(list.start), proc_macro2::Literal::usize_unsuffixed(list.end), &list.entries);
        quote!((#start, #end, &[#(#entries),*]))
    });
    Some((name.to_string(), quote!(::reylo::__private::Insert { name: #name, many: #many, members: &[#(#members),*], lists: &[#(#lists),*] })))
}

/// What a field of `Row` or `Params` carries before its name: the crate's own attributes where it
/// declares the field, else the comment the database keeps on its column.
fn field_attrs(own: Option<&PartialField>, comment: Option<&str>) -> (TokenStream, syn::Visibility) {
    match own {
        Some(own) => {
            let attrs = &own.attrs;
            (quote!(#(#attrs)*), own.vis.clone())
        }
        None => (names::docs(comment), syn::parse_quote!(pub)),
    }
}

/// The functions between the module's enums and the crate's own: one each way per pair, each an
/// exhaustive `match` on the variants' names, so a variant the crate's enum lacks, or one it has
/// beyond the database's values, fails to compile.
#[derive(Default)]
struct Conversions {
    tokens: Vec<TokenStream>,
    made: Vec<(String, String, Ident, Ident)>,
}

impl Conversions {
    /// The functions from the module's enum `e` to `written`, the crate's, and back.
    fn between(&mut self, e: &types::EnumRef, written: &syn::Type) -> syn::Result<(Ident, Ident)> {
        let key = (e.ident.to_string(), quote!(#written).to_string());
        if let Some((_, _, into, from)) = self.made.iter().find(|(a, b, _, _)| (a, b) == (&key.0, &key.1)) {
            return Ok((into.clone(), from.clone()));
        }
        let syn::Type::Path(path) = written else {
            return Err(syn::Error::new_spanned(written, "the field holds a database enum: name the crate's own enum, as `crate::jobs::JobStatus`"));
        };
        if path.qself.is_some() {
            return Err(syn::Error::new_spanned(written, "the field holds a database enum: name the crate's own enum by its path, as `crate::jobs::JobStatus`"));
        }
        let n = self.made.len();
        let (into, from) = (format_ident!("__reylo_into_{}", n), format_ident!("__reylo_from_{}", n));
        let ours = &e.ident;
        let variants: Vec<Ident> = names::variants(&e.labels).iter().map(|v| format_ident!("{}", v)).collect();
        let span = syn::spanned::Spanned::span(written);
        let theirs: Vec<TokenStream> = variants.iter().map(|v| quote_spanned!(span=> #path::#v)).collect();
        self.tokens.push(quote! {
            #[allow(dead_code)]
            fn #into(value: #ours) -> #written {
                match value { #(#ours::#variants => #theirs,)* }
            }
            #[allow(dead_code)]
            fn #from(value: &#written) -> #ours {
                match value { #(#theirs => #ours::#variants,)* }
            }
        });
        self.made.push((key.0, key.1, into.clone(), from.clone()));
        Ok((into, from))
    }
}

/// The codec a `Params` field the crate declares for a vector or a halfvec parameter converts through
/// (`declared_param`): for a vector parameter (`__ReyloVectorKind`) the crate's own `pgvector::Vector`,
/// a `Vec<f32>` or text, and for a halfvec one (`__ReyloHalfVectorKind`) its `pgvector::HalfVector` or
/// text, each bound as the parameter's own type, a text read as pgvector reads it. It is written in the
/// module, against the crate's own `pgvector`, since reylo depends on no version of it; the halfvec's
/// only where a statement binds one, since the pgvector crate has `HalfVector` only with its halfvec
/// feature.
fn vector_bind_items(halfvec: bool) -> TokenStream {
    let halfvec = halfvec.then(|| {
        quote! {
            impl __ReyloVectorCodec<__ReyloHalfVectorKind> for ::pgvector::HalfVector {
                type Bound = ::reylo::__private::PgHalfVector;
                fn bound(&self) -> Self::Bound {
                    ::reylo::__private::PgHalfVector(self.to_vec())
                }
            }
            impl __ReyloVectorCodec<__ReyloHalfVectorKind> for ::std::string::String {
                type Bound = ::reylo::__private::PgHalfVectorText;
                fn bound(&self) -> Self::Bound {
                    ::reylo::__private::PgHalfVectorText(::core::clone::Clone::clone(self))
                }
            }
            impl __ReyloVectorCodec<__ReyloHalfVectorKind> for &str {
                type Bound = ::reylo::__private::PgHalfVectorText;
                fn bound(&self) -> Self::Bound {
                    ::reylo::__private::PgHalfVectorText(::std::string::ToString::to_string(*self))
                }
            }
        }
    });
    quote! {
        #halfvec
        #[doc(hidden)]
        #[allow(dead_code)]
        struct __ReyloVectorKind;
        #[doc(hidden)]
        #[allow(dead_code)]
        struct __ReyloHalfVectorKind;
        #[doc(hidden)]
        trait __ReyloVectorCodec<K> {
            type Bound;
            fn bound(&self) -> Self::Bound;
        }
        impl __ReyloVectorCodec<__ReyloVectorKind> for ::pgvector::Vector {
            type Bound = ::reylo::__private::PgVector;
            fn bound(&self) -> Self::Bound {
                ::reylo::__private::PgVector(self.to_vec())
            }
        }
        // A vector's values as they are, which no operator of pgvector's takes as a `real[]`.
        impl __ReyloVectorCodec<__ReyloVectorKind> for ::std::vec::Vec<f32> {
            type Bound = ::reylo::__private::PgVector;
            fn bound(&self) -> Self::Bound {
                ::reylo::__private::PgVector(::core::clone::Clone::clone(self))
            }
        }
        impl __ReyloVectorCodec<__ReyloVectorKind> for ::std::string::String {
            type Bound = ::reylo::__private::PgVectorText;
            fn bound(&self) -> Self::Bound {
                ::reylo::__private::PgVectorText(::core::clone::Clone::clone(self))
            }
        }
        impl __ReyloVectorCodec<__ReyloVectorKind> for &str {
            type Bound = ::reylo::__private::PgVectorText;
            fn bound(&self) -> Self::Bound {
                ::reylo::__private::PgVectorText(::std::string::ToString::to_string(*self))
            }
        }
    }
}

/// The serializer helper for a `pgvector::Vector` or `pgvector::HalfVector` field inside a
/// generated `::row`/`::rows` struct, emitted against the crate's own `pgvector` since `reylo`
/// depends on no version of it and cannot rely on `pgvector`'s optional `serde` feature.
fn vector_wire_items(halfvec: bool, nested: bool) -> TokenStream {
    let halfvec = halfvec.then(|| {
        quote! {
            impl __ReyloPgVectorWire for ::pgvector::HalfVector {
                fn serialize_wire<S: ::reylo::serde::Serializer>(&self, s: S) -> ::core::result::Result<S::Ok, S::Error> {
                    ::reylo::__private::pg_f16_vector(&self.to_vec(), s)
                }
            }
        }
    });
    let nested = nested.then(|| {
        quote! {
            impl<T: __ReyloPgVectorWire> __ReyloPgVectorWire for ::reylo::Nested<T> {
                fn serialize_wire<S: ::reylo::serde::Serializer>(&self, s: S) -> ::core::result::Result<S::Ok, S::Error> {
                    match self {
                        ::reylo::Nested::List(v) => v.serialize_wire(s),
                        ::reylo::Nested::Item(v) => v.serialize_wire(s),
                    }
                }
            }
        }
    });
    quote! {
        #[doc(hidden)]
        #[allow(dead_code)]
        trait __ReyloPgVectorWire {
            fn serialize_wire<S: ::reylo::serde::Serializer>(&self, s: S) -> ::core::result::Result<S::Ok, S::Error>;
        }
        impl __ReyloPgVectorWire for ::pgvector::Vector {
            fn serialize_wire<S: ::reylo::serde::Serializer>(&self, s: S) -> ::core::result::Result<S::Ok, S::Error> {
                ::reylo::__private::pg_f32_vector(&self.to_vec(), s)
            }
        }
        #halfvec
        #nested
        impl<T: __ReyloPgVectorWire> __ReyloPgVectorWire for ::core::option::Option<T> {
            fn serialize_wire<S: ::reylo::serde::Serializer>(&self, s: S) -> ::core::result::Result<S::Ok, S::Error> {
                match self {
                    ::core::option::Option::Some(v) => v.serialize_wire(s),
                    ::core::option::Option::None => s.serialize_none(),
                }
            }
        }
        impl<T: __ReyloPgVectorWire> __ReyloPgVectorWire for ::std::vec::Vec<T> {
            fn serialize_wire<S: ::reylo::serde::Serializer>(&self, s: S) -> ::core::result::Result<S::Ok, S::Error> {
                use ::reylo::serde::ser::SerializeSeq;
                struct Ref<'a, U>(&'a U);
                impl<U: __ReyloPgVectorWire> ::reylo::serde::Serialize for Ref<'_, U> {
                    fn serialize<S: ::reylo::serde::Serializer>(&self, s: S) -> ::core::result::Result<S::Ok, S::Error> {
                        self.0.serialize_wire(s)
                    }
                }
                let mut seq = s.serialize_seq(::core::option::Option::Some(self.len()))?;
                for item in self {
                    seq.serialize_element(&Ref(item))?;
                }
                seq.end()
            }
        }
        #[doc(hidden)]
        #[allow(dead_code)]
        fn __reylo_pg_vector_wire<T: __ReyloPgVectorWire, S: ::reylo::serde::Serializer>(v: &T, s: S) -> ::core::result::Result<S::Ok, S::Error> {
            v.serialize_wire(s)
        }
    }
}

/// Rust reads `on_unimplemented` as a format string. Braces in a type such as `json { id: int64 }`
/// are literal; only the field's type at the end is a placeholder for rustc.
fn type_mismatch(description: String) -> String {
    let mut message = description.replace('{', "{{").replace('}', "}}");
    message.push_str(" `{Self}`");
    message
}

/// The trait a field of the crate's own row takes `column` through, from `ty`, the column's own Rust
/// type: implemented for each type `ty` converts into with `Into`, and refusing any other with one
/// message naming the column, its type and the field's, where Rust's own would name neither. Where
/// the column may hold a UUID (`needs_feature`), the message says which feature of reylo's reads one.
fn column_into(ident: &Ident, column: &Column, ty: &TokenStream, needs_feature: bool) -> TokenStream {
    let refusal = column_refusal(column, ty, needs_feature.then_some(", with reylo's `uuid` feature"));
    quote! {
        #refusal
        trait #ident {
            fn __reylo_from(value: #ty) -> Self;
        }
        #[diagnostic::do_not_recommend]
        impl<__Field> #ident for __Field
        where
            #ty: ::core::convert::Into<__Field>,
        {
            fn __reylo_from(value: #ty) -> __Field {
                ::core::convert::Into::into(value)
            }
        }
    }
}

/// The driver's row a column is read from, where each column is in it, the driver's `Result`, and the
/// function that makes a `Uuid` of a column's bytes or text.
struct RowFrom {
    row: TokenStream,
    places: TokenStream,
    result: TokenStream,
    uuid: TokenStream,
}

/// [`column_into`] where the column's bytes or text may be a UUID, read by `read`: a field declared a
/// `Uuid` is the one the column holds. Nothing in the schema says which column holds UUIDs, so the
/// field does. No other fallible conversion is taken, so that an `i32` field over a `bigint` fails to
/// compile, not to run. The trait's parameter tells its two impls apart, which Rust would otherwise
/// take to overlap: a field's type picks the one that holds for it, since no bytes and no text convert
/// into a `Uuid` with `Into`. A SQLite column stores either form whatever its declared type, as sqlx
/// writes a `Uuid`'s bytes into a `TEXT` column, so there the value is read as it is stored.
fn column_or_uuid(ident: &Ident, column: &Column, ty: &TokenStream, dialect: Dialect, from: &RowFrom, place: &TokenStream, read: TokenStream) -> TokenStream {
    let RowFrom { row: db_row, places, result, uuid } = from;
    let refusal = column_refusal(column, ty, Some(""));
    let name = &column.name;
    let one = quote!(::reylo::__private::Uuid);
    let optional = quote!(::core::option::Option<#one>);
    let held = match dialect {
        Dialect::Sqlite => {
            let stored = quote!(::reylo::__private::StoredUuid);
            let stored = if column.nullable { quote!(::core::option::Option<#stored>) } else { stored };
            quote!(::reylo::sqlx::Row::try_get::<#stored, _>(row, #place))
        }
        _ => quote!(<Self as #ident<#one>>::__reylo_read(row, places)),
    };
    let uuid = quote!(#uuid(#held, #name, SQL));
    let impls = if column.nullable {
        vec![(&optional, uuid)]
    } else {
        vec![(&one, uuid.clone()), (&optional, quote!(#uuid.map(::core::option::Option::Some)))]
    };
    let impls = impls.into_iter().map(|(field, uuid)| {
        quote! {
            #[diagnostic::do_not_recommend]
            impl #ident<#one> for #field {
                fn __reylo_from(row: &#db_row, places: &#places) -> #result<Self> {
                    #uuid
                }
            }
        }
    });
    quote! {
        #refusal
        trait #ident<__Via>: ::core::marker::Sized {
            fn __reylo_read(row: &#db_row, places: &#places) -> #result<#ty> {
                #read
            }
            fn __reylo_from(row: &#db_row, places: &#places) -> #result<Self>;
        }
        #[diagnostic::do_not_recommend]
        impl<__Field> #ident<()> for __Field
        where
            #ty: ::core::convert::Into<__Field>,
        {
            fn __reylo_from(row: &#db_row, places: &#places) -> #result<__Field> {
                ::core::result::Result::Ok(::core::convert::Into::into(<Self as #ident<()>>::__reylo_read(row, places)?))
            }
        }
        #(#impls)*
    }
}

/// What the compiler says of a field `column`, of the Rust type `ty`, does not convert into. `uuid` is
/// what a `Uuid` field needs, where the column may hold one.
fn column_refusal(column: &Column, ty: &TokenStream, uuid: Option<&str>) -> TokenStream {
    let shown = ty.to_string().replace(' ', "").replace("::reylo::sqlx::types::", "").replace("::reylo::tokio_postgres::types::", "").replace("::reylo::tiberius::types::", "").replace("::reylo::clickhouse::types::", "").replace("::std::string::", "").replace("::std::vec::", "").replace("::core::option::", "");
    // A type the module itself declares (a built JSON object's struct) is named only once the
    // module's names are settled, after this message is written: say the column's own type instead.
    let reads = if shown.contains("__reylo") { format!("is {}", column.ty.label.as_deref().map_or_else(|| column.ty.short(), String::from)) } else { format!("reads as `{shown}`") };
    let (message, note, one) = if column.nullable {
        (
            format!("the column `{}` may be null, and {reads}, which doesn't convert into", column.name),
            "a field takes a column that may be null as an `Option`, or as a value once the statement makes it non-null, as with `coalesce` or a `where … is not null` filter",
            "an `Option<Uuid>`",
        )
    } else {
        (format!("the column `{}` {reads}, which doesn't convert into", column.name), "a field of the crate's own `Row` takes its column through `Into`", "a `Uuid`")
    };
    let message = type_mismatch(message);
    let note = uuid.map_or_else(|| note.to_string(), |needs| format!("{note}; a column that holds UUIDs can be {one} field{needs}"));
    quote! {
        #[doc(hidden)]
        #[diagnostic::on_unimplemented(message = #message, note = #note)]
    }
}

/// The trait a field the crate declares for `param` is bound through: implemented for each type whose
/// value converts into the parameter's own type, leaf by leaf (`bind_declared`), and refusing any
/// other with one message naming the parameter, its type and the field's. An integer, a date or
/// text converts with `Into`, into the Rust type the module writes for it (text into a `String`);
/// JSON takes any value serde writes, as sqlx's `Json`; a cidr converts into its network type
/// and is declared a cidr; a vector or a halfvec goes through reylo's codec. With the codec the
/// parameter's kind takes, for `vector_bind_items`.
fn declared_param(index: usize, param: &Param, shape: &types::Shape, borrowed: bool, text: bool, check: Option<&types::JsonCheck>, json: &TokenStream) -> (TokenStream, Option<types::Codec>) {
    let ident = format_ident!("__ReyloParam{}", index);
    let (ty, leaf) = shape.innermost();
    let ty = if borrowed { quote!(::std::string::String) } else { ty.clone() };
    let shown = ty.to_string().replace(' ', "").replace("::reylo::sqlx::types::", "").replace("::reylo::tokio_postgres::types::", "").replace("::reylo::tiberius::types::", "").replace("::reylo::clickhouse::types::", "").replace("::std::string::", "").replace("::std::vec::", "");
    // An array type by its element's name, as Postgres writes it: `_text` as `text[]`.
    let sql = match leaf {
        types::Leaf::Structured { many: true } => "a list of rows".to_string(),
        types::Leaf::Structured { many: false } => "a row".to_string(),
        _ => match param.ty.label.as_deref() {
            Some(label) => match label.rsplit_once('.') {
                Some((schema, name)) if name.starts_with('_') => format!("{schema}.{}[]", &name[1..]),
                None if label.starts_with('_') => format!("{}[]", &label[1..]),
                _ => label.to_string(),
            },
            None => param.ty.short(),
        },
    };
    let name = &param.name;
    let (accepts, codec, body) = match leaf {
        types::Leaf::Via(codec) => {
            let (kind, accepts) = match codec {
                types::Codec::Vector => (quote!(__ReyloVectorKind), "a `pgvector::Vector`, a `Vec<f32>` or its text".to_string()),
                types::Codec::HalfVector => (quote!(__ReyloHalfVectorKind), "a `pgvector::HalfVector` or its text".to_string()),
            };
            let body = quote! {
                impl<T: __ReyloVectorCodec<#kind>> #ident for T {
                    type Bound = <T as __ReyloVectorCodec<#kind>>::Bound;
                    fn bound(&self) -> Self::Bound {
                        <T as __ReyloVectorCodec<#kind>>::bound(self)
                    }
                }
            };
            (accepts, Some(*codec), body)
        }
        types::Leaf::Json(_) if check.is_some() => {
            let value = check.map(|check| check.value(quote!(self), json));
            let body = quote! {
                impl<T: ::reylo::serde::Serialize> #ident for T {
                    type Bound = #json<::reylo::__private::Checked>;
                    fn bound(&self) -> Self::Bound {
                        #value
                    }
                }
            };
            ("a value serde writes".to_string(), None, body)
        }
        types::Leaf::Json(_) => {
            let body = quote! {
                impl<T: ::reylo::serde::Serialize> #ident for T {
                    type Bound = #json<::reylo::__private::Checked>;
                    fn bound(&self) -> Self::Bound {
                        #json(::reylo::__private::written(#name, self))
                    }
                }
            };
            ("a value serde writes".to_string(), None, body)
        }
        types::Leaf::Declared(wrapper) => {
            let body = quote! {
                impl<T: ::core::clone::Clone + ::core::convert::Into<#ty>> #ident for T {
                    type Bound = #wrapper<#ty>;
                    fn bound(&self) -> Self::Bound {
                        #wrapper(::core::convert::Into::into(::core::clone::Clone::clone(self)))
                    }
                }
            };
            (format!("a `Clone` type that converts into `{shown}`"), None, body)
        }
        types::Leaf::Codec { ty: wrapper_ty, ctor: wrapper_ctor } => {
            let body = quote! {
                impl<T: ::core::clone::Clone + ::core::convert::Into<#ty>> #ident for T {
                    type Bound = #wrapper_ty;
                    fn bound(&self) -> Self::Bound {
                        #wrapper_ctor(::core::convert::Into::into(::core::clone::Clone::clone(self)))
                    }
                }
            };
            (format!("a `Clone` type that converts into `{shown}`"), None, body)
        }
        types::Leaf::Structured { many: false } => {
            let text = check.map_or_else(|| quote!(::reylo::__private::json_text(self)), |check| check.value(quote!(self), json));
            let body = quote! {
                impl<T: ::reylo::serde::Serialize> #ident for T {
                    type Bound = ::reylo::__private::JsonText;
                    fn bound(&self) -> Self::Bound {
                        #text
                    }
                }
            };
            ("a value serde writes".to_string(), None, body)
        }
        types::Leaf::Structured { many: true } => {
            let text = check.map_or_else(|| quote!(::reylo::__private::json_text(self)), |check| check.value(quote!(self), json));
            let body = quote! {
                impl<T: ::reylo::serde::Serialize> #ident for ::std::vec::Vec<T> {
                    type Bound = ::reylo::__private::JsonText;
                    fn bound(&self) -> Self::Bound {
                        #text
                    }
                }
            };
            ("a `Vec` of values serde writes".to_string(), None, body)
        }
        _ if text => {
            let body = quote! {
                impl<T: ::reylo::Enum> #ident for T {
                    type Bound = ::std::string::String;
                    fn bound(&self) -> Self::Bound {
                        ::std::string::String::from(::reylo::Enum::label(*self))
                    }
                }
            };
            ("a `Clone` type that converts into `String`, or a Reylo enum".to_string(), None, body)
        }
        _ => {
            let body = quote! {
                impl<T: ::core::clone::Clone + ::core::convert::Into<#ty>> #ident for T {
                    type Bound = #ty;
                    fn bound(&self) -> Self::Bound {
                        ::core::convert::Into::into(::core::clone::Clone::clone(self))
                    }
                }
            };
            (format!("a `Clone` type that converts into `{shown}`"), None, body)
        }
    };
    let message = type_mismatch(format!("the parameter `{}` is {sql}, and takes {accepts}, not", param.name));
    let text = text.then(|| text_param(index));
    let item = quote! {
        #[doc(hidden)]
        #[diagnostic::on_unimplemented(message = #message)]
        trait #ident {
            type Bound;
            fn bound(&self) -> Self::Bound;
        }
        #[diagnostic::do_not_recommend]
        #body
        #text
    };
    (item, codec)
}

/// A Reylo enum may already convert into a different string. Keep binding that string: method
/// resolution tries the impl for `&__ReyloTextN` before the inherent method of `__ReyloTextN`.
/// The latter binds an enum as its label and reports other types with the parameter's own message.
fn text_param(index: usize) -> TokenStream {
    let text = format_ident!("__ReyloText{}", index);
    let into = format_ident!("__ReyloTextInto{}", index);
    let param = format_ident!("__ReyloParam{}", index);
    quote! {
        #[doc(hidden)]
        #[allow(dead_code)]
        struct #text<'v, T>(&'v T);
        #[doc(hidden)]
        #[allow(dead_code)]
        trait #into {
            fn reylo_text(&self) -> ::std::string::String;
        }
        impl<T: ::core::clone::Clone + ::core::convert::Into<::std::string::String>> #into for &#text<'_, T> {
            fn reylo_text(&self) -> ::std::string::String {
                ::core::convert::Into::into(::core::clone::Clone::clone(self.0))
            }
        }
        impl<T> #text<'_, T> {
            #[allow(dead_code)]
            fn reylo_text(&self) -> ::std::string::String
            where
                T: #param<Bound = ::std::string::String>,
            {
                #param::bound(self.0)
            }
        }
    }
}

/// `v`, a reference to the value of a field the crate declares for the parameter `name` of `shape`,
/// bound as the shape the analysis gives it, never as the field's type is spelled, so that an alias
/// binds as what it names. Each array is one through a trait the module holds for it, which a value
/// that is no `Vec` fails; each value the parameter may hold as NULL, and each array's element, takes
/// an `Option` or a value alone (`__ReyloAt`, which tells them apart by the type the compiler
/// resolved); each value at the bottom converts through the parameter's trait (`declared_param`).
fn bind_declared(index: usize, name: &str, shape: &types::Shape, v: TokenStream, depth: usize, items: &mut Vec<TokenStream>, text: bool) -> TokenStream {
    let maybe = |inner: TokenStream| quote!((&&__ReyloAt(#v)).reylo_at().map(|v| #inner));
    match shape {
        types::Shape::Option(s) => maybe(bind_declared(index, name, s, quote!(v), depth, items, text)),
        types::Shape::Vec(element) | types::Shape::Nested(element) => {
            let array = format_ident!("__ReyloArray{}_{}", index, depth);
            items.push(nesting(index, name, depth, shape));
            let inner = bind_declared(index, name, element, quote!(v), depth + 1, items, text);
            let element = match &**element {
                types::Shape::Option(_) => inner,
                _ => quote!((&&__ReyloAt(v)).reylo_at().map(|v| #inner)),
            };
            each(shape, quote!(#array::items(#v)), element)
        }
        types::Shape::Set(element) => {
            let array = format_ident!("__ReyloArray{}_{}", index, depth);
            items.push(nesting(index, name, depth, shape));
            let inner = bind_declared(index, name, element, quote!(v), depth + 1, items, text);
            quote!(::reylo::__private::set_text(#array::items(#v).iter().map(|v| #inner)))
        }
        // Text keeps the field's own conversion before falling back to an enum label.
        types::Shape::Leaf { .. } if text => {
            let ident = format_ident!("__ReyloText{}", index);
            quote!((&&#ident(#v)).reylo_text())
        }
        types::Shape::Leaf { .. } => {
            let ident = format_ident!("__ReyloParam{}", index);
            quote!(#ident::bound(#v))
        }
    }
}

/// The crate's enum a field declared for the enum parameter `name` of `shape` holds, as an alias the
/// module writes, `__ReyloEnumN`, named through a trait for each `Option` and `Vec` of the shape: so an
/// alias of an array of it names it too, and a field of another shape fails, naming the parameter.
fn enum_of(index: usize, name: &str, shape: &types::Shape, written: &syn::Type, items: &mut Vec<TokenStream>) -> syn::Type {
    let mut ty = quote!(#written);
    let mut level = shape;
    let mut depth = 0;
    loop {
        match level {
            types::Shape::Option(inner) => {
                items.push(nesting(index, name, depth, level));
                let option = format_ident!("__ReyloOption{}_{}", index, depth);
                ty = quote!(<#ty as #option>::Inner);
                level = inner;
            }
            types::Shape::Vec(inner) | types::Shape::Nested(inner) | types::Shape::Set(inner) => {
                items.push(nesting(index, name, depth, level));
                let array = format_ident!("__ReyloArray{}_{}", index, depth);
                ty = quote!(<#ty as #array>::Item);
                level = inner;
            }
            types::Shape::Leaf { .. } => break,
        }
        depth += 1;
    }
    let alias = Ident::new(&format!("__ReyloEnum{index}"), syn::spanned::Spanned::span(written));
    items.push(quote!(#[doc(hidden)] #[allow(dead_code)] type #alias = #ty;));
    syn::parse_quote!(#alias)
}

/// Each element of the array `items`, of `shape`, as `element` binds it from `v`.
fn each(shape: &types::Shape, items: TokenStream, element: TokenStream) -> TokenStream {
    match shape {
        types::Shape::Nested(_) => quote!(::reylo::__private::BindNested(::reylo::__private::nest_ref(#items, &mut |v| #element))),
        _ => quote!(#items.iter().map(|v| #element).collect::<::std::vec::Vec<_>>()),
    }
}

/// The trait a field's array or `Option` at `depth` of the parameter `name`, of `shape` there, is read through,
/// which a value of another shape fails with the parameter's message.
fn nesting(index: usize, name: &str, depth: usize, shape: &types::Shape) -> TokenStream {
    let array = match shape {
        types::Shape::Vec(_) => Some(("is an array, and takes a `Vec`", quote!(T))),
        types::Shape::Nested(_) => Some(("is an array of any number of dimensions, and takes a `Vec<reylo::Nested<…>>`", quote!(::reylo::Nested<T>))),
        types::Shape::Set(_) => Some(("is a SET, and takes a `Vec`", quote!(T))),
        types::Shape::Option(_) | types::Shape::Leaf { .. } => None,
    };
    if let Some((takes, held)) = array {
        let ident = format_ident!("__ReyloArray{}_{}", index, depth);
        let message = type_mismatch(format!("the parameter `{name}` {takes}, not"));
        quote! {
            #[doc(hidden)]
            #[diagnostic::on_unimplemented(message = #message)]
            trait #ident {
                type Item;
                type Held;
                fn items(&self) -> &[Self::Held];
            }
            impl<T> #ident for ::std::vec::Vec<#held> {
                type Item = T;
                type Held = #held;
                fn items(&self) -> &[#held] {
                    self
                }
            }
        }
    } else {
        let ident = format_ident!("__ReyloOption{}_{}", index, depth);
        let message = type_mismatch(format!("the parameter `{name}` may be null, and takes an `Option`, not"));
        quote! {
            #[doc(hidden)]
            #[diagnostic::on_unimplemented(message = #message)]
            trait #ident {
                type Inner;
                fn value(&self) -> ::core::option::Option<&Self::Inner>;
            }
            impl<T> #ident for ::core::option::Option<T> {
                type Inner = T;
                fn value(&self) -> ::core::option::Option<&T> {
                    self.as_ref()
                }
            }
        }
    }
}

/// `v`, a reference to an enum field's value, bound by the analysis's `shape` through the traits
/// `enum_of` wrote, each value at the bottom through `convert`.
fn bind_shape(index: usize, shape: &types::Shape, v: TokenStream, depth: usize, convert: &dyn Fn(TokenStream) -> TokenStream) -> TokenStream {
    match shape {
        types::Shape::Option(inner) => {
            let option = format_ident!("__ReyloOption{}_{}", index, depth);
            let inner = bind_shape(index, inner, quote!(v), depth + 1, convert);
            quote!(#option::value(#v).map(|v| #inner))
        }
        types::Shape::Vec(inner) | types::Shape::Nested(inner) => {
            let array = format_ident!("__ReyloArray{}_{}", index, depth);
            let inner = bind_shape(index, inner, quote!(v), depth + 1, convert);
            each(shape, quote!(#array::items(#v)), inner)
        }
        types::Shape::Set(inner) => {
            let array = format_ident!("__ReyloArray{}_{}", index, depth);
            let inner = bind_shape(index, inner, quote!(v), depth + 1, convert);
            quote!(::reylo::__private::set_text(#array::items(#v).iter().map(|v| #inner)))
        }
        types::Shape::Leaf { .. } => convert(v),
    }
}

/// The items a declared field's value is told apart by, an `Option` or a value alone, by the type the
/// compiler resolved for it (an alias included): `(&&__ReyloAt(v)).reylo_at()` takes the first impl
/// where `v` is a reference to an `Option`, and the second otherwise, each giving an `Option` of a
/// reference to the value. They carry no bound, so a value the parameter can't take fails where it
/// converts, with the parameter's own message.
fn declared_items() -> TokenStream {
    quote! {
        #[doc(hidden)]
        struct __ReyloAt<'a, T: ?::core::marker::Sized>(&'a T);
        #[doc(hidden)]
        trait __ReyloAtSome<'a, X> {
            fn reylo_at(self) -> ::core::option::Option<&'a X>;
        }
        impl<'a, X> __ReyloAtSome<'a, X> for &&__ReyloAt<'a, ::core::option::Option<X>> {
            fn reylo_at(self) -> ::core::option::Option<&'a X> {
                self.0.as_ref()
            }
        }
        #[doc(hidden)]
        trait __ReyloAtOne<'a, X: ?::core::marker::Sized> {
            fn reylo_at(self) -> ::core::option::Option<&'a X>;
        }
        impl<'a, X: ?::core::marker::Sized> __ReyloAtOne<'a, X> for &__ReyloAt<'a, X> {
            fn reylo_at(self) -> ::core::option::Option<&'a X> {
                ::core::option::Option::Some(self.0)
            }
        }
    }
}

/// An error at each field of `own` that names nothing the statement has.
fn check_names<'a>(own: &Partial, known: impl Iterator<Item = &'a str>, what: &str, hint: &str) -> syn::Result<()> {
    let known: Vec<&str> = known.collect();
    let mut errors: Option<syn::Error> = None;
    for field in &own.fields {
        if !known.contains(&field.name.as_str()) {
            let listed = if known.is_empty() { format!("the statement has no {what}") } else { format!("its {what}s are {}", known.join(", ")) };
            let error = syn::Error::new_spanned(&field.ty, format!("`{}` is not {hint}: {listed}", field.name));
            match &mut errors {
                Some(e) => e.combine(error),
                None => errors = Some(error),
            }
        }
    }
    errors.map_or(Ok(()), Err)
}

/// The stand-ins for a statement that cannot be typed, so that items written beside them add no
/// errors of their own: none where the crate's own item stands in for one.
#[doc(hidden)]
pub fn stand_ins(overrides: &Overrides) -> TokenStream {
    let row = (!matches!(overrides.row, Some(RowOverride::Whole))).then(|| quote!(pub struct Row {}));
    quote!(pub struct Params {} pub use self::Params as Query; #row)
}

/// A column's or a parameter's name as a Rust field.
#[doc(hidden)]
pub fn field_ident(name: &str, span: Span) -> syn::Result<Ident> {
    use syn::ext::IdentExt;
    let named = |ident: &Ident| *ident == name && !name.starts_with("r#");
    // Rust 2024 reserves `gen`, which syn still reads as an identifier.
    if let Some(ident) = syn::parse_str::<Ident>(name).ok().filter(|ident| named(ident) && name != "gen") {
        return Ok(ident);
    }
    // `self`, `Self`, `super`, `crate` and `_` are keywords no raw identifier can be.
    let keyword = syn::parse::Parser::parse_str(Ident::parse_any, name).is_ok_and(|ident| named(&ident));
    if !keyword || matches!(name, "self" | "Self" | "super" | "crate" | "_") {
        return Err(syn::Error::new(span, format!("the column {name:?} is no Rust name: give it one with `as`")));
    }
    Ok(Ident::new_raw(name, span))
}

#[cfg(test)]
mod tests {
    use super::field_ident;
    use proc_macro2::Span;

    /// Every public path starts at an item of this file, so docs.rs shows a build script's API alone
    /// where each other item here is hidden.
    #[test]
    fn only_a_build_scripts_api_is_documented() {
        let (mut shown, mut hidden) = (Vec::new(), false);
        for line in include_str!("lib.rs").lines() {
            if line.starts_with("pub ") && !hidden {
                shown.push(line);
            }
            hidden = line == "#[doc(hidden)]" || hidden && (line.starts_with("#[") || line.starts_with("///"));
        }
        assert_eq!(shown, ["pub use builder::{rust_clickhouse, rust_sqlx, rust_tiberius, rust_tokio_postgres, RustClickhouse, RustSqlx, RustTiberius, RustTokioPostgres};"], "mark an item for Reylo's own crates #[doc(hidden)]");
    }

    #[test]
    fn a_mysql_statement_with_pipes_is_refused() {
        let has_pipes = |sql: &str, mode: serde_json::Value| super::has_pipes(&serde_json::json!({ "rewritten": { "sql": sql }, "sqlMode": mode }));
        for sql in ["select a || b as c from t", "select id from t where a||?", "select '' || 'x'"] {
            assert!(has_pipes(sql, serde_json::json!(null)), "{sql}");
        }
        for sql in ["select a or b as c from t", "select '||', `||` from t -- a || b", "select 1 | 2 /* || */"] {
            assert!(!has_pipes(sql, serde_json::json!(null)), "{sql}");
        }
        // A backslash that ends a string escapes its quote, but in a session with NO_BACKSLASH_ESCAPES.
        let path = r"update t set a = 1 || 0 where path = 'C:\' or path = ' || '";
        assert!(has_pipes(path, serde_json::json!({ "backslashEscapes": false, "ansiQuotes": false })));
        assert!(!has_pipes(r"select 'C:\' as path, '||' as c", serde_json::json!({ "backslashEscapes": false, "ansiQuotes": false })));
        assert!(!has_pipes(r"select '\' || ' as c", serde_json::json!({ "backslashEscapes": true, "ansiQuotes": false })));
        let analysis = serde_json::json!({ "style": "named", "columns": [], "params": [], "rewritten": { "sql": "update t set a = b || c", "order": [] } });
        let module = |dialect| super::Features::from(super::Options::default()).module(dialect, &analysis, Span::call_site(), &super::Overrides::default(), false);
        assert!(module(super::Dialect::Mysql).err().unwrap().to_string().contains("write `or`, or `concat(a, b)`"));
        assert!(module(super::Dialect::Sqlite).is_ok());
    }

    #[test]
    fn a_keyword_column_is_an_error_not_a_panic() {
        for name in ["self", "Self", "super", "crate", "_", "", "1st", "a-b"] {
            assert!(field_ident(name, Span::call_site()).is_err(), "{name}");
        }
        assert_eq!(field_ident("type", Span::call_site()).unwrap().to_string(), "r#type");
        assert_eq!(field_ident("gen", Span::call_site()).unwrap().to_string(), "r#gen");
        assert_eq!(field_ident("name", Span::call_site()).unwrap().to_string(), "name");
        assert_eq!(field_ident("größe", Span::call_site()).unwrap().to_string(), "größe");
    }

    #[test]
    fn only_an_expression_takes_positional_arguments_and_moves_their_values() {
        let mut analysis = serde_json::json!({
            "style": "positional", "columns": [],
            "params": [
                { "name": "1", "type": { "kind": "array", "element": { "type": { "kind": "integer", "bits": 32, "label": "int4" } }, "label": "_int4" } },
                { "name": "2", "type": { "kind": "json", "label": "jsonb" } }
            ],
            "rewritten": { "sql": "update users set data = $2 where id = any($1)", "order": ["1", "2"] }
        });
        let db = super::Dialect::Postgres;
        let options = super::Options::default();
        let span = Span::call_site();
        assert!(super::items(db, options, &analysis, span).unwrap_err().to_string().contains("name each parameter"));
        let call = |analysis: &serde_json::Value, args: Vec<syn::Expr>| super::expression(db, options, analysis, span, &args.into_iter().collect(), Default::default());
        let args = || vec![syn::parse_quote!(ids), syn::parse_quote!(doc)];
        let tokens = call(&analysis, args()).unwrap().to_string().replace(' ', "");
        assert!(tokens.contains(".bind(self._1).bind(self._2)"), "{tokens}");
        assert!(call(&analysis, vec![]).unwrap_err().to_string().contains("expected 2, got 0"));
        assert!(call(&analysis, vec![syn::parse_quote!(ids = list), syn::parse_quote!(doc)]).unwrap_err().to_string().contains("without a name"));
        analysis["params"][1]["name"] = "3".into();
        assert!(call(&analysis, args()).unwrap_err().to_string().contains("parameter 2 is missing"));
    }

    /// A column's enum is named after it, so it is the same in the query whose WHERE leaves one value of
    /// its list as in the one that reads them all; a list of whole numbers is the integer it is over.
    #[test]
    fn a_narrowed_column_is_the_enum_of_its_whole_list() {
        let list = |values: &[&str], over: serde_json::Value| serde_json::json!({ "kind": "enum", "type": over, "values": values.iter().map(|value| serde_json::json!({ "value": value })).collect::<Vec<_>>() });
        let text = || serde_json::json!({ "kind": "string", "label": "text" });
        let one = serde_json::json!({ "kind": "literal", "type": text(), "value": "live" });
        let module = |db: super::Dialect, column: serde_json::Value| {
            let analysis = serde_json::json!({ "columns": [column], "params": [], "rewritten": { "sql": "select 1", "order": [] } });
            super::module(db, super::Options::default(), &analysis, Span::call_site(), &Default::default(), false).unwrap().tokens.to_string().replace(' ', "")
        };
        let whole = module(super::Dialect::Postgres, serde_json::json!({ "name": "status", "type": list(&["draft", "live"], text()) }));
        assert!(whole.contains("enumStatus{") && whole.contains("Draft,"), "{whole}");
        assert_eq!(module(super::Dialect::Postgres, serde_json::json!({ "name": "status", "type": one, "whole": list(&["draft", "live"], text()) })), whole);
        // A constant the query writes, which no test narrowed.
        assert!(!module(super::Dialect::Postgres, serde_json::json!({ "name": "status", "type": one })).contains("enumStatus"));
        for (db, label) in [(super::Dialect::Postgres, "int4"), (super::Dialect::Mysql, "int"), (super::Dialect::Sqlite, "INTEGER")] {
            let module = module(db, serde_json::json!({ "name": "live", "type": list(&["0", "1"], serde_json::json!({ "kind": "integer", "bits": 32, "label": label })) }));
            assert!(module.contains("live:i32") || module.contains("live:i64"), "{module}");
        }
    }

    /// What the database says of a column is the doc comment of the field that holds it, at any depth and
    /// on the parameter written to it. A field the crate declares keeps its own.
    #[test]
    fn a_columns_comment_is_its_fields_doc() {
        let column = |name: &str, comment: &str| serde_json::json!({ "name": name, "type": { "kind": "string", "label": "text" }, "nullable": true, "comment": comment });
        let home = serde_json::json!({ "name": "home", "type": { "kind": "struct", "label": "public.address", "fields": [column("street", "House and street")] } });
        let input = serde_json::json!({ "name": "input", "type": { "kind": "struct", "fields": [column("nickname", "Shown in the app")] } });
        let analysis = serde_json::json!({
            "comment": "Users, newest first.\nOne page of them.",
            "columns": [column("bio", "Shown on the profile"), home],
            "params": [column("bio", "Up to 200 letters"), input],
            "rewritten": { "sql": "select 1", "order": ["bio", "input"] }
        });
        let module = |overrides: &super::Overrides| super::module(super::Dialect::Postgres, super::Options::default(), &analysis, Span::call_site(), overrides, false).unwrap().tokens.to_string().replace(' ', "");
        let whole = module(&Default::default());
        for doc in ["Users,newestfirst.\"]#[doc=\"Onepageofthem.", "Shownontheprofile\"]pubbio", "Upto200letters\"]pubbio", "Houseandstreet\"]", "Shownintheapp\"]"] {
            assert!(whole.contains(&format!("#[doc=\"{doc}")), "{doc}: {whole}");
        }
        let fields = vec![super::PartialField { name: "bio".into(), attrs: vec![syn::parse_quote!(#[doc = "Mine"])], vis: syn::parse_quote!(pub), ty: syn::parse_quote!(Option<crate::Bio>) }];
        let own = module(&super::Overrides { row: Some(super::RowOverride::Partial(super::Partial { attrs: Vec::new(), vis: syn::parse_quote!(pub), fields, span: Span::call_site() })), ..Default::default() });
        assert!(own.contains("#[doc=\"Mine\"]pubbio") && !own.contains("Shownontheprofile"), "{own}");
    }

    /// The module of `params`, each with the type written beside it in the crate's own `Params`.
    fn declared(params: serde_json::Value, written: &[(&str, &str)]) -> String {
        let names: Vec<serde_json::Value> = params.as_array().unwrap().iter().map(|p| p["name"].clone()).collect();
        let analysis = serde_json::json!({ "columns": [], "params": params, "rewritten": { "sql": "select 1", "order": names } });
        let fields = written.iter().map(|(name, ty)| super::PartialField { name: name.to_string(), attrs: Vec::new(), vis: syn::parse_quote!(pub), ty: syn::parse_str(ty).unwrap() }).collect();
        let overrides = super::Overrides { params: Some(super::Partial { attrs: Vec::new(), vis: syn::parse_quote!(pub), fields, span: Span::call_site() }), ..Default::default() };
        let options = super::Options { dates: Some(super::Dates::Chrono), decimals: Some(super::Decimals::RustDecimal), ..Default::default() };
        super::module(super::Dialect::Postgres, options, &analysis, Span::call_site(), &overrides, false).unwrap().tokens.to_string().replace(' ', "")
    }

    /// A declared field is bound as the parameter's own type, which its value converts into, each
    /// `Option` it writes kept; a refused type's message names the parameter and both types.
    #[test]
    fn a_declared_field_is_bound_as_the_parameters_own_type() {
        let params = serde_json::json!([
            { "name": "id", "type": { "kind": "integer", "bits": 32, "label": "int4" } },
            { "name": "names", "type": { "kind": "array", "element": { "type": { "kind": "string", "label": "text" } }, "label": "_text" } },
            { "name": "prefs", "type": { "kind": "json", "label": "jsonb" } },
            { "name": "title", "type": { "kind": "string", "label": "varchar" } }
        ]);
        let module = declared(params, &[("id", "crate::UserId"), ("names", "Vec<Option<std::borrow::Cow<'static, str>>>"), ("prefs", "crate::Prefs"), ("title", "String")]);
        // Each into the Rust type the module writes, text into a `String`, and JSON as sqlx's `Json`.
        assert!(module.contains("trait__ReyloParam0{typeBound;fnbound(&self)->Self::Bound;}"), "{module}");
        assert!(module.contains("impl<T:::core::clone::Clone+::core::convert::Into<i32>>__ReyloParam0forT{typeBound=i32;"), "{module}");
        assert!(module.contains("impl<T:::reylo::serde::Serialize>__ReyloParam2forT{typeBound=::reylo::sqlx::types::Json<::reylo::__private::Checked>;"), "{module}");
        // An array is bound as one whatever the field's spelling, each element an `Option` or a value.
        assert!(module.contains(".bind(__ReyloArray1_0::items(&self.names).iter().map(|v|(&&__ReyloAt(v)).reylo_at().map(|v|(&&__ReyloText1(v)).reylo_text())).collect::<::std::vec::Vec<_>>())"), "{module}");
        assert!(module.contains(".bind((&&__ReyloText3(&self.title)).reylo_text())"), "{module}");
        for index in [1, 3] {
            assert!(module.contains(&format!("impl<T:::core::clone::Clone+::core::convert::Into<::std::string::String>>__ReyloTextInto{index}for&__ReyloText{index}")), "{module}");
            assert!(module.contains(&format!("impl<T:::reylo::Enum>__ReyloParam{index}forT")), "{module}");
            assert!(module.contains(&format!("__ReyloParam{index}::bound(self.0)")), "{module}");
        }
        assert!(module.contains("theparameter`names`isanarray,andtakesa`Vec`,not`{Self}`"), "{module}");
        assert!(module.contains("\"theparameter`id`isint4,andtakesa`Clone`typethatconvertsinto`i32`,not`{Self}`\""), "{module}");
        assert!(module.contains("#[diagnostic::do_not_recommend]"), "{module}");
        assert!(module.contains("theparameter`names`istext[],andtakesa`Clone`typethatconvertsinto`String`"), "{module}");
    }

    #[test]
    fn structured_parameters_bind_as_json_text_and_support_overrides() {
        let row_ty = serde_json::json!({
            "kind": "struct",
            "fields": [
                { "name": "id", "type": { "kind": "integer", "bits": 64, "label": "int8" } },
                { "name": "status", "type": { "kind": "string", "label": "text" }, "optional": true },
                { "name": "note", "type": { "kind": "string", "label": "text" }, "nullable": true, "optional": true }
            ]
        });
        let params = serde_json::json!([
            { "name": "events", "type": { "kind": "array", "element": { "type": row_ty } } },
            { "name": "one", "type": row_ty }
        ]);
        let analysis = serde_json::json!({
            "columns": [],
            "params": params,
            "rewritten": { "sql": "select 1", "order": ["events", "one"] }
        });
        let inline = super::expression(super::Dialect::Postgres, super::Options::default(), &analysis, Span::call_site(), &Default::default(), Default::default());
        assert!(inline.unwrap_err().to_string().contains("use `#[reylo::sql]` for the structured parameter `events`"));
        let generated = super::module(super::Dialect::Postgres, super::Options::default(), &analysis, Span::call_site(), &super::Overrides::default(), false)
            .unwrap()
            .tokens
            .to_string()
            .replace(' ', "");
        assert!(generated.contains("pubstructEvent{"), "{generated}");
        assert!(generated.contains("pubstructOne{"), "{generated}");
        assert!(generated.contains("pubstructParams{pubevents:::std::vec::Vec<Event>,pubone:One,}"), "{generated}");
        assert!(generated.contains(".bind(::reylo::__private::json_text(&self.events)).bind(::reylo::__private::json_text(&self.one))"), "{generated}");

        let overridden = declared(params, &[("events", "Vec<crate::MyEvent>"), ("one", "crate::MyEvent")]);
        assert!(overridden.contains("impl<T:::reylo::serde::Serialize>__ReyloParam0for::std::vec::Vec<T>{typeBound=::reylo::__private::JsonText;"), "{overridden}");
        assert!(overridden.contains("theparameter`events`isalistofrows,andtakesa`Vec`ofvaluesserdewrites,not`{Self}`"), "{overridden}");
        assert!(overridden.contains("impl<T:::reylo::serde::Serialize>__ReyloParam1forT{typeBound=::reylo::__private::JsonText;"), "{overridden}");
        assert!(overridden.contains("theparameter`one`isarow,andtakesavalueserdewrites,not`{Self}`"), "{overridden}");
    }

    /// A member's value past what its column list writes for it is refused or cut as the member is written,
    /// and so is one MySQL casts itself.
    #[test]
    fn a_value_is_held_to_the_type_written_for_it() {
        let price = serde_json::json!({ "kind": "decimal", "precision": 12, "min_scale": 2, "max_scale": 2, "label": "numeric" });
        let at = serde_json::json!({ "kind": "instant", "tick": "1/1000", "label": "timestamptz" });
        let line = serde_json::json!({ "kind": "struct", "label": "line_item", "fields": [{ "name": "price", "type": price, "nullable": true }] });
        let row = serde_json::json!({ "kind": "struct", "fields": [
            { "name": "at", "type": at },
            { "name": "prices", "type": { "kind": "array", "element": { "type": price, "nullable": true }, "label": "_numeric" }, "nullable": true, "optional": true },
            { "name": "line", "type": line },
            { "name": "seen", "type": { "kind": "instant", "tick": "1/1000000", "label": "timestamptz" } }
        ] });
        let params = serde_json::json!([{ "name": "events", "type": { "kind": "array", "element": { "type": row } } }]);
        let analysis = |params: &serde_json::Value| serde_json::json!({ "columns": [], "params": params, "rewritten": { "sql": "select 1", "order": [params[0]["name"]] } });
        let options = super::Options { dates: Some(super::Dates::Chrono), decimals: Some(super::Decimals::RustDecimal), ..Default::default() };
        let module = |dialect, params: &serde_json::Value| super::module(dialect, options, &analysis(params), Span::call_site(), &super::Overrides::default(), false).unwrap().tokens.to_string().replace(' ', "");
        let digits = "::reylo::__private::Limit::Digits{precision:12u32,scale:2i32}";
        let fraction = "::reylo::__private::Limit::Fraction(3u32)";
        let written = module(super::Dialect::Postgres, &params);
        for (key, limit) in [("at", fraction), ("prices", digits), ("price", digits)] {
            assert!(written.contains(&format!("::reylo::__private::pg_wire(&::reylo::__private::fit_member::<_,S::Error>(\"{key}\",{limit},value)?,serializer)")), "{key}: {written}");
        }
        assert!(!written.contains("fit_member::<_,S::Error>(\"seen\""), "{written}");
        let own = declared(params, &[("events", "Vec<crate::MyEvent>")]);
        assert!(own.contains(&format!("(\"at\",::reylo::__private::Rule::Fits({fraction}))")), "{own}");
        assert!(own.contains(&format!("(\"line\",::reylo::__private::Rule::Fits(::reylo::__private::Limit::Fields(&[(\"price\",{digits})])))")), "{own}");
        // Its keys, a row value's too, are those the column list writes, and its arrays' lists of one length.
        let any = "::reylo::__private::Form::Any";
        let keys = format!("held_rows(\"events\",true,&::reylo::__private::Form::Fields(&[(\"at\",{any}),(\"prices\",::reylo::__private::Form::Array(&{any})),(\"line\",::reylo::__private::Form::Fields(&[(\"price\",{any})])),(\"seen\",{any})]),");
        assert!(own.contains(&keys), "{own}");

        let cast = serde_json::json!([{ "name": "price", "type": { "kind": "decimal", "precision": 12, "min_scale": 2, "max_scale": 2, "label": "decimal" }, "cast": "decimal(12,2)" }]);
        assert!(module(super::Dialect::Mysql, &cast).contains(&format!(".bind(::reylo::__private::fit_param(\"price\",{digits},::core::clone::Clone::clone(&self.price)))")), "{}", module(super::Dialect::Mysql, &cast));
        // Compared with a column of that type, a value finer than it is no mistake.
        let compared = serde_json::json!([{ "name": "price", "type": cast[0]["type"] }]);
        assert!(!module(super::Dialect::Mysql, &compared).contains("fit_param"));

        // A year a YEAR column or a cast to YEAR would change, and not one compared with `year(d)`, which may be any.
        let any = serde_json::json!({ "kind": "integer", "bits": 16, "label": "year" });
        let stored = serde_json::json!({ "kind": "integer", "bits": 16, "min": "0", "max": "2155", "label": "year" });
        for (param, held) in [(serde_json::json!({ "name": "y", "type": stored }), true), (serde_json::json!({ "name": "y", "type": any, "cast": "year" }), true), (serde_json::json!({ "name": "y", "type": any }), false)] {
            let module = module(super::Dialect::Mysql, &serde_json::json!([param]));
            assert_eq!(module.contains("fit_param(\"y\",::reylo::__private::Limit::Year,"), held, "{module}");
        }
        let rows = serde_json::json!([{ "name": "rows", "type": { "kind": "array", "element": { "type": { "kind": "struct", "fields": [{ "name": "y", "type": any }] } } } }]);
        let written = module(super::Dialect::Mysql, &rows);
        assert!(written.contains("fit_member::<_,S::Error>(\"y\",::reylo::__private::Limit::Year,value)"), "{written}");
    }

    /// Of the fallible conversions, a declared field takes one: a UUID from the bytes or the text that
    /// holds it, with the `uuid` feature. Every other field converts with `Into` or fails to compile.
    #[test]
    fn a_declared_row_reads_a_uuid_from_bytes_or_text_and_takes_no_other_fallible_conversion() {
        let read = |dialect, uuid: bool, ty: serde_json::Value, nullable: bool| {
            let analysis = serde_json::json!({ "columns": [{ "name": "id", "type": ty, "nullable": nullable }], "cardinality": "many", "params": [], "rewritten": { "sql": "select id from t", "order": [] } });
            let overrides = super::Overrides { row: Some(super::RowOverride::Whole), ..Default::default() };
            super::module(dialect, super::Options { uuid, ..Default::default() }, &analysis, Span::call_site(), &overrides, false).unwrap().tokens.to_string().replace(' ', "")
        };
        let (bytes, text) = (serde_json::json!({ "kind": "bytes", "label": "binary(16)" }), serde_json::json!({ "kind": "string", "label": "char(36)" }));
        // `select '019a…' as id`: one text the statement writes, whose Rust type is a text's.
        let literal = serde_json::json!({ "kind": "literal", "type": { "kind": "string" }, "value": "019a6b2c-3d4e-7f80-9a1b-2c3d4e5f6071" });
        let one = "::reylo::__private::Uuid";
        let read_as = format!("<Selfas__ReyloColumn0<{one}>>::__reylo_read(row,places)");
        // SQLite stores bytes or text in a column of either, so its value is read as it is stored.
        let stored = "::reylo::sqlx::Row::try_get::<::reylo::__private::StoredUuid,_>(row,places.at(0))";
        for (dialect, ty, held) in [(super::Dialect::Mysql, &bytes, &*read_as), (super::Dialect::Postgres, &text, &read_as), (super::Dialect::Sqlite, &bytes, stored), (super::Dialect::Sqlite, &text, stored), (super::Dialect::Sqlite, &literal, stored)] {
            let module = read(dialect, true, ty.clone(), false);
            assert!(module.contains(&format!("impl__ReyloColumn0<{one}>for{one}{{")) && module.contains(&format!("impl__ReyloColumn0<{one}>for::core::option::Option<{one}>{{")), "{module}");
            assert!(module.contains(&format!("::reylo::__private::uuid({held},\"id\",SQL)")) && module.contains("Row{id:__ReyloColumn0::__reylo_from(row,&places)?,}"), "{module}");
            // sqlx 0.8 has a `Uuid` only with its own feature, which a crate that reads none leaves off.
            assert!(!module.contains("sqlx::types::Uuid"), "{module}");
            // A column that may be NULL needs an `Option`.
            let module = read(dialect, true, ty.clone(), true);
            assert!(!module.contains(&format!("<{one}>for{one}{{")) && module.contains(&format!("<{one}>for::core::option::Option<{one}>{{")), "{module}");
            let module = read(dialect, false, ty.clone(), false);
            assert!(!module.contains(one) && module.contains("canbea`Uuid`field,withreylo's`uuid`feature"), "{module}");
        }
        for ty in [serde_json::json!({ "kind": "integer", "bits": 64, "label": "bigint" }), serde_json::json!({ "kind": "geometry", "label": "geometry" }), serde_json::json!({ "kind": "json", "label": "json" })] {
            let module = read(super::Dialect::Mysql, true, ty, false);
            assert!(module.contains("trait__ReyloColumn0{") && !module.contains("Uuid"), "{module}");
        }
    }
}
