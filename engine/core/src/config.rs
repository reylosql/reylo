//! The project file, `.reylo.yaml`: the settings the content mapper reads, parsed once here so
//! every host reads the same YAML the same way. A host that serves the project's queries itself
//! reads the file too: the top-level `env`, `url`, its connection, which the importer never reads,
//! and its own settings, the `api` section, which it parses itself.
//!
//! A host finds the file (beside the project's `package.json`), reads it and hands over its text
//! with the variables of the environment and of the `.env` files it names ([`read`]); what else the
//! file names outside itself (the database, a `$(command)`) is the host's to resolve. Each `${VAR}`
//! is substituted in the text before it is parsed, so that a value read from the environment can be
//! a boolean or a list as well as text. There is no dialect key: the URL's scheme names the dialect.
//! A key the library does not know is an error, so a typo does not pass for a default; the `api`
//! and `rest` sections, which the importer does not read, are accepted as they are, and a top-level
//! `$schema` (the JSON Schema an editor validates the file against) is ignored.

use crate::substitute::{self, Var};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Built-in generator names handled by `reylo generate <name>`, which a custom generator under
/// `generators:` may not shadow.
pub const BUILTIN_GENERATORS: &[&str] = &["typescript", "rust-sqlx"];

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    /// The published schema an editor validates the file against; no host reads it.
    #[serde(rename = "$schema", default, skip_serializing)]
    pub schema: Option<serde_yaml::Value>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<Vec<String>>,
    /// Whether a parameter the statement does not type is `unknown` (`true`) rather than an error.
    /// The key was `strict` until 2026-10-20 and `strict_params`, the other way round, until 0.8.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_untyped_params: Option<bool>,
    /// Whether a Postgres array column may hold nested arrays (`true`): typed at any depth, and
    /// nothing refused. Off, it is typed with one dimension, and a value of more is refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_nested_arrays: Option<bool>,
    /// Whether each statement the importer builds ends with a sqlcommenter comment naming its
    /// `.sql` file (`/*file='queries%2Fget_user.sql'*/`), which a database's monitoring reads as
    /// the statement's tags. On when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sqlcommenter: Option<bool>,
    /// The directory of the project's own files, beside the project file (`reylo` when absent):
    /// `schema.sql`, the migrations in `migrations/`, the lock `reylo.lock`, and the cache in
    /// `.cache/`, which the type check and the migrations keep there, out of git.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// How the importer represents values in JavaScript and TypeScript.
    #[serde(default, skip_serializing_if = "Js::is_empty")]
    pub js: Js,
    /// Reylo Migrate's settings.
    #[serde(default, skip_serializing_if = "Migrate::is_empty")]
    pub migrate: Migrate,
    /// Third-party code generators run by `reylo generate`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "deserialize_generators")]
    pub generators: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing)]
    pub rest: Option<serde_yaml::Value>,
    /// The settings of a host that serves the queries, which that host parses.
    #[serde(default, skip_serializing)]
    pub api: Option<serde_yaml::Value>,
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
    /// The drivers the app runs on, by the package's name, or `node:sqlite`, `bun:sqlite`, `bun`,
    /// `d1` and `durable-object` for those no package brings: what a bundle and the module
    /// `reylo generate typescript` writes take, and what the type check prepares a SQLite
    /// statement on, in place of the ones the app declares. The names are checked by the type
    /// check, which knows each dialect's (src/installed-drivers.ts).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drivers: Option<Vec<String>>,
}

impl Js {
    fn is_empty(&self) -> bool {
        self.codecs.is_empty() && self.drivers.is_none()
    }
}

/// Reylo Migrate's settings.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Migrate {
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict_checks: Option<bool>,
}

impl Migrate {
    fn is_empty(&self) -> bool {
        self.schema.is_none() && self.exclude.is_empty() && self.strict_checks.is_none()
    }
}

