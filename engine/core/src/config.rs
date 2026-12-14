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

/// The file read with each `${VAR}` ([`crate::substitute`]) replaced inside the value it is
/// written in, once the file is parsed, so that what a variable holds stays in that value and never
/// reaches another key. A variable that is a whole plain value reads as YAML reads what it holds: a
/// boolean, null, or a list of texts, where YAML reads one, and text otherwise; one in quotes, beside
/// other text or in a block of text is text. A variable in a key or a comment is left as written, and
/// one in a command key's value is the host's ([`COMMAND_KEYS`]). A value that needs a variable
/// nothing sets, with no fallback, keeps it as written and is named in [`Project::unset`], so that a
/// host refuses it only where it reads the key; a value that isn't text can't keep it so, and the
/// file is refused, naming the variable.
pub fn read(text: &str, variables: Variables) -> Result<Project, ConfigError> {
    if blank(text) {
        return Ok(Project::default());
    }
    let vars = substitute::vars(text);
    if vars.is_empty() {
        let project: Project = serde_yaml::from_str(text).map_err(|e| {
            let at = e.location().map_or(0, |l| l.index());
            error(text, at, &message(&e))
        })?;
        validate_generators(text, &project.generators)?;
        return Ok(project);
    }
    let marked = Marked::new(text, &vars);
    let environment = |name: &str| variables.environment.and_then(|e| e.get(name).cloned());
    let everywhere = |name: &str| environment(name).or_else(|| variables.files.and_then(|f| f.get(name).cloned()));
    let value = |key: &str, k: usize| {
        if COMMAND_KEYS.contains(&key) {
            return None;
        }
        let get: &dyn Fn(&str) -> Option<String> = if key == "env" { &environment } else { &everywhere };
        Some(substitute::value(&vars[k], get).map(|(value, _)| value))
    };
    let (tree, needs) = marked.read(text, &vars, &value)?;
    let emitted = serde_yaml::to_string(&tree).expect("a YAML value serializes");
    let mut project: Project = serde_yaml::from_str(&emitted).map_err(|e| {
        let message = message(&e);
        // A value that isn't text, such as a boolean, can't keep a variable as written: the file
        // can't be read until the variable is set.
        match needs.iter().find(|need| message.strip_prefix(need.key.as_str()).is_some_and(|rest| rest.starts_with(": ") || rest.starts_with('['))) {
            Some(need) => unset_error(&need.key, &need.names, &vars[need.var]),
            None => error(text, marked.locate(text, &vars, &message).unwrap_or(0), &message),
        }
    })?;
    for need in &needs {
        let names = project.unset.entry(need.key.clone()).or_default();
        for name in &need.names {
            if !names.contains(name) {
                names.push(name.clone());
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
    let marked = Marked::new(text, &vars);
    let get = |name: &str| environment.get(name).cloned();
    let value = |key: &str, k: usize| (key == "env").then(|| substitute::value(&vars[k], &get).map(|(value, _)| value));
    let (tree, needs) = marked.read(text, &vars, &value)?;
    if let Some(need) = needs.first() {
        return Err(unset_error("env", &need.names, &vars[need.var]));
    }
    Ok(tree.get("env").and_then(|env| serde_yaml::from_value::<Option<Vec<String>>>(env.clone()).ok()).flatten())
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

/// A parse's message, without the " at line L column C" it carries: the host places the error itself.
fn message(e: &serde_yaml::Error) -> String {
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
    let renamed = |key: &str| format!("unknown field `{key}`: the key is `allow_untyped_params` since 0.8.0, and reads the other way round: write `allow_untyped_params: true` for `{key}: false`, and delete `{key}: true`, the default");
    let message = if message.starts_with("unknown field `strict`,") {
        renamed("strict")
    } else if message.starts_with("unknown field `strict_params`,") {
        renamed("strict_params")
    } else if message.starts_with("unknown field `cli`,") {
        "unknown field `cli`: the section said which files reylo generate analyzed, and went with it in 0.8.0; delete it".to_string()
    } else {
        message.to_string()
    };
    ConfigError { message, start, end, unset: None }
}

/// The tag a variable is written with where it starts a plain value, in the text the file is parsed
/// as first, so that the parse itself says which variables are whole plain values: there, and only
/// there, YAML reads it as a tag.
const TAG: &str = "!reylo-variable";
/// [`TAG`] as the marked text writes it before a marker.
const TAGGED: &str = "!reylo-variable ";

/// A variable that needs variables nothing sets, and the key whose value it is in.
struct Need {
    key: String,
    var: usize,
    names: Vec<String>,
}

/// The file's text with each variable written as [`TAG`] and a marker, which the parse reads as text
/// wherever it stands (a flow mapping's `{` would otherwise open in `${VAR}`): a character the text
/// doesn't hold, the variable's place in the file, and that character again.
struct Marked {
    text: String,
    sentinel: char,
    /// Each variable's place in `text` and in the file's: `(at, length)` in each.
    edits: Vec<((usize, usize), (usize, usize))>,
}

/// A piece of a string the marked text parses to: text, or a variable by its place in the file.
enum Piece<'a> {
    Text(&'a str),
    Var(usize),
}

impl Marked {
    fn new(text: &str, vars: &[Var]) -> Marked {
        // The Private Use Area holds 6,400 characters; a text holding every one would be no project file.
        let sentinel = ('\u{E000}'..='\u{F8FF}').find(|c| !text.contains(*c)).unwrap_or('\u{F8FF}');
        let mut out = String::with_capacity(text.len());
        let mut edits = Vec::with_capacity(vars.len());
        let mut from = 0;
        for (k, var) in vars.iter().enumerate() {
            out.push_str(&text[from..var.at]);
            let at = out.len();
            out.push_str(&format!("{TAGGED}{sentinel}{k}{sentinel}"));
            edits.push(((at, out.len() - at), (var.at, var.written.len())));
            from = var.at + var.written.len();
        }
        out.push_str(&text[from..]);
        Marked { text: out, sentinel, edits }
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

    /// `s` cut into its text and its variables, the tag written before each left out.
    fn pieces<'s>(&self, s: &'s str) -> Vec<Piece<'s>> {
        let parts: Vec<&str> = s.split(self.sentinel).collect();
        let mut pieces = Vec::with_capacity(parts.len());
        for (i, &part) in parts.iter().enumerate() {
            if i % 2 == 1 {
                // Between two sentinels: a marker, where it holds a variable's place.
                pieces.push(part.parse().map_or(Piece::Text(part), Piece::Var));
                continue;
            }
            let part = if i + 1 < parts.len() { part.strip_suffix(TAGGED).unwrap_or(part) } else { part };
            if !part.is_empty() {
                pieces.push(Piece::Text(part));
            }
        }
        pieces
    }

    /// `s` with each variable written as the file writes it.
    fn written(&self, s: &str, vars: &[Var]) -> String {
        self.pieces(s).into_iter().map(|piece| match piece {
            Piece::Text(text) => text,
            Piece::Var(k) => vars.get(k).map_or("", |v| v.written),
        }).collect()
    }

    /// The file parsed, each variable replaced inside its value by what `value` gives for it in the
    /// key it is in: its value, the variables it needs that nothing sets, or `None` for one the host
    /// substitutes, kept as written. Keys keep their variables as written.
    fn read(&self, text: &str, vars: &[Var], value: &dyn Fn(&str, usize) -> Option<Result<String, Vec<String>>>) -> Result<(serde_yaml::Value, Vec<Need>), ConfigError> {
        let mut tree: serde_yaml::Value = serde_yaml::from_str(&self.text).map_err(|e| error(text, e.location().map_or(0, |l| self.original(l.index())), &self.written(&message(&e), vars)))?;
        let mut reading = Reading { marked: self, vars, value, needs: Vec::new(), twice: None };
        reading.node(&mut tree, "");
        if let Some((key, k)) = reading.twice {
            return Err(error(text, vars.get(k).map_or(0, |v| v.at), &format!("duplicate entry with key \"{key}\"")));
        }
        Ok((tree, reading.needs))
    }

    /// Where in the file's text the parse's `message` is about: the node at the path it names, or the
    /// key it says is unknown, found by a walk of this text that stops there.
    fn locate(&self, text: &str, vars: &[Var], message: &str) -> Option<usize> {
        let (path, rest) = match message.split_once(": ") {
            Some((path, rest)) if !path.contains(' ') || find(&self.text, path, false, &|s| self.written(s, vars)).is_some() => (path, rest),
            _ => ("", message),
        };
        let unknown = rest.strip_prefix("unknown field `").and_then(|r| r.split('`').next());
        let at = match unknown {
            Some(field) => find(&self.text, &join(path, field), true, &|s| self.written(s, vars)),
            None => find(&self.text, path, false, &|s| self.written(s, vars)),
        }?;
        Some(self.original(at)).filter(|at| *at <= text.len())
    }
}

/// The path of the key `name` in the mapping at `path`, as the parse's messages write it.
fn join(path: &str, name: &str) -> String {
    if path.is_empty() || path == "." { name.to_string() } else { format!("{path}.{name}") }
}

/// The text of a mapping's key, `written` turning its variables back as the file writes them, and
/// any tag on it left out, as a key reads.
fn key_text(key: &serde_yaml::Value, written: &dyn Fn(&str) -> String) -> String {
    match key {
        serde_yaml::Value::String(s) => written(s),
        serde_yaml::Value::Number(n) => n.to_string(),
        serde_yaml::Value::Bool(b) => b.to_string(),
        serde_yaml::Value::Tagged(tagged) => key_text(&tagged.value, written),
        _ => String::new(),
    }
}

/// A walk over the parsed file that replaces each variable inside its value.
struct Reading<'a> {
    marked: &'a Marked,
    vars: &'a [Var<'a>],
    value: &'a dyn Fn(&str, usize) -> Option<Result<String, Vec<String>>>,
    needs: Vec<Need>,
    /// A key two variables in keys make the same, and the second of them.
    twice: Option<(String, usize)>,
}

impl Reading<'_> {
    fn node(&mut self, node: &mut serde_yaml::Value, key: &str) {
        use serde_yaml::Value;
        match node {
            Value::Tagged(tagged) if tagged.tag == TAG => {
                let content = match &tagged.value {
                    Value::String(s) => s.clone(),
                    _ => String::new(),
                };
                *node = match self.marked.pieces(&content).as_slice() {
                    [Piece::Var(k)] => self.whole(key, *k),
                    _ => Value::String(self.text(key, &content)),
                };
            }
            Value::Tagged(tagged) => self.node(&mut tagged.value, key),
            Value::String(s) => *s = self.text(key, s),
            Value::Sequence(items) => items.iter_mut().for_each(|item| self.node(item, key)),
            Value::Mapping(map) => {
                let (marked, vars) = (self.marked, self.vars);
                let written = |s: &str| marked.written(s, vars);
                let entries: Vec<(Value, Value)> = std::mem::take(map).into_iter().collect();
                for (k, mut v) in entries {
                    let name = key_text(&k, &written);
                    // The key's first variable, which names it in a message.
                    let raw = key_text(&k, &|s: &str| s.to_string());
                    let first = marked.pieces(&raw).into_iter().find_map(|piece| if let Piece::Var(k) = piece { Some(k) } else { None });
                    let k = match k {
                        Value::String(_) | Value::Tagged(_) => Value::String(name.clone()),
                        other => other,
                    };
                    self.node(&mut v, &join(key, &name));
                    if map.contains_key(&k) && self.twice.is_none() {
                        self.twice = Some((name.clone(), first.unwrap_or(0)));
                    }
                    map.insert(k, v);
                }
            }
            _ => {}
        }
    }

    /// What a variable that is a whole plain value is: what YAML reads it holds, where that is a
    /// boolean, null or a list of texts, and its text otherwise.
    fn whole(&mut self, key: &str, k: usize) -> serde_yaml::Value {
        use serde_yaml::Value;
        let held = match self.resolve(key, k) {
            Ok(held) => held,
            Err(written) => return Value::String(written),
        };
        match serde_yaml::from_str::<Value>(&held) {
            Ok(Value::Bool(b)) => Value::Bool(b),
            Ok(Value::Null) => Value::Null,
            Ok(Value::Sequence(_)) => serde_yaml::from_str::<Vec<String>>(&held).map_or(Value::String(held), |items| Value::Sequence(items.into_iter().map(Value::String).collect())),
            _ => Value::String(held),
        }
    }

    /// `s` with each variable replaced by its text.
    fn text(&mut self, key: &str, s: &str) -> String {
        let pieces: Vec<Piece> = self.marked.pieces(s);
        let mut out = String::with_capacity(s.len());
        for piece in pieces {
            match piece {
                Piece::Text(text) => out.push_str(text),
                Piece::Var(k) => out.push_str(&self.resolve(key, k).unwrap_or_else(|written| written)),
            }
        }
        out
    }

    /// A variable's value in the key `key`, or, where it has none here, the variable as written.
    fn resolve(&mut self, key: &str, k: usize) -> Result<String, String> {
        let Some(var) = self.vars.get(k) else { return Err(String::new()) };
        match (self.value)(key, k) {
            Some(Ok(value)) => Ok(value),
            Some(Err(names)) => {
                self.needs.push(Need { key: key.to_string(), var: k, names });
                Err(var.written.to_string())
            }
            None => Err(var.written.to_string()),
        }
    }
}