/// Deserializes `generators:` as `name -> argv list`, turning v0.11's removed `{ command, options }`
/// mapping form into a targeted migration error instead of serde's generic sequence error.
fn deserialize_generators<'de, D>(deserializer: D) -> Result<BTreeMap<String, Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawGenerator {
        Command(Vec<String>),
        Legacy(serde_json::Map<String, serde_json::Value>),
    }
    let raw = BTreeMap::<String, RawGenerator>::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    for (name, entry) in raw {
        match entry {
            RawGenerator::Command(cmd) => {
                out.insert(name, cmd);
            }
            RawGenerator::Legacy(map) => {
                let _ = map.len();
                return Err(serde::de::Error::custom(format!(
                    "generators.{name}: the `{{ command, options }}` form was removed; write the command as a list and pass options as CLI flags, as `{name}: [node, scripts/gen.ts, --out, src/out.ts]`"
                )));
            }
        }
    }
    Ok(out)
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schemas: Vec<String>,
    /// Tables, and views and sequences, which share their names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<String>,
    /// Functions, each name every overload of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub procedures: Vec<String>,
    /// Postgres's publications.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub publications: Vec<String>,
    /// Postgres's event triggers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_triggers: Vec<String>,
    /// MySQL's events.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decimal: Option<DecimalCodec>,
    /// Bytes: Postgres's `bytea`, MySQL's `BINARY`, `VARBINARY` and `BLOB`, and SQLite's
    /// `BLOB`. A `string` is their base64.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<BytesCodec>,
    /// A date: `date` and MySQL's `DATE`. SQLite has no date type, and enforces no declared
    /// type that names one, so no SQLite column takes this codec, nor `time`'s or `datetime`'s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<DateCodec>,
    /// A time of day with no zone: Postgres's `time`. One that keeps its offset (`timetz`)
    /// keeps its text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<TimeCodec>,
    /// A date and time of day as a wall clock reads, with no zone: Postgres's `timestamp`,
    /// MySQL's `DATETIME` and `TIMESTAMP`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datetime: Option<DateTimeCodec>,
    /// An instant: Postgres's `timestamptz`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instant: Option<InstantCodec>,
    /// A duration: Postgres's `interval`, MySQL's `TIME`. A
    /// `Temporal.Duration` refuses one whose parts differ in sign, which it cannot hold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<DurationCodec>,
    /// A set of members: MySQL's `SET`, a `Set` by default, or an `Array` of its members.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set: Option<SetCodec>,
    /// A vector of floats: pgvector's `vector` and `halfvec` and MySQL's `VECTOR`, an array of
    /// numbers by default, or a `TypedArray`: a `Float32Array`, and for a `halfvec` a
    /// `Float16Array`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector: Option<VectorCodec>,
    /// A geometry: PostGIS's `geometry` and `geography`, and MySQL's `GEOMETRY`.
    /// `GeoJSON` is a GeoJSON geometry, with its SRID as an `srid` member.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geometry: Option<GeometryCodec>,
    /// A network address: Postgres's `inet` and `cidr`. `ip-address` is that library's
    /// `Address4` or `Address6`, from the app's own install.
    #[serde(skip_serializing_if = "Option::is_none")]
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
    TypedArray,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum GeometryCodec {
    #[serde(rename = "GeoJSON")]
    GeoJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum InetCodec {
    #[serde(rename = "ip-address")]
    IpAddress,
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

/// The file read with each `${VAR}` ([`crate::substitute`]) replaced inside the value it is written
/// in, so that what a variable holds stays in that value and never reaches another key. A variable
/// that is a whole plain value is read as YAML reads what it holds there: a boolean, a number, null
/// or a list where YAML reads one, and text otherwise; one in quotes, beside other text or in a block
/// of text is text. A variable in a key or a comment is left as written, and one in a command key's
/// value is the host's ([`COMMAND_KEYS`]). A value that needs a variable nothing sets, with no
/// fallback, keeps it as written and is named in [`Project::unset`], so that a host refuses it only
/// where it reads the key; a value that isn't text can't keep it so, and the file is refused, naming
/// the variable.
pub fn read(text: &str, variables: Variables) -> Result<Project, ConfigError> {
    if blank(text) {
        return Ok(Project::default());
    }
    let vars = substitute::vars(text);
    let Written { keys, places } = written(text, &vars)?;
    let environment = |name: &str| variables.environment.and_then(|e| e.get(name).cloned());
    let everywhere = |name: &str| environment(name).or_else(|| variables.files.and_then(|f| f.get(name).cloned()));
    // What each variable needs that nothing sets, where it needs anything.
    let mut needs = vec![Vec::new(); vars.len()];
    let values: Vec<Option<String>> = (0..vars.len())
        .map(|k| {
            if places[k] == Place::Nowhere || keys[k].iter().any(|key| COMMAND_KEYS.contains(&key.as_str())) {
                return None;
            }
            let get: &dyn Fn(&str) -> Option<String> = if keys[k].iter().any(|key| key == "env") { &environment } else { &everywhere };
            substitute::value(&vars[k], get).map(|(value, _)| value).map_err(|names| needs[k] = names).ok()
        })
        .collect();
    let edited = Edited::of(text, &vars, &places, &values);
    let mut project: Project = serde_yaml::from_str(&edited.text).map_err(|e| {
        let at = e.location().map(|l| l.index());
        let error = edited.error(text, e);
        // A value that isn't text, such as a boolean, can't keep a variable as written: the file
        // can't be read until the variable is set. The error is in the variable's value, or, for one
        // beside other text, the parse names its key and places it where the value starts.
        let at_key = |key: &str| error.message.strip_prefix(key).is_some_and(|rest| rest.starts_with(": ") || rest.starts_with('['));
        let after = |var: &Var| var.at >= error.start && !text[error.start..var.at].contains('\n');
        let unset = at.and_then(|at| edited.variable_at(at)).filter(|&k| !needs[k].is_empty()).or_else(|| (0..vars.len()).find(|&k| !needs[k].is_empty() && places[k] == Place::Within && after(&vars[k]) && keys[k].iter().any(|key| at_key(key))));
        match unset {
            Some(k) => unset_error(keys[k].iter().find(|key| at_key(key)).unwrap_or(&keys[k][0]), &needs[k], &vars[k]),
            None => error,
        }
    })?;
    if !vars.is_empty() {
        project = restored(project, &|s| edited.restore(s));
    }
    for (needs, keys) in needs.iter().zip(&keys).filter(|(needs, _)| !needs.is_empty()) {
        for key in keys {
            let names = project.unset.entry(key.clone()).or_default();
            for name in needs {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
    }
    validate_generators(text, &project.generators)?;
    Ok(project)
}

/// The `.env` files the file names under `env`, each `${VAR}` in them read from the environment
/// alone, since the files are what the rest of the file reads its variables from; `None` where it
/// names none. Only `env` is read, so that a variable only a file sets refuses nothing here, and
/// [`read`] says what else is wrong with the file.
pub fn env_files(text: &str, environment: &HashMap<String, String>) -> Result<Option<Vec<String>>, ConfigError> {
    if blank(text) {
        return Ok(None);
    }
    let vars = substitute::vars(text);
    let Written { keys, places } = written(text, &vars)?;
    let get = |name: &str| environment.get(name).cloned();
    let mut values = Vec::with_capacity(vars.len());
    for (k, var) in vars.iter().enumerate() {
        if places[k] == Place::Nowhere || !keys[k].iter().any(|key| key == "env") {
            values.push(None);
            continue;
        }
        match substitute::value(var, &get) {
            Ok((value, _)) => values.push(Some(value)),
            Err(names) => return Err(unset_error("env", &names, var)),
        }
    }
    let edited = Edited::of(text, &vars, &places, &values);
    let value: serde_yaml::Value = serde_yaml::from_str(&edited.text).map_err(|e| edited.error(text, e))?;
    let files = value.get("env").and_then(|env| serde_yaml::from_value::<Option<Vec<String>>>(env.clone()).ok()).flatten();
    Ok(files.map(|files| files.iter().map(|f| edited.restore(f)).collect()))
}

/// The error for a value the file can't be read without, which needs the variables `names`.
fn unset_error(key: &str, names: &[String], var: &Var) -> ConfigError {
    let named = names.iter().map(|n| format!("${{{n}}}")).collect::<Vec<_>>().join(", ");
    ConfigError {
        message: format!("\"{key}\" names {named}, which nothing sets"),
        start: var.at,
        end: var.at + var.written.len(),
        unset: Some(Unset { key: key.to_string(), names: names.to_vec() }),
    }
}

/// Where a variable is written, as the parse of the file reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// In a key or a comment: left as written.
    Nowhere,
    /// The whole of a plain value: read as YAML reads what it holds there.
    Plain,
    /// The whole of a quoted value: text.
    Quoted,
    /// Beside other text in a value, or in a block of text: text.
    Within,
}

/// The file as it writes itself, each variable standing for itself.
struct Written {
    /// The keys each variable's value is in, by the variable's place in the file: none for one in a
    /// key or a comment. A mapping's entries are in its keys, joined with `.`
    /// (`migrate.exclude.tables`), and a sequence's items in the sequence's key.
    keys: Vec<Vec<String>>,
    places: Vec<Place>,
}

fn written(text: &str, vars: &[Var]) -> Result<Written, ConfigError> {
    let mut written = Written { keys: vec![Vec::new(); vars.len()], places: vec![Place::Nowhere; vars.len()] };
    if vars.is_empty() {
        return Ok(written);
    }
    let edited = Edited::of(text, vars, &written.places, &vec![None; vars.len()]);
    let value: serde_yaml::Value = serde_yaml::from_str(&edited.text).map_err(|e| edited.error(text, e))?;
    strings(&value, "", &|s| edited.restore(s), &mut |key, s| {
        let found = edited.markers(s);
        let whole = matches!(found.as_slice(), [k] if s == edited.marker(*k));
        for k in found {
            if !written.keys[k].iter().any(|have| have == key) {
                written.keys[k].push(key.to_string());
            }
            if written.places[k] == Place::Nowhere {
                written.places[k] = if whole { place(text, &vars[k]) } else { Place::Within };
            }
        }
    });
    Ok(written)
}

/// Where a variable that is a whole value is written: in quotes, in a block of text, or plain.
fn place(text: &str, var: &Var) -> Place {
    let before = text[..var.at].chars().next_back();
    let after = text[var.at + var.written.len()..].chars().next();
    if matches!(before, Some('"' | '\'')) && after == before {
        return Place::Quoted;
    }
    // A block of text holding the variable alone starts on its own line, below `key: |` or `key: >-`.
    let line = text[..var.at].rfind('\n').map_or(0, |n| n + 1);
    let header = text[..line].lines().rev().find(|l| !l.trim().is_empty()).map(|l| l.split(" #").next().unwrap_or(l).trim_end());
    let indicator = header.and_then(|h| h.rsplit([' ', '\t']).next()).unwrap_or("");
    let block = text[line..var.at].chars().all(|c| c == ' ' || c == '\t') && indicator.starts_with(['|', '>']) && indicator[1..].chars().all(|c| c.is_ascii_digit() || c == '-' || c == '+');
    if block { Place::Within } else { Place::Plain }
}

/// What a whole plain value holding `value` is, as YAML reads it there, written as one value that
/// can't reach past itself: a boolean, a number (in its own spelling), null, or a list of those, and
/// otherwise its text, as JSON, so that what a variable holds is never a mapping.
fn plain(value: &str) -> String {
    use serde_yaml::Value;
    fn scalars(value: &Value) -> bool {
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
            Value::Sequence(items) => items.iter().all(scalars),
            _ => false,
        }
    }
    let token = value.trim();
    match serde_yaml::from_str::<Value>(value) {
        Ok(Value::Null) => "null".to_string(),
        Ok(Value::Bool(b)) => b.to_string(),
        Ok(Value::Number(_)) if token.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '_')) => token.to_string(),
        Ok(Value::Number(n)) => n.to_string(),
        Ok(list @ Value::Sequence(_)) if scalars(&list) => serde_json::to_string(&list).unwrap_or_else(|_| as_text(value)),
        _ => as_text(value),
    }
}

/// `value` as one JSON string, which YAML reads as that text wherever it stands.
fn as_text(value: &str) -> String {
    serde_json::to_string(value).expect("a string serializes")
}

/// Each string value of `value` with the key it is in (see [`Written::keys`]), keys' text written
/// by `name`.
fn strings(value: &serde_yaml::Value, key: &str, name: &dyn Fn(&str) -> String, found: &mut dyn FnMut(&str, &str)) {
    use serde_yaml::Value;
    match value {
        Value::String(s) => found(key, s),
        Value::Sequence(items) => items.iter().for_each(|item| strings(item, key, name, found)),
        Value::Mapping(map) => {
            for (k, v) in map {
                let written = match k {
                    Value::String(s) => name(s),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => String::new(),
                };
                let child = if key.is_empty() { written } else { format!("{key}.{written}") };
                strings(v, &child, name, found);
            }
        }
        Value::Tagged(tagged) => strings(&tagged.value, key, name, found),
        _ => {}
    }
}

/// The text the parse reads: the file's, with each variable written over its place in it. A
/// variable that is a whole value is written as what it is (see [`read`]), as one JSON value, and
/// any other as a marker the parse keeps whole wherever it stands (a flow mapping's `{` would
/// otherwise open in `${VAR}`), which [`Edited::restore`] turns into the variable's text: its value,
/// else itself as written. A marker is a character nothing written here holds, the variable's place
/// in the file, and that character again.
struct Edited {
    text: String,
    sentinel: char,
    /// Each variable's place in `text` and in the file's: `(at, length)` in each.
    edits: Vec<((usize, usize), (usize, usize))>,
    /// What each variable's marker stands for.
    texts: Vec<String>,
}