/// The parser's offset in `text` of the node at `path` (`migrate.exclude`, `env[1]`), or of its key
/// where `key`: a walk of the parse that stops there with an error the parse places where it stands.
/// A key's text is `written` as [`key_text`] reads it.
fn find(text: &str, path: &str, key: bool, written: &dyn Fn(&str) -> String) -> Option<usize> {
    use serde::de::{self, DeserializeSeed, Deserializer, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor};
    use std::fmt;
    const HERE: &str = "\u{0}the node a message is about";
    #[derive(Clone, Copy)]
    struct Walk<'a> {
        path: &'a str,
        target: &'a str,
        key: bool,
        written: &'a dyn Fn(&str) -> String,
    }
    impl Walk<'_> {
        fn here<E: de::Error>(&self) -> Result<(), E> {
            if !self.key && self.path == self.target { Err(E::custom(HERE)) } else { Ok(()) }
        }
    }
    impl<'de> DeserializeSeed<'de> for Walk<'_> {
        type Value = ();
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_any(self)
        }
    }
    impl<'de> Visitor<'de> for Walk<'_> {
        type Value = ();
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("any node")
        }
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<(), E> {
            self.here()
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<(), E> {
            self.here()
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<(), E> {
            self.here()
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<(), E> {
            self.here()
        }
        fn visit_str<E: de::Error>(self, _: &str) -> Result<(), E> {
            self.here()
        }
        fn visit_unit<E: de::Error>(self) -> Result<(), E> {
            self.here()
        }
        fn visit_none<E: de::Error>(self) -> Result<(), E> {
            self.here()
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            self.here()?;
            let mut i = 0;
            loop {
                let path = format!("{}[{i}]", self.path);
                if seq.next_element_seed(Walk { path: &path, ..self })?.is_none() {
                    return Ok(());
                }
                i += 1;
            }
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            self.here()?;
            while let Some(name) = map.next_key_seed(Key(self))? {
                let path = join(self.path, &name);
                map.next_value_seed(Walk { path: &path, ..self })?;
            }
            Ok(())
        }
        fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<(), A::Error> {
            self.here()?;
            let (_, variant) = data.variant::<de::IgnoredAny>()?;
            variant.newtype_variant_seed(self)
        }
    }
    /// A mapping's key, its text as [`key_text`] reads it.
    struct Key<'a>(Walk<'a>);
    impl<'de> DeserializeSeed<'de> for Key<'_> {
        type Value = String;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<String, D::Error> {
            d.deserialize_any(self)
        }
    }
    impl<'de> Visitor<'de> for Key<'_> {
        type Value = String;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a key")
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<String, E> {
            let name = (self.0.written)(v);
            if self.0.key && join(self.0.path, &name) == self.0.target { Err(E::custom(HERE)) } else { Ok(name) }
        }
        fn visit_bool<E: de::Error>(self, v: bool) -> Result<String, E> {
            self.visit_str(&v.to_string())
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<String, E> {
            self.visit_str(&v.to_string())
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<String, E> {
            self.visit_str(&v.to_string())
        }
        fn visit_f64<E: de::Error>(self, v: f64) -> Result<String, E> {
            self.visit_str(&v.to_string())
        }
        fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<String, A::Error> {
            let (_, variant) = data.variant::<de::IgnoredAny>()?;
            variant.newtype_variant_seed(self)
        }
    }
    match (Walk { path: "", target: path, key, written }).deserialize(serde_yaml::Deserializer::from_str(text)) {
        Err(e) if e.to_string().contains(HERE) => e.location().map(|l| l.index()),
        _ => None,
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
        for text in ["js:\n  codecs:\n    decimal: \"${DECIMAL}\"\n", "js:\n  drivers: '${DRIVERS}'\n", "migrate:\n  strict_checks: ${A:-tr}${B}\n", "migrate:\n  strict_checks: &a ${S}\n"] {
            assert!(parse(text).unwrap_err().unset.is_some(), "{text}");
        }
        // A tag on a key leaves it the key it is, so a command key keeps its variables for its host.
        let p = at("! direct_url: ${DATABASE_URL}\nmigrate:\n  !k schema: ${SCHEMA}\n", &[("DATABASE_URL", "$(touch pwned)"), ("SCHEMA", "x")]).unwrap();
        assert_eq!((p.direct_url.as_deref(), p.migrate.schema.as_deref()), (Some("${DATABASE_URL}"), Some("${SCHEMA}")));
        // An alias is read where it stands, as its own key reads it.
        let p = at("dir: &d ${D}\ndirect_url: *d\n", &[("D", "db")]).unwrap();
        assert_eq!((p.dir.as_deref(), p.direct_url.as_deref()), (Some("db"), Some("${D}")));
        // Two keys that hold variables, written alike, are one key twice.
        let e = at("generators: { \"${G}\": [a], \"${G}\": [b] }\n", &[("G", "x")]).unwrap_err();
        assert!(e.message.starts_with("duplicate entry with key \"${G}\""), "{}", e.message);
        // An error is placed in the file as written, multi-byte text before it included.
        let text = "url: \u{1F600}${X}\ndialect: x\n";
        let e = at(text, &[]).unwrap_err();
        assert_eq!(&text[e.start..e.end], "dialect");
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