impl Edited {
    fn of(text: &str, vars: &[Var], places: &[Place], values: &[Option<String>]) -> Edited {
        let mut over = Vec::with_capacity(vars.len());
        for (k, var) in vars.iter().enumerate() {
            let (at, end) = (var.at, var.at + var.written.len());
            over.push(match places[k] {
                Place::Plain => ((at, end), Some(values[k].as_deref().map_or_else(|| as_text(var.written), plain))),
                Place::Quoted => ((at - 1, end + 1), Some(as_text(values[k].as_deref().unwrap_or(var.written)))),
                Place::Within | Place::Nowhere => ((at, end), None),
            });
        }
        let texts: Vec<String> = vars.iter().zip(values).map(|(var, value)| value.clone().unwrap_or_else(|| var.written.to_string())).collect();
        let held = |c: char| text.contains(c) || over.iter().any(|(_, with)| with.as_deref().is_some_and(|w| w.contains(c)));
        // The Private Use Area holds 6,400 characters; a text holding every one would be no project file.
        let sentinel = ('\u{E000}'..='\u{F8FF}').find(|c| !held(*c)).unwrap_or('\u{F8FF}');
        let mut out = String::with_capacity(text.len());
        let mut edits = Vec::with_capacity(vars.len());
        let mut from = 0;
        for (k, ((at, end), with)) in over.into_iter().enumerate() {
            out.push_str(&text[from..at]);
            let start = out.len();
            out.push_str(&with.unwrap_or_else(|| format!("{sentinel}{k}{sentinel}")));
            edits.push(((start, out.len() - start), (at, end - at)));
            from = end;
        }
        out.push_str(&text[from..]);
        Edited { text: out, sentinel, edits, texts }
    }

    /// The offset in the file's text of `at` in this one: a variable's own, anywhere in what is
    /// written over it.
    fn original(&self, at: usize) -> usize {
        let (mut out, mut file) = (0, 0);
        for &((edit, len), (written, written_len)) in &self.edits {
            if at < edit {
                break;
            }
            if at < edit + len {
                return written;
            }
            (out, file) = (edit + len, written + written_len);
        }
        file + (at - out)
    }

    /// The variable written over the offset `at` in this text, if any.
    fn variable_at(&self, at: usize) -> Option<usize> {
        self.edits.iter().position(|&((edit, len), _)| at >= edit && at < edit + len)
    }

    fn marker(&self, k: usize) -> String {
        format!("{0}{k}{0}", self.sentinel)
    }

    /// The variables whose markers `s` holds, by their places.
    fn markers(&self, s: &str) -> Vec<usize> {
        s.split(self.sentinel).skip(1).step_by(2).filter_map(|k| k.parse().ok()).collect()
    }

    /// `s` with each marker written as the text it stands for.
    fn restore(&self, s: &str) -> String {
        if !s.contains(self.sentinel) {
            return s.to_string();
        }
        s.split(self.sentinel).enumerate().map(|(i, part)| if i % 2 == 1 { part.parse::<usize>().ok().and_then(|k| self.texts.get(k)).map_or(part, String::as_str) } else { part }).collect()
    }

    /// Why this text does not parse, placed in the file's.
    fn error(&self, text: &str, e: serde_yaml::Error) -> ConfigError {
        let start = self.original(e.location().map(|l| l.index()).unwrap_or(0));
        // The message carries its own " at line L column C"; the host places the error itself.
        let message = e.to_string();
        let message = match message.rfind(" at line ") {
            Some(i) if message[i..].contains(" column ") => message[..i].to_string(),
            _ => message,
        };
        let end = text[start.min(text.len())..].find(['\n', ':']).map_or(text.len(), |n| start + n);
        // `strict` was renamed `strict_params` on 2026-10-20, and that became `allow_untyped_params`,
        // reading the other way round, in 0.8.0: an old key is unknown like any other, and its
        // error says what to write instead.
        // The `cli` section said which files `reylo generate` analyzed, and went with it in 0.8.0.
        let renamed = |key: &str| format!("unknown field `{key}`: the key is `allow_untyped_params` since 0.8.0, and reads the other way round: write `allow_untyped_params: true` for `{key}: false`, and delete `{key}: true`, the default");
        let message = if message.starts_with("unknown field `strict`,") {
            renamed("strict")
        } else if message.starts_with("unknown field `strict_params`,") {
            renamed("strict_params")
        } else if message.starts_with("unknown field `cli`,") {
            "unknown field `cli`: the section said which files reylo generate analyzed, and went with it in 0.8.0; delete it".to_string()
        } else {
            message
        };
        ConfigError { message: self.restore(message.trim_end()), start, end, unset: None }
    }
}

/// Checks each entry under `generators:`: non-empty name, not shadowing a built-in generator, and
/// a non-empty command list whose program (`command[0]`) is non-empty.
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
        if BUILTIN_GENERATORS.contains(&name.as_str()) {
            let (start, end) = locate(name);
            return Err(ConfigError { message: format!("generator `{name}` is a built-in generator; choose another name"), start, end, unset: None });
        }
        if cmd.is_empty() || cmd[0].trim().is_empty() {
            let (start, end) = locate(name);
            return Err(ConfigError { message: format!("generator `{name}` must specify a non-empty command list"), start, end, unset: None });
        }
    }
    Ok(())
}

/// The project with every string `restore` has rewritten, through their serialized form for the
/// library's own keys, so that a key added later is restored too, and as parsed for the sections
/// only other hosts read.
fn restored(project: Project, restore: &dyn Fn(&str) -> String) -> Project {
    fn walk(value: &mut serde_yaml::Value, restore: &dyn Fn(&str) -> String) {
        match value {
            serde_yaml::Value::String(s) => *s = restore(s),
            serde_yaml::Value::Sequence(items) => items.iter_mut().for_each(|item| walk(item, restore)),
            serde_yaml::Value::Mapping(map) => {
                let entries: Vec<(serde_yaml::Value, serde_yaml::Value)> = std::mem::take(map)
                    .into_iter()
                    .map(|(mut k, mut v)| {
                        walk(&mut k, restore);
                        walk(&mut v, restore);
                        (k, v)
                    })
                    .collect();
                for (k, v) in entries {
                    map.insert(k, v);
                }
            }
            serde_yaml::Value::Tagged(tagged) => walk(&mut tagged.value, restore),
            _ => {}
        }
    }
    let [mut schema, mut rest, mut api] = [project.schema.clone(), project.rest.clone(), project.api.clone()];
    for value in [&mut schema, &mut rest, &mut api].into_iter().flatten() {
        walk(value, restore);
    }
    let Ok(mut value) = serde_yaml::to_value(&project) else { return project };
    walk(&mut value, restore);
    match serde_yaml::from_value::<Project>(value) {
        Ok(own) => Project { schema, rest, api, ..own },
        Err(_) => project,
    }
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
        assert_eq!(serde_json::to_value(parse("js:\n  codecs: {}\n").unwrap()).unwrap(), serde_json::json!({}));
        assert_eq!(serde_json::to_value(parse("js:\n  drivers: [d1, node:sqlite]\n").unwrap()).unwrap(), serde_json::json!({ "js": { "drivers": ["d1", "node:sqlite"] } }));
        assert!(parse("js:\n  drivers: d1\n").is_err());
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
        let e = parse("js:\n  codecs:\n    vector: Float32Array\n").unwrap_err();
        assert!(e.message.contains("unknown variant `Float32Array`, expected `TypedArray`"), "{}", e.message);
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
        assert!(e.message.contains("unknown field `decode`, expected `codecs`"), "{}", e.message);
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
        // Reserved built-in names and empty commands are refused.
        let e = parse("generators:\n  typescript: [node, gen.js]\n").unwrap_err();
        assert!(e.message.contains("built-in generator"), "{}", e.message);
        let e = parse("generators:\n  rust-sqlx: [node, gen.js]\n").unwrap_err();
        assert!(e.message.contains("built-in generator"), "{}", e.message);
        let e = parse("generators:\n  empty: []\n").unwrap_err();
        assert!(e.message.contains("non-empty command"), "{}", e.message);
        // Legacy `{ command, options }` mapping form gives a targeted migration error.
        let e = parse("generators:\n  py:\n    command: [uvx, reylo-gen-python]\n    options:\n      out: app/queries.py\n").unwrap_err();
        assert!(e.message.contains("generators.py") && e.message.contains("removed"), "{}", e.message);
        // Error span points into `generators:`, not an earlier occurrence of the same name.
        let text = "url: postgres://localhost/typescript\ngenerators:\n  typescript: [node, gen.js]\n";
        let e = parse(text).unwrap_err();
        assert!(e.start > text.find("generators:").unwrap(), "span {}..{} should be inside generators", e.start, e.end);
        assert_eq!(&text[e.start..e.end], "typescript");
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
        for (text, key) in [("migrate:\n  strict_checks: ${STRICT}\n", "migrate.strict_checks"), ("js:\n  codecs:\n    decimal: ${DECIMAL}\n", "js.codecs.decimal"), ("migrate:\n  exclude: { tables: ${TABLES} }\n", "migrate.exclude.tables"), ("allow_untyped_params: ${A:-${B}}\n", "allow_untyped_params")] {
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
    fn a_value_stays_in_the_value_its_variable_is_written_in() {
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
            assert!(e.message.starts_with("migrate.strict_checks: invalid type: string"), "{text}: {}", e.message);
            assert!(text[e.start..].starts_with("${S"), "{text}");
        }
        let p = at("dir: ${REYLO_DIR}\ndirect_url: postgres://localhost/dev\nmigrate:\n  exclude:\n    tables: [audit_*]\nshadow_url: ${SHADOW_URL}\n", &[("REYLO_DIR", "'db"), ("SHADOW_URL", "postgres://s'")]).unwrap();
        assert_eq!((p.dir.as_deref(), p.direct_url.as_deref(), p.shadow_url.as_deref(), p.migrate.exclude.tables.len()), (Some("'db"), Some("postgres://localhost/dev"), Some("postgres://s'"), 1));
        // A whole plain value is what YAML reads there: a boolean, a number in its own spelling, null or a list, else text.
        let p = at("allow_nested_arrays: ${B}\ndir: ${D}\nurl: ${U}\nshadow_url: ${N}\nmigrate:\n  exclude: { tables: ${T}, schemas: [${S}] }\n", &[("B", "true"), ("D", "0x10"), ("U", "{a: b}"), ("N", ""), ("T", "[a, 'b c']"), ("S", "x, y")]).unwrap();
        assert_eq!((p.allow_nested_arrays, p.dir.as_deref(), p.url.as_deref(), p.shadow_url.as_deref()), (Some(true), Some("0x10"), Some("{a: b}"), None));
        assert_eq!((p.migrate.exclude.tables.as_slice(), p.migrate.exclude.schemas.as_slice()), (["a".to_string(), "b c".to_string()].as_slice(), ["x, y".to_string()].as_slice()));
        // A value in quotes, beside other text or in a block of text is its text exactly.
        let p = at("shadow_url: \"${Q}\"\ndir: db-${Q}\nurl: |-\n  ${Q}\n", &[("Q", "a\\nb\"c 'd # e")]).unwrap();
        assert_eq!((p.shadow_url.as_deref(), p.dir.as_deref(), p.url.as_deref()), (Some("a\\nb\"c 'd # e"), Some("db-a\\nb\"c 'd # e"), Some("a\\nb\"c 'd # e")));
        let p = at("allow_untyped_params: \"${B}\"\n", &[("B", "true")]).unwrap_err();
        assert!(p.message.contains("invalid type: string \"true\""), "{}", p.message);
        // A key is never a variable's.
        let e = at("${KEY}: true\n", &[("KEY", "sqlcommenter")]).unwrap_err();
        assert!(e.message.starts_with("unknown field `${KEY}`"), "{}", e.message);
        // A fallback runs to the end of its line at most, so one left open in a comment hides no key.
        let p = parse("# A fallback reads ${VAR:-value\ndirect_url: postgres://localhost/dev\nmigrate:\n  exclude: { tables: [audit_*] }\n").unwrap();
        assert_eq!((p.direct_url.as_deref(), p.migrate.exclude.tables.as_slice()), (Some("postgres://localhost/dev"), ["audit_*".to_string()].as_slice()));
        let p = at("dir: ${REYLO_DIR:-db\nurl: postgres://localhost/dev\n", &[("REYLO_DIR", "x")]).unwrap();
        assert_eq!((p.dir.as_deref(), p.url.as_deref()), (Some("${REYLO_DIR:-db"), Some("postgres://localhost/dev")));
        // A variable nothing sets is named, quoted or after other text.
        for text in ["js:\n  codecs:\n    decimal: \"${DECIMAL}\"\n", "js:\n  drivers: '${DRIVERS}'\n", "migrate:\n  strict_checks: ${A:-tr}${B}\n"] {
            assert!(parse(text).unwrap_err().unset.is_some(), "{text}");
        }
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
