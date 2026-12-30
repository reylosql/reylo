use super::{comment, literal, pascal, plain, titled, Module, RESERVED_TYPES};
use crate::typescript::{bare_name, delimiter_of, geometric, items, kind};
use reylo_engine_core::config::{BloodCodecs, BloodDate, BloodDateTime, BloodDecimal, BloodDuration, BloodInet, BloodInstant, BloodJson, BloodTime, BloodUuid};
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::structured::sqlite_name;
use serde_json::Value;
use std::collections::BTreeSet;

/// JSON of any shape, which keeps every digit of a number.
const ANY_JSON: &str = "std.json.Value";

/// Blood's integer for each JSON Schema format.
const INTEGERS: [(&str, &str); 8] = [("int8", "i8"), ("int16", "i16"), ("int32", "i32"), ("int64", "i64"), ("uint8", "u8"), ("uint16", "u16"), ("uint32", "u32"), ("uint64", "u64")];

/// How a value is read from the driver's `sql.Val`.
#[derive(Clone)]
enum Read {
    /// Through its `sql.FromVal`, which reads an `Option` of it too.
    FromVal,
    /// By a helper.
    By(&'static str),
    /// From a Postgres array's text, element by element.
    Elements { element: Box<Ty>, nullable: bool, delimiter: &'static str },
    /// From a document the statement built, value by value.
    Built(Reader),
}

/// What reads a value inside a document: a function of its own, or an expression over `v`.
#[derive(Clone)]
enum Reader {
    Named(String),
    Over(String),
}

impl Reader {
    /// The call of `helper`, its arguments but the last written, on this reader.
    fn given_to(&self, helper: &str, args: &str) -> String {
        match self {
            Reader::Named(name) => format!("{helper}({args}, {name})"),
            Reader::Over(body) => format!("{helper}({args}) {{ v => {body} }}"),
        }
    }
}

/// A Blood type: how it is spelled, read and bound.
#[derive(Clone)]
pub(super) struct Ty {
    blood: String,
    read: Read,
    /// The `sql.Val` of a value, `@` standing for it.
    bind: String,
    /// Its text as Postgres reads it, which an array's element and a `::rows` member are sent as.
    text: Option<String>,
    /// Its reader as an element of a Postgres array.
    element: Option<Read>,
    /// Its JSON as a `::rows` member, `~` standing for the query and the member a refusal names.
    json: Option<String>,
    /// An enum the module defines, which copies.
    copy: bool,
    /// A document that is JSON's null where its column isn't SQL's: both are `.None`, each written by the
    /// statement for want of a value.
    null: bool,
}

impl Ty {
    fn new(blood: &str, read: Read, bind: &str) -> Self {
        Ty { blood: blood.into(), read, bind: bind.into(), text: None, element: None, json: None, copy: false, null: false }
    }

    /// A type Postgres is sent as text, with no type of its own, so that the server infers the
    /// parameter's as it did when Reylo analyzed the statement: `sql.int` says bigint, and
    /// `left(name, $1)` takes only an integer.
    fn text(blood: &str, read: Read, text: &str, element: Read) -> Self {
        Ty::new(blood, read, &format!("sql.text({text})")).with_text(text, element)
    }

    /// Inside JSON each value is a string of the same text, which `jsonb_to_record` reads by the
    /// column's own input function, so that a NaN or a long numeric arrives whole.
    fn with_text(self, text: &str, element: Read) -> Self {
        Ty { json: Some(format!("std.json.encode({text})")), text: Some(text.into()), element: Some(element), ..self }
    }

    fn with_json(self, json: &str) -> Self {
        Ty { json: Some(json.into()), ..self }
    }

    /// Any value, as the driver has it.
    fn val() -> Self {
        Ty::new("sql.Val", Read::FromVal, "reylo_val(@, ~)?").with_json("reylo_val_json(@, ~)?")
    }

    pub(super) fn name(&self, of: &Value) -> String {
        if (of["nullable"] == true || self.null) && (self.blood != "sql.Val" || matches!(self.read, Read::Built(_))) { format!("Option<{}>", self.blood) } else { self.blood.clone() }
    }

    pub(super) fn read(&self, of: &Value, value: &str) -> String {
        let nullable = of["nullable"] == true;
        if self.blood == "sql.Val" && !matches!(self.read, Read::Built(_)) {
            return format!("{value}.clone()");
        }
        match &self.read {
            Read::FromVal => format!("sql.FromVal.from_val({value})?"),
            Read::By(helper) if nullable => format!("reylo_opt({value}, {helper})?"),
            Read::By(helper) => format!("{helper}({value})?"),
            Read::Elements { element, nullable: holes, delimiter } => {
                let one = Ty { read: element.element.clone().expect("checked where it is made"), ..(**element).clone() };
                let one = one.read(&serde_json::json!({ "nullable": holes }), "e");
                let list = format!("[{one} for e in reylo_elements({value}, '{delimiter}')?]");
                if nullable { format!("if {value} is .Null {{ .None }} else {{ .Some({list}) }}") } else { list }
            }
            Read::Built(reader) => {
                let one = if self.null { null_or(reader).given_to("reylo_built", value) } else { reader.given_to("reylo_built", value) };
                match (nullable, self.null) {
                    (false, _) => format!("{one}?"),
                    (true, true) => format!("if {value} is .Null {{ .None }} else {{ {one}? }}"),
                    (true, false) => format!("if {value} is .Null {{ .None }} else {{ .Some({one}?) }}"),
                }
            }
        }
    }

    /// A parameter's field, and the `sql.Val` of it at `value`. What isn't copied is borrowed, so
    /// that a caller keeps the text or the list it passes, and is copied once here, since the
    /// checker takes a driver's result to hold what its values were made of.
    pub(super) fn param(&self, of: &Value, value: &str) -> (String, String) {
        let bind = |value: &str| self.bind.replace('@', value);
        let text = self.blood == "str";
        let bytes = self.blood == "Vec<u8>";
        if of["nullable"] == true && self.blood != "sql.Val" {
            let name = if self.copies() { format!("Option<{}>", self.blood) } else { format!("view Option<{}>", self.blood) };
            let some = bind(if text || bytes { "v.clone()" } else { "v" });
            return (name, format!("match {value} {{ .Some(v) => {some}, .None => sql.null() }}"));
        }
        if self.copies() {
            return (self.blood.clone(), bind(value));
        }
        if text {
            return ("view str".into(), bind(&format!("{value}.to_owned()")));
        }
        if bytes {
            return ("[u8]".into(), bind(&format!("{value}.to_vec()")));
        }
        if self.blood == "sql.Val" {
            return ("view sql.Val".into(), bind(&format!("{value}.to_owned()")));
        }
        // A list as a slice, which a literal fills too; JSON's own encoder takes none.
        let list = self.blood.strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')).filter(|_| !matches!(self.read, Read::By("reylo_json")));
        (list.map_or_else(|| format!("view {}", self.blood), |item| format!("[{item}]")), bind(value))
    }

    /// Whether Blood copies a value of it rather than moves it.
    fn copies(&self) -> bool {
        self.copy
            || matches!(self.blood.as_str(), "bool" | "i16" | "i32" | "i64" | "u32" | "f32" | "f64" | "decimal.Decimal" | "std.Uuid" | "std.sys.IpAddr" | "trie.IpNet")
            || self.blood.starts_with("std.time.")
    }
}

/// A value's own type, under the literals and the lists of values that only narrow it.
fn physical(mut t: &Value) -> &Value {
    while matches!(kind(t), "literal" | "enum") {
        t = &t["type"];
    }
    t
}

/// The name of a Postgres enum type, `public.mood`, which a CHECK's list of values has none of.
fn enum_type(t: &Value) -> Option<&str> {
    t["label"].as_str().filter(|l| l.contains('.'))
}

/// JSON of any shape as its text, which `null` is one of.
const JSON_TEXT: &str = ".Ok(v.encode())";

/// Whether a value that can be null is an `Option`, and not of a type that holds a null itself.
fn optional(name: &str, reader: &Reader, nullable: bool) -> bool {
    nullable && name != ANY_JSON && name != "sql.Val" && !matches!(reader, Reader::Over(body) if body == JSON_TEXT)
}

fn null_or(reader: &Reader) -> Reader {
    Reader::Over(reader.given_to("reylo_null", "v"))
}

/// A scalar in a document. Postgres writes one as the text an array of its type has, a number and a
/// truth value as JSON's own and a timestamp in a style of JSON's, and SQLite as a value of the kind
/// its column holds.
fn leaf(dialect: Dialect, t: &Value, ty: &Ty) -> Result<(String, Reader), String> {
    let (cell, read) = match (dialect, kind(physical(t))) {
        (Dialect::Postgres, "boolean") => ("reylo_truth", ty.element.as_ref()),
        (Dialect::Postgres, "integer" | "float" | "decimal") => ("reylo_digits", ty.element.as_ref()),
        (Dialect::Postgres, "datetime" | "instant") if ty.blood == "str" => ("reylo_moment", ty.element.as_ref()),
        (Dialect::Postgres, _) => ("reylo_leaf", ty.element.as_ref()),
        _ => ("reylo_cell", Some(&ty.read)),
    };
    let one = match read {
        Some(_) if ty.blood == "sql.Val" => ".Ok(c.clone())".into(),
        Some(Read::FromVal) => "try { sql.FromVal.from_val(c)? }".into(),
        Some(Read::By(helper)) => format!("try {{ {helper}(c)? }}"),
        _ => return Err("no Blood type for a value in the JSON it builds: cast it to text".into()),
    };
    Ok((ty.blood.clone(), Reader::Over(format!("{cell}(v) {{ c => {one} }}"))))
}

fn postgres(t: &Value, codecs: &BloodCodecs) -> Ty {
    let t = physical(t);
    let label = t["label"].as_str().unwrap_or_default();
    match kind(t) {
        "boolean" => Ty::new("bool", Read::FromVal, "sql.bool(@)").with_text("\"${@}\"", Read::By("reylo_bool")),
        "integer" => match (t["bits"].as_u64(), t["unsigned"] == true) {
            (Some(16), false) => Ty::text("i16", Read::FromVal, "\"${@}\"", Read::By("reylo_int")),
            (Some(32), false) => Ty::text("i32", Read::FromVal, "\"${@}\"", Read::By("reylo_int")),
            (Some(32), true) => Ty::text("u32", Read::FromVal, "\"${@}\"", Read::By("reylo_int")),
            _ => Ty::new("i64", Read::FromVal, "sql.int(@)").with_text("\"${@}\"", Read::By("reylo_int")),
        },
        "float" if t["mantissa_bits"].as_u64().is_some_and(|bits| bits <= 23) => Ty::text("f32", Read::FromVal, "\"${@}\"", Read::By("reylo_float32")),
        "float" => Ty::new("f64", Read::FromVal, "sql.real(@)").with_text("\"${@}\"", Read::By("reylo_float")),
        "bytes" if label == "bytea" => Ty::new("Vec<u8>", Read::FromVal, "sql.bytes(@.view_of())").with_text("reylo_hex(@)", Read::By("reylo_bytes")),
        "uuid" if codecs.uuid != Some(BloodUuid::Text) => Ty::text("std.Uuid", Read::By("reylo_uuid"), "@.text()", Read::By("reylo_uuid")),
        "date" => dated("date", codecs).unwrap_or_else(text),
        "time" if t["offset"] != true => dated("time", codecs).unwrap_or_else(text),
        "datetime" => dated("timestamp", codecs).unwrap_or_else(text),
        "instant" => dated("timestamptz", codecs).unwrap_or_else(text),
        // `decimal.Decimal` holds 28 digits, and refuses a value of more.
        "decimal" if codecs.decimal != Some(BloodDecimal::Text) => {
            Ty::text("decimal.Decimal", Read::By("reylo_decimal"), "@.to_str()", Read::By("reylo_decimal"))
        }
        // Every amount of money fits. It is sent in the form only a locale like C's reads, since one
        // that groups by dots would read 1234.50 as 123450.
        "opaque" if label == "money" && codecs.decimal != Some(BloodDecimal::Text) => {
            Ty::text("decimal.Decimal", Read::By("reylo_money"), "reylo_money_text(@)", Read::By("reylo_money"))
        }
        // An address alone: an `inet` that names a network's prefix too is refused. A `cidr` is a network.
        "union" if label == "inet" && codecs.inet == Some(BloodInet::Typed) => Ty::text("std.sys.IpAddr", Read::By("reylo_ip"), "@.text()", Read::By("reylo_ip")),
        "union" if label == "cidr" && codecs.inet == Some(BloodInet::Typed) => Ty::text("trie.IpNet", Read::By("reylo_network"), "@.text()", Read::By("reylo_network")),
        // Hours at most: a month or a day has no fixed length, and an interval of either is refused.
        "duration" if codecs.duration == Some(BloodDuration::Typed) => {
            Ty::text("std.time.Duration", Read::By("reylo_duration"), "\"${@.ns / 1000} microseconds\"", Read::By("reylo_duration"))
        }
        // The driver hands every other type over as the text Postgres writes.
        _ => text(),
    }
}

/// The text the database writes.
fn text() -> Ty {
    Ty::new("str", Read::FromVal, "sql.text(@)").with_text("@.clone()", Read::FromVal)
}

/// A date's or a time's type, by Postgres's name for it, unless the project reads it as text.
fn dated(name: &str, codecs: &BloodCodecs) -> Option<Ty> {
    let own = |blood: &str, read: &'static str, text: &str| Some(Ty::text(blood, Read::By(read), text, Read::By(read)));
    match name {
        "date" if codecs.date != Some(BloodDate::Text) => own("std.time.Date", "reylo_date", "std.time.format_date(@)"),
        "time" if codecs.time != Some(BloodTime::Text) => own("std.time.TimeOfDay", "reylo_time", "reylo_time_text(@)"),
        "timestamp" if codecs.datetime != Some(BloodDateTime::Text) => own("std.time.DateTime", "reylo_datetime", "reylo_datetime_text(@)"),
        "timestamptz" if codecs.instant != Some(BloodInstant::Text) => own("std.time.Timestamp", "reylo_timestamp", "\"${reylo_datetime_text(std.time.utc(@))}Z\""),
        _ => None,
    }
}

/// SQLite's affinity of a declared type, by its five rules: a column that isn't STRICT can hold a
/// value of another type, which fails to read as this one rather than reading as something else.
fn sqlite(t: &Value, codecs: &BloodCodecs) -> Ty {
    let t = physical(t);
    let integer = || Ty::new("i64", Read::FromVal, "sql.int(@)").with_json("std.json.encode(@)");
    let real = || Ty::new("f64", Read::FromVal, "sql.real(reylo_real(@, ~)?)").with_json("reylo_real_json(@, ~)?");
    let text = || Ty::new("str", Read::FromVal, "sql.text(@)").with_json("std.json.encode(@)");
    // The statement reads a blob's hexadecimal out of the JSON.
    let blob = || Ty::new("Vec<u8>", Read::FromVal, "sql.bytes(@.view_of())").with_json("std.json.encode(std.enc.hex_str(@.view_of()))");
    let boolean = || Ty::new("bool", Read::FromVal, "sql.bool(@)").with_json("std.json.encode(@)");
    // A column declared a date or a time is read from the text SQLite's date functions write, as
    // Reylo for Rust reads one, and refuses a number, which counts seconds, milliseconds or days. A
    // `check (typeof(…) = 'text')` makes it a string of that declared name.
    if let ("string" | "union", Some(name)) = (kind(t), t["label"].as_str().and_then(sqlite_date)) {
        return dated(name, codecs).unwrap_or_else(self::text);
    }
    if let ("string" | "union", Some("uuid")) = (kind(t), t["label"].as_str().map(sqlite_name).as_deref()) {
        return if codecs.uuid == Some(BloodUuid::Text) { self::text() } else { Ty::new("std.Uuid", Read::By("reylo_sqlite_uuid"), "sql.text(@.text())") };
    }
    match kind(t) {
        "boolean" => boolean(),
        "integer" => integer(),
        "float" => real(),
        "string" => text(),
        "bytes" => blob(),
        "union" => match t["label"].as_str().map(str::to_ascii_uppercase).as_deref() {
            Some("BOOL" | "BOOLEAN") => boolean(),
            Some(d) if d.contains("INT") => integer(),
            Some(d) if ["CHAR", "CLOB", "TEXT"].iter().any(|n| d.contains(n)) => text(),
            Some(d) if d.contains("BLOB") => blob(),
            Some(d) if ["REAL", "FLOA", "DOUB"].iter().any(|n| d.contains(n)) => real(),
            _ => Ty::val(),
        },
        _ => Ty::val(),
    }
}

/// Whether a SQLite column is declared a date, a time or a UUID, each of which it can hold in more
/// than one form.
fn sqlite_formed(declared: &str) -> bool {
    sqlite_date(declared).is_some() || sqlite_name(declared) == "uuid"
}

/// Postgres's name for the date or time a SQLite column is declared.
fn sqlite_date(declared: &str) -> Option<&'static str> {
    Some(match sqlite_name(declared).as_str() {
        "date" => "date",
        "time" | "time without time zone" => "time",
        "datetime" | "timestamp" | "timestamp without time zone" => "timestamp",
        "timestamptz" | "timestamp with time zone" => "timestamptz",
        _ => return None,
    })
}

impl Module {
    pub(super) fn column(&mut self, dialect: Dialect, column: &Value, own: &str) -> Result<Ty, String> {
        // The type every statement gives the column, whichever of its values this one's tests leave.
        let ty = column.get("whole").unwrap_or(&column["type"]);
        self.ty(dialect, ty, own, column["name"].as_str().unwrap_or_default())
    }

    pub(super) fn param(&mut self, dialect: Dialect, param: &Value, own: &str) -> Result<Ty, String> {
        self.sending = true;
        self.written = param.get("schema").cloned();
        let ty = self.sent(dialect, param, own);
        self.sending = false;
        self.written = None;
        ty
    }

    fn sent(&mut self, dialect: Dialect, param: &Value, own: &str) -> Result<Ty, String> {
        if !items(&param["members"]).is_empty() {
            return self.structured(dialect, param, own);
        }
        // SQLite keeps and compares a date or a UUID as it is given, in a form only the application knows.
        if dialect == Dialect::Sqlite && physical(&param["type"])["label"].as_str().is_some_and(sqlite_formed) {
            return Ok(if kind(physical(&param["type"])) == "string" { text() } else { Ty::val() });
        }
        self.ty(dialect, &param["type"], own, param["name"].as_str().unwrap_or_default())
    }

    /// A `::row(…)` or a `::rows(…)`: a struct of its members, bound as the JSON the statement reads
    /// them from. A member written `name?` is left out where it is `.None`, for the column's default.
    fn structured(&mut self, dialect: Dialect, param: &Value, own: &str) -> Result<Ty, String> {
        let t = &param["type"];
        let many = kind(t) == "array";
        let row = if many { &t["element"]["type"] } else { t };
        let name = if many { format!("{own}Item") } else { own.to_string() };
        let mut fields = String::new();
        let mut members = String::new();
        let mut seen = BTreeSet::new();
        for (i, member) in items(&row["fields"]).iter().enumerate() {
            let raw = member["name"].as_str().unwrap_or_default();
            let (id, plain) = plain(raw, &mut seen).ok_or_else(|| format!("the member {raw:?} makes no field's name: name it with letters, digits and _"))?;
            // The member's type carries its affinity, NUMERIC for a date, and `written` the name it was given.
            let formed = dialect == Dialect::Sqlite && param["members"][i]["written"].as_str().is_some_and(sqlite_formed);
            self.written = param["members"][i].get("schema").cloned();
            let ty = if formed { text() } else { self.ty(dialect, &member["type"], &format!("{name}{}", titled(&plain)), raw)? };
            let mut json = ty.json.clone().ok_or_else(|| format!("{raw}: no Blood value for its type in ::rows"))?;
            // A document that is JSON's null would arrive as SQL's, which `.None` is for.
            if kind(&member["type"]) == "json" && (ty.blood == ANY_JSON || ty.blood == "str" || ty.blood.starts_with("Option<")) {
                json = format!("reylo_document({json}, ~)?");
            }
            // What refuses a value names the query and the member.
            let json = json.replace('~', &format!("{}, {}", literal(&self.source), literal(raw)));
            let (optional, nullable) = (member["optional"] == true, member["nullable"] == true);
            let value = format!("v.{id}");
            let (spelled, sent) = if optional || nullable {
                let none = if optional { ".None" } else { ".Some(\"null\")" };
                (format!("Option<{}>", ty.blood), format!("match {value} {{ .Some(x) => Option.Some({}), .None => {none} }}", json.replace('@', "x")))
            } else {
                (ty.blood.clone(), format!("Option.Some({})", json.replace('@', &value)))
            };
            if optional && !nullable {
                fields.push_str("    /// `.None` leaves the column's default.\n");
            }
            fields.push_str(&format!("    pub {id}: {spelled},\n"));
            members.push_str(&format!("        ({}, {sent}),\n", literal(raw)));
        }
        let (fails, raised) = if members.contains(")?") { (" fails { Unreadable }", "?") } else { ("", "") };
        self.define(&name, format!("pub struct {name} {{\n{fields}}}\n\npriv fn {name}.json(v: {name}) -> str{fails} {{\n    reylo_object([\n{members}    ])\n}}\n"))?;
        Ok(if many {
            Ty::new(&format!("Vec<{name}>"), Read::FromVal, &format!("sql.text(reylo_list([e.json(){raised} for e in @]))"))
        } else {
            Ty::new(&name, Read::FromVal, &format!("sql.text(@.json(){raised})"))
        })
    }

    fn ty(&mut self, dialect: Dialect, t: &Value, own: &str, column: &str) -> Result<Ty, String> {
        let pg = dialect == Dialect::Postgres;
        Ok(match kind(t) {
            // A Postgres enum type of one label is one still, and a CHECK's one value is text.
            "enum" | "literal" if kind(&t["type"]) == "string" && (kind(t) == "enum" || enum_type(t).is_some()) => self.enumeration(t, column)?,
            "json" => {
                let name = match self.written.take() {
                    Some(schema) => self.held(own, &schema, true)?,
                    None => self.json(own, &t["schema"])?,
                };
                if name == ANY_JSON && self.codecs.json == Some(BloodJson::Text) {
                    // Its text as it is. Postgres checks a parameter's, and SQLite takes any text.
                    let checked = "reylo_json_text(@, ~)?";
                    let bind = if pg { "sql.text(@)".into() } else { format!("sql.text({checked})") };
                    return Ok(Ty { json: Some(checked.into()), bind, ..self::text() });
                }
                // Blood writes a NaN or an infinity as a null. The type is named, since Blood 0.0.26 can't
                // compile the call where it is inferred from a borrowed field.
                let encoded = if std::mem::take(&mut self.floats) && self.sending { format!("reylo_sent_json<{name}>(@, ~)?") } else { "std.json.encode(@)".into() };
                let encoded = encoded.as_str();
                Ty::new(&name, Read::By("reylo_json"), &format!("sql.text({encoded})")).with_text(encoded, Read::By("reylo_json")).with_json(encoded)
            }
            "json_encoded" => {
                let value = &t["value"];
                let (name, reader) = self.document(dialect, &value["type"], own, column)?;
                Ty { null: optional(&name, &reader, value["nullable"] == true), ..Ty::new(&name, Read::Built(reader), "") }
            }
            "array" if pg && matches!(bare_name(t).as_str(), "vector" | "halfvec") => {
                Ty::text("Vec<f32>", Read::By("reylo_vector"), "reylo_vector_text(@)", Read::By("reylo_vector"))
            }
            // An extension's type can be described as a list and written as something else, as pgvector's is.
            "array" if pg && bare_name(t).starts_with('_') => {
                let nullable = t["element"]["nullable"] == true;
                let element = self.ty(dialect, &t["element"]["type"], &format!("{own}Item"), column)?;
                let Some(text) = &element.text else { return Err("no Blood type for its elements: build a list with json_agg".into()) };
                let one = if nullable { format!("match e {{ .Some(v) => Option.Some({}), .None => .None }}", text.replace('@', "v")) } else { format!("Option.Some({})", text.replace('@', "e")) };
                let delimiter = delimiter_of(&t["element"]["type"]).unwrap_or(",");
                let list = format!("reylo_array_text([{one} for e in @], \"{delimiter}\")");
                let name = format!("Vec<{}>", element.name(&t["element"]));
                let json = format!("std.json.encode({list})");
                Ty::new(&name, Read::Elements { element: Box::new(element), nullable, delimiter }, &format!("sql.text({list})")).with_json(&json)
            }
            // A geometric type is described by its parts, and `(1,2)` is how Postgres writes and reads it.
            "struct" if pg && geometric(t).is_some() => text(),
            // Postgres writes a row as `(1,"a, b")`, which is no value of any field's type.
            "struct" | "opaque" if pg && (kind(t) == "struct" || t["label"] == "record") => {
                return Err("a row has no Blood type: build it with json_build_object".into());
            }
            _ if pg => postgres(t, &self.codecs),
            _ => sqlite(t, &self.codecs),
        })
    }

    /// An enum of text, one for every query that has it, so that a value one reads another takes: a
    /// Postgres enum type under its own name, and the values a CHECK lists under the column's, as a
    /// type is whose name is in another alphabet.
    fn enumeration(&mut self, t: &Value, column: &str) -> Result<Ty, String> {
        let values = if kind(t) == "literal" { std::slice::from_ref(t) } else { items(&t["values"]) };
        let labels: Vec<&str> = values.iter().filter_map(|v| v["value"].as_str()).collect();
        let label = enum_type(t);
        let own = label.and_then(|_| pascal(&bare_name(t)));
        let mut name = own.or_else(|| pascal(column)).ok_or_else(|| format!("the values of {column:?} make no type's name: alias the column"))?;
        // An enum type named `option` can't be renamed by an alias.
        if RESERVED_TYPES.contains(&name.as_str()) {
            name.push_str("Value");
        }
        let variants = variants(&labels);
        let list = variants.iter().map(|v| format!("    {v},\n")).collect::<String>();
        let reads = labels.iter().zip(&variants).map(|(l, v)| format!("            {} => .{v},\n", literal(l))).collect::<String>();
        let writes = labels.iter().zip(&variants).map(|(l, v)| format!("        .{v} => {},\n", literal(l))).collect::<String>();
        let from = label.map(|l| format!("/// Postgres's enum `{l}`.\n")).unwrap_or_default();
        let definition = format!(
            "{from}@derive(Copy, Eq, Show)\npub enum {name} {{\n{list}}}\n\n/// The value as the database has it.\npub fn {name}.label(v: {name}) -> str {{\n    match v {{\n{writes}    }}\n}}\n\nimpl sql.FromVal for {name} {{\n    fn from_val(v: sql.Val) -> Self fails {{ sql.Error }} {{\n        let .Some(s) = v.as_str() else {{ fail sql.Error.Decode }}\n        match s {{\n{reads}            _ => fail sql.Error.Decode,\n        }}\n    }}\n}}\n\nimpl sql.ToVal for {name} {{\n    fn to_val(v: Self) -> sql.Val fails {{ sql.Error }} {{ sql.text(v.label()) }}\n}}\n"
        );
        match self.shared.get(&name) {
            Some(same) if *same == definition => {}
            None if !self.defined.contains_key(&name) => {
                self.defined.insert(name.clone(), definition.clone());
                self.shared.insert(name.clone(), definition);
            }
            // An alias names a list of values, and never a Postgres enum type.
            _ if label.is_some() => return Err(format!("another query has a different {name}: write one of the two with another --out")),
            _ => return Err(format!("another query has a different {name}: alias this column, or rename the parameter, as `status as order_status`")),
        }
        Ok(Ty { copy: true, ..Ty::text(&name, Read::FromVal, "@.label()", Read::FromVal) })
    }

    /// The type of a value in a document the statement built, and its reader. A value a column holds
    /// too is read as that column is, from the same text. What JSON alone can hold, and what may be
    /// of several types, is JSON still.
    fn document(&mut self, dialect: Dialect, t: &Value, own: &str, column: &str) -> Result<(String, Reader), String> {
        let as_text = self.codecs.json == Some(BloodJson::Text);
        let any = || if as_text { ("str".to_string(), Reader::Over(JSON_TEXT.into())) } else { (ANY_JSON.to_string(), Reader::Over(".Ok(v.clone())".into())) };
        let pg = dialect == Dialect::Postgres;
        Ok(match kind(t) {
            "json" if t["schema"].is_object() => {
                // The slot says whether it can be null.
                let name = self.json(own, &nullable(&t["schema"]).unwrap_or_else(|| t["schema"].clone()))?;
                self.floats = false;
                if name == ANY_JSON { any() } else { (name.clone(), Reader::Over(format!("reylo_described<{name}>(v)"))) }
            }
            "json" | "null" | "never" | "unknown" => any(),
            "struct" if t["extra"].is_object() => any(),
            "struct" if !pg || geometric(t).is_none() => self.built(dialect, t, own)?,
            // PostGIS and hstore write JSON of a form of their own, which is no text of theirs.
            "map" if t["label"].is_string() => any(),
            "geometry" if bare_name(t) == "geometry" => any(),
            // Postgres writes its catalogs' two lists of numbers as lists.
            "opaque" if t["label"].is_null() || matches!(bare_name(t).as_str(), "record" | "int2vector" | "oidvector") => any(),
            "map" => {
                let (name, reader) = self.place(dialect, &t["value"], &format!("{own}Value"), column)?;
                (format!("std.BTreeMap<str, {name}>"), Reader::Over(reader.given_to("reylo_entries", "v")))
            }
            // A list the statement builds, or an array of Postgres's, whose other types write a text.
            "array" if t["label"].is_null() || pg && bare_name(t).starts_with('_') => {
                let (name, reader) = self.place(dialect, &t["element"], &format!("{own}Item"), column)?;
                (format!("Vec<{name}>"), Reader::Over(reader.given_to("reylo_items", "v")))
            }
            // Blood compares and shows a tuple of two to four.
            "tuple" if t["rest"].is_null() && items(&t["optional_elements"]).is_empty() && (2..=4).contains(&items(&t["elements"]).len()) => {
                let elements = items(&t["elements"]);
                let mut names = Vec::new();
                let mut reads = Vec::new();
                for (i, element) in elements.iter().enumerate() {
                    let (name, reader) = self.place(dialect, element, &format!("{own}{}", i + 1), column)?;
                    names.push(name);
                    reads.push(format!("{}?", reader.given_to("reylo_nth", &format!("v, {i}, {}", elements.len()))));
                }
                (format!("({})", names.join(", ")), Reader::Over(format!("try {{ ({}) }}", reads.join(", "))))
            }
            "tuple" => any(),
            "union" if t["label"].is_null() => {
                let members = items(&t["members"]);
                if members.iter().all(|m| self.written_as_text(dialect, m)) { leaf(dialect, t, &self::text())? } else { any() }
            }
            // One label a test of the statement left, or the only one there is: the type doesn't say.
            "literal" if enum_type(t).is_some() => leaf(dialect, t, &self::text())?,
            // A list of values is named after its place, since one key can have others elsewhere: only a
            // column's or a parameter's takes the short name, which an alias can change.
            "enum" if kind(&t["type"]) == "string" => {
                let ty = self.enumeration(t, own)?;
                leaf(dialect, t, &ty)?
            }
            _ => {
                let ty = self.ty(dialect, t, own, column)?;
                leaf(dialect, t, &ty)?
            }
        })
    }

    /// Whether a value of `t` is text in every document, of whatever type its column is.
    fn written_as_text(&self, dialect: Dialect, t: &Value) -> bool {
        let t = physical(t);
        match kind(t) {
            "string" | "date" | "time" | "datetime" | "instant" | "duration" | "uuid" | "bytes" | "range" | "multirange" | "xml" => true,
            "struct" => dialect == Dialect::Postgres && geometric(t).is_some(),
            _ => false,
        }
    }

    /// The type of a slot of a document, which holds JSON's null where it can be null.
    fn place(&mut self, dialect: Dialect, slot: &Value, own: &str, column: &str) -> Result<(String, Reader), String> {
        let (name, reader) = self.document(dialect, &slot["type"], own, column)?;
        Ok(if optional(&name, &reader, slot["nullable"] == true) { (format!("Option<{name}>"), null_or(&reader)) } else { (name, reader) })
    }

    /// The struct of an object the statement built, or of a composite type's fields, with its reader.
    fn built(&mut self, dialect: Dialect, t: &Value, name: &str) -> Result<(String, Reader), String> {
        let mut fields = String::new();
        let mut reads = String::new();
        let mut seen = BTreeSet::new();
        for slot in items(&t["fields"]) {
            let key = slot["name"].as_str().unwrap_or_default();
            let (id, plain) = plain(key, &mut seen).ok_or_else(|| format!("the JSON key {key:?} makes no field's name: name it with letters, digits and _"))?;
            let of = format!("{name}{}", titled(&plain));
            let args = format!("v, {}", literal(key));
            let (ty, read) = if slot["optional"] == true {
                // A key that may be missing, and one that may be null too, are told apart.
                let (ty, reader) = self.document(dialect, &slot["type"], &of, key)?;
                match slot["nullable"] == true {
                    true => (format!("std.FieldPatch<{ty}>"), reader.given_to("reylo_patch", &args)),
                    false => (format!("Option<{ty}>"), reader.given_to("reylo_maybe", &args)),
                }
            } else {
                let (ty, reader) = self.place(dialect, slot, &of, key)?;
                (ty, reader.given_to("reylo_key", &args))
            };
            fields.push_str(&format!("{}    pub {id}: {ty},\n", comment(slot)));
            reads.push_str(&format!("            {id}: {read}?,\n"));
        }
        // Blood refuses a `try` nothing fails in.
        let read = if reads.is_empty() { format!("    .Ok({name} {{}})\n") } else { format!("    try {{\n        {name} {{\n{reads}        }}\n    }}\n") };
        self.define(name, format!("@derive(Eq, Show)\npub struct {name} {{\n{fields}}}\n\npriv fn {name}.read(v: std.json.Value) -> Result<{name}, ReyloMisread> {{\n{read}}}\n"))?;
        Ok((name.into(), Reader::Named(format!("{name}.read"))))
    }

    /// The Blood type of the JSON a schema describes, whose structs and enums are the query's own.
    fn json(&mut self, name: &str, schema: &Value) -> Result<String, String> {
        if let Some(inner) = nullable(schema) {
            let ty = self.json(name, &inner)?;
            // JSON's own null is one of the values `std.json.Value` holds.
            return Ok(if ty == ANY_JSON { ty } else { format!("Option<{ty}>") });
        }
        if schema["anyOf"].as_array().is_some_and(|any| any.iter().all(|v| v["type"] == "string" || v["enum"].as_array().is_some_and(|a| a.iter().all(Value::is_string)))) {
            return Ok("str".into());
        }
        let labels: Option<Vec<&str>> = schema["enum"].as_array().and_then(|a| a.iter().map(Value::as_str).collect());
        Ok(match schema["type"].as_str().unwrap_or_default() {
            // An object that takes other keys stays whole: a struct would drop them.
            "object" if schema["properties"].is_object() && schema["additionalProperties"] == false => self.object(name, schema, Self::json)?,
            "array" if schema["items"].is_object() => {
                format!("Vec<{}>", self.json(&format!("{name}Item"), &schema["items"])?)
            }
            "integer" | "number" if schema["format"].as_str().is_some_and(|f| INTEGERS.iter().any(|(name, _)| *name == f)) => {
                INTEGERS.iter().find(|(name, _)| schema["format"] == *name).expect("a format listed").1.into()
            }
            "number" if schema["format"] == "decimal" => ANY_JSON.into(),
            "number" => {
                self.floats = true;
                "f64".into()
            }
            "boolean" => "bool".into(),
            "string" => match labels {
                // `@std.Json` renames nothing to an empty text.
                Some(labels) if !labels.contains(&"") => {
                    self.labels(name, &labels)?
                }
                _ => "str".into(),
            },
            _ => ANY_JSON.into(),
        })
    }

    /// The struct of an object's properties, each of the type `inner` gives its schema.
    fn object(&mut self, name: &str, schema: &Value, inner: impl Fn(&mut Self, &str, &Value) -> Result<String, String>) -> Result<String, String> {
        let mut fields = String::new();
        let mut seen = BTreeSet::new();
        for (key, value) in schema["properties"].as_object().into_iter().flatten() {
            let (id, plain) = plain(key, &mut seen).ok_or_else(|| format!("the JSON key {key:?} makes no field's name: name it with letters, digits and _"))?;
            let ty = inner(self, &format!("{name}{}", titled(&plain)), value)?;
            let required = items(&schema["required"]).iter().any(|k| k == key);
            // A key that may be left out is left out again when it is sent, and one that may be
            // null too is told apart from it.
            let bare = ty.strip_prefix("Option<").and_then(|t| t.strip_suffix('>'));
            let ty = match bare {
                _ if required => ty,
                Some(bare) => format!("std.FieldPatch<{bare}>"),
                None if ty == ANY_JSON => format!("std.FieldPatch<{ty}>"),
                None => format!("Option<{ty}>"),
            };
            let mut attributes = Vec::new();
            if plain != *key {
                attributes.push(format!("rename: {}", literal(key)));
            }
            if !required {
                attributes.push("omit_empty: true".to_string());
            }
            let attributes = if attributes.is_empty() { String::new() } else { format!("@std.Json({}) ", attributes.join(", ")) };
            fields.push_str(&format!("    {attributes}pub {id}: {ty},\n"));
        }
        self.define(name, format!("@derive(std.Json, Eq, Show)\npub struct {name} {{\n{fields}}}\n"))?;
        Ok(name.into())
    }

    fn labels(&mut self, name: &str, labels: &[&str]) -> Result<String, String> {
        let list = labels.iter().zip(variants(labels)).map(|(l, v)| format!("    @std.Json(rename: {}) {v},\n", literal(l))).collect::<String>();
        self.define(name, format!("@derive(Copy, std.Json, Eq, Show)\npub enum {name} {{\n{list}}}\n"))?;
        Ok(name.into())
    }

    /// The type of a parameter whose cast writes its schema, `:p::jsonb('…')`, which the statement
    /// sent leaves out: every value of the type is one the schema takes, or the schema is refused.
    fn held(&mut self, name: &str, schema: &Value, whole: bool) -> Result<String, String> {
        let beyond = |what: &str| format!("the JSON Schema has {what}, which no Blood type holds a value to: leave it out, or check it in the database");
        if schema == true {
            return Ok(ANY_JSON.into());
        }
        let Some(keys) = schema.as_object() else { return Err(beyond("a schema that takes no value")) };
        const HELD: [&str; 13] = ["$schema", "$id", "$comment", "title", "description", "examples", "type", "properties", "required", "additionalProperties", "items", "enum", "format"];
        if let Some(key) = keys.keys().find(|key| !HELD.contains(&key.as_str())) {
            return Err(beyond(&format!("`{key}`")));
        }
        if schema["type"].is_array() {
            let inner = nullable(schema).ok_or_else(|| beyond("a `type` of several"))?;
            let mut inner = inner;
            if let Some(values) = inner["enum"].as_array_mut() {
                let all = values.len();
                values.retain(|v| !v.is_null());
                if values.len() == all {
                    return self.held(name, &inner, false);
                }
            }
            return Ok(format!("Option<{}>", self.held(name, &inner, false)?));
        }
        let kind = schema["type"].as_str().unwrap_or(if schema["enum"].is_array() { "string" } else { "" });
        if kind != "string" && !schema["enum"].is_null() {
            return Err(beyond("an `enum` that isn't all text"));
        }
        if !schema["format"].is_null() && !matches!(kind, "integer" | "number") {
            return Err(beyond("a `format` of text"));
        }
        let format = schema["format"].as_str();
        Ok(match kind {
            "" if ["properties", "required", "additionalProperties", "items"].iter().all(|key| schema[*key].is_null()) => ANY_JSON.into(),
            "" => return Err(beyond("no `type`")),
            "object" => {
                let properties = schema["properties"].as_object().filter(|p| !p.is_empty());
                if items(&schema["required"]).iter().any(|key| !key.as_str().is_some_and(|key| properties.is_some_and(|p| p.contains_key(key)))) {
                    return Err(beyond("a `required` key it doesn't describe"));
                }
                match (properties, &schema["additionalProperties"]) {
                    (Some(_), Value::Null | Value::Bool(_)) => self.object(name, schema, |module, name, schema| module.held(name, schema, false))?,
                    (None, Value::Null | Value::Bool(true)) if whole => format!("std.Map<str, {ANY_JSON}>"),
                    (None, Value::Null | Value::Bool(true)) => return Err(beyond("an object inside it with no `properties`")),
                    _ => return Err(beyond("an `additionalProperties` that is a schema, or `false` with no `properties`")),
                }
            }
            "array" if schema["items"].is_null() => format!("Vec<{ANY_JSON}>"),
            "array" => format!("Vec<{}>", self.held(&format!("{name}Item"), &schema["items"], false)?),
            "integer" => match format {
                None => "i64".into(),
                Some(format) => INTEGERS.iter().find(|(name, _)| *name == format).ok_or_else(|| beyond(&format!("the format `{format}`")))?.1.into(),
            },
            "number" if matches!(format, None | Some("double")) => {
                self.floats = true;
                "f64".into()
            }
            "boolean" => "bool".into(),
            "string" => match schema["enum"].as_array() {
                None => "str".into(),
                Some(values) => match values.iter().map(|v| v.as_str().filter(|v| !v.is_empty())).collect::<Option<Vec<_>>>() {
                    Some(labels) if !labels.is_empty() => self.labels(name, &labels)?,
                    _ => return Err(beyond("an `enum` that isn't all text")),
                },
            },
            other => return Err(beyond(&format!("the type `{other}`{}", format.map(|f| format!(" of format `{f}`")).unwrap_or_default()))),
        })
    }
}

/// The schema of a value that may be null, without the null: a list of types, or an `anyOf`.
fn nullable(schema: &Value) -> Option<Value> {
    if let Some(types) = schema["type"].as_array() {
        let rest: Vec<&Value> = types.iter().filter(|t| *t != "null").collect();
        if let ([one], true) = (rest.as_slice(), rest.len() < types.len()) {
            let mut inner = schema.clone();
            inner["type"] = (*one).clone();
            return Some(inner);
        }
    }
    let any = schema["anyOf"].as_array()?;
    let rest: Vec<&Value> = any.iter().filter(|t| t["type"] != "null").collect();
    match rest.as_slice() {
        [one] if any.len() == 2 => Some((*one).clone()),
        [_, _, ..] if rest.len() < any.len() => Some(serde_json::json!({ "anyOf": rest })),
        _ => None,
    }
}

/// A variant's name for each value, `Value1` for one that makes none and a number after one taken.
fn variants(labels: &[&str]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    labels
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let name = pascal(label).filter(|n| !matches!(n.as_str(), "Self" | "String" | "Substring")).unwrap_or_else(|| format!("Value{}", i + 1));
            if seen.insert(name.clone()) {
                return name;
            }
            let name = (2..).map(|n| format!("{name}{n}")).find(|n| !seen.contains(n)).expect("a number not taken");
            seen.insert(name.clone());
            name
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn postgres_infers_a_parameter_s_type_from_its_text_unless_it_is_the_drivers_own() {
        let bind = |t: Value| postgres(&t, &BloodCodecs::default()).param(&json!({}), "p.n").1;
        assert_eq!(bind(json!({"kind": "integer", "bits": 32})), "sql.text(\"${p.n}\")");
        assert_eq!(bind(json!({"kind": "integer", "bits": 64})), "sql.int(p.n)");
        assert_eq!(bind(json!({"kind": "uuid"})), "sql.text(p.n.text())");
    }

    #[test]
    fn a_parameter_borrows_what_does_not_copy() {
        let mut module = Module::default();
        let mut of = |t: Value, nullable: bool| module.ty(Dialect::Postgres, &t, "Own", "own").unwrap().param(&json!({ "nullable": nullable }), "p.x");
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        let text = json!({"kind": "string", "label": "text"});
        assert_eq!(of(text.clone(), false), pair("view str", "sql.text(p.x.to_owned())"));
        assert_eq!(of(text, true), pair("view Option<str>", "match p.x { .Some(v) => sql.text(v.clone()), .None => sql.null() }"));
        assert_eq!(of(json!({"kind": "bytes", "label": "bytea"}), false), pair("[u8]", "sql.bytes(p.x.to_vec().view_of())"));
        assert_eq!(of(json!({"kind": "array", "label": "_int4", "element": {"type": {"kind": "integer", "bits": 32}}}), false).0, "[i32]");
        assert_eq!(of(json!({"kind": "json"}), false), pair("view std.json.Value", "sql.text(std.json.encode(p.x))"));
        assert_eq!(of(json!({"kind": "uuid"}), true).0, "Option<std.Uuid>");
        assert_eq!(of(checked(&["a"]), false).0, "Own");
    }

    #[test]
    fn a_numeric_is_one_type_whatever_its_precision() {
        for t in [json!({"kind": "decimal"}), json!({"kind": "decimal", "precision": 28, "max_scale": 2}), json!({"kind": "decimal", "precision": 1000, "max_scale": -3})] {
            assert_eq!(postgres(&t, &BloodCodecs::default()).blood, "decimal.Decimal");
            assert_eq!(postgres(&t, &BloodCodecs { decimal: Some(BloodDecimal::Text), ..Default::default() }).blood, "str");
        }
        // Money fits, and is sent as only a locale that reads it so takes it.
        let money = |codecs: BloodCodecs| postgres(&json!({"kind": "opaque", "label": "money"}), &codecs);
        assert_eq!(money(BloodCodecs::default()).param(&json!({}), "p.n"), ("decimal.Decimal".into(), "sql.text(reylo_money_text(p.n))".into()));
        assert_eq!(money(BloodCodecs { decimal: Some(BloodDecimal::Text), ..Default::default() }).blood, "str");
    }

    #[test]
    fn an_array_is_split_where_its_type_says_and_holds_bytes_json_and_geometric_types() {
        let ty = |element: Value| Module::default().ty(Dialect::Postgres, &json!({"kind": "array", "label": "public._x", "element": {"type": element, "nullable": true}}), "Xs", "xs");
        let point = ty(json!({"kind": "geometry", "label": "public.geometry"})).unwrap();
        assert_eq!(point.blood, "Vec<Option<str>>");
        assert!(point.read(&json!({}), "v").ends_with("reylo_elements(v, ':')?]"));
        assert!(point.param(&json!({}), "p.xs").1.ends_with("\":\"))"));
        assert!(ty(json!({"kind": "struct", "label": "box", "fields": []})).unwrap().read(&json!({}), "v").ends_with("reylo_elements(v, ';')?]"));
        assert_eq!(ty(json!({"kind": "bytes", "label": "bytea"})).unwrap().blood, "Vec<Option<Vec<u8>>>");
        assert_eq!(ty(json!({"kind": "json", "label": "jsonb"})).unwrap().blood, "Vec<Option<std.json.Value>>");
        // A row of the project's own type is still refused.
        assert!(ty(json!({"kind": "struct", "label": "public.pair", "fields": []})).is_err());
    }

    #[test]
    fn a_row_sends_sqlite_s_bytes_and_numbers_and_no_null_document() {
        let rows = |member: Value| {
            let mut module = Module { source: "queries/add.sql".into(), ..Default::default() };
            let dialect = if member["kind"] == "json" { Dialect::Postgres } else { Dialect::Sqlite };
            let of = json!({"name": "list", "members": [{"written": "x"}], "type": {"kind": "array", "element": {"type": {"kind": "struct", "fields": [{"name": "v", "type": member}]}}}});
            let bind = module.param(dialect, &of, "List").unwrap().param(&json!({}), "p.list").1;
            (module.defined["ListItem"].clone(), bind)
        };
        let (blob, bind) = rows(json!({"kind": "bytes", "label": "blob"}));
        assert!(blob.contains("Option.Some(std.json.encode(std.enc.hex_str(v.v.view_of())))"), "{blob}");
        assert_eq!(bind, "sql.text(reylo_list([e.json() for e in p.list]))");
        let (number, bind) = rows(json!({"kind": "union", "label": "NUMERIC"}));
        assert!(number.contains(r#"Option.Some(reylo_val_json(v.v, "queries/add.sql", "v")?)"#) && number.contains("-> str fails { Unreadable }"), "{number}");
        assert_eq!(bind, "sql.text(reylo_list([e.json()? for e in p.list]))");
        assert!(rows(json!({"kind": "json", "label": "jsonb"})).0.contains(r#"Option.Some(reylo_document(std.json.encode(v.v), "queries/add.sql", "v")?)"#));
        assert!(rows(json!({"kind": "float"})).0.contains(r#"reylo_real_json(v.v, "queries/add.sql", "v")?"#));
    }

    #[test]
    fn a_schema_written_in_a_cast_is_held_by_the_type_or_refused() {
        let held = |schema: Value| Module { sending: true, ..Default::default() }.held("Click", &schema, true);
        for (schema, blood) in [
            (json!({}), "std.json.Value"),
            (json!({"type": "object"}), "std.Map<str, std.json.Value>"),
            (json!({"type": ["integer", "null"]}), "Option<i64>"),
            (json!({"type": "array", "items": {"type": "number"}}), "Vec<f64>"),
            (json!({"type": ["string", "null"], "enum": ["a", null]}), "Option<Click>"),
        ] {
            assert_eq!(held(schema).unwrap(), blood);
        }
        // An object that takes other keys is the struct of the ones it describes.
        let mut module = Module { sending: true, ..Default::default() };
        let click = json!({"type": "object", "properties": {"x": {"type": "integer"}, "button": {"enum": ["left", "right"]}}, "required": ["x"]});
        assert_eq!(module.held("Click", &click, true).unwrap(), "Click");
        assert!(module.defined["Click"].contains("    pub x: i64,\n    @std.Json(omit_empty: true) pub button: Option<ClickButton>,\n"), "{}", module.defined["Click"]);
        for (schema, what) in [
            (json!({"type": "integer", "minimum": 0}), "`minimum`"),
            (json!({"type": "object", "properties": {"done": {"type": "boolean", "default": true}}, "required": ["done"]}), "`default`"),
            (json!({"type": "string", "format": "email"}), "a `format` of text"),
            (json!({"type": "object", "required": ["x"]}), "a `required` key it doesn't describe"),
            (json!({"type": ["string", "integer"]}), "a `type` of several"),
            (json!({"properties": {"x": {"type": "integer"}}}), "no `type`"),
            (json!(false), "a schema that takes no value"),
        ] {
            let refused = held(schema).unwrap_err();
            assert!(refused.starts_with(&format!("the JSON Schema has {what}, which no Blood type holds a value to")), "{refused}");
        }
    }

    #[test]
    fn an_interval_and_an_address_are_text_unless_the_project_picks_blood_s_own() {
        let own = BloodCodecs { duration: Some(BloodDuration::Typed), inet: Some(BloodInet::Typed), ..Default::default() };
        for (t, blood) in [(json!({"kind": "duration", "label": "interval"}), "std.time.Duration"), (json!({"kind": "union", "label": "inet"}), "std.sys.IpAddr"), (json!({"kind": "union", "label": "cidr"}), "trie.IpNet")] {
            assert_eq!(postgres(&t, &BloodCodecs::default()).blood, "str", "{t}");
            assert_eq!(postgres(&t, &own).blood, blood, "{t}");
        }
    }

    #[test]
    fn a_schema_s_number_keeps_its_digits_unless_its_format_is_one_blood_holds() {
        for (format, blood) in [("int16", "i16"), ("int64", "i64"), ("another", "std.json.Value")] {
            assert_eq!(Module::default().json("N", &json!({"type": "integer", "format": format})).unwrap(), blood);
        }
        assert_eq!(Module::default().json("N", &json!({"type": "number", "format": "decimal"})).unwrap(), "std.json.Value");
        assert_eq!(Module::default().json("N", &json!({"type": "number", "format": "int64"})).unwrap(), "i64");
        // A string's format is no type of Blood's.
        assert_eq!(Module::default().json("N", &json!({"type": "string", "format": "date"})).unwrap(), "str");
    }

    /// The type of a document that is `value`, and the call that reads it from `v`.
    fn built(module: &mut Module, dialect: Dialect, value: Value) -> (String, String) {
        let column = json!({"name": "doc", "type": {"kind": "json_encoded", "label": "json", "value": value}});
        let ty = module.column(dialect, &column, "GetDoc").unwrap();
        (ty.name(&column), ty.read(&column, "v"))
    }

    #[test]
    fn a_value_in_a_document_is_read_as_a_column_of_its_type() {
        let own = BloodCodecs { inet: Some(BloodInet::Typed), date: Some(BloodDate::Text), ..Default::default() };
        for t in [
            json!({"kind": "integer", "bits": 64, "label": "int8"}),
            json!({"kind": "decimal", "label": "numeric"}),
            json!({"kind": "opaque", "label": "money"}),
            json!({"kind": "instant", "label": "timestamptz"}),
            json!({"kind": "bytes", "label": "bytea"}),
            json!({"kind": "union", "label": "inet"}),
            json!({"kind": "date"}),
            json!({"kind": "array", "label": "public.vector", "element": {"type": {"kind": "float", "mantissa_bits": 23}}}),
            json!({"kind": "struct", "label": "point", "fields": []}),
        ] {
            for codecs in [BloodCodecs::default(), own] {
                let mut module = Module { codecs, ..Default::default() };
                let column = module.ty(Dialect::Postgres, &t, "GetDoc", "doc").unwrap().blood;
                assert_eq!(built(&mut module, Dialect::Postgres, json!({"type": t})).0, column, "{t}");
                assert_eq!(built(&mut module, Dialect::Postgres, json!({"type": {"kind": "array", "element": {"type": t, "nullable": true}}})).0, format!("Vec<Option<{column}>>"), "{t}");
            }
        }
        let lite = |label: &str| built(&mut Module::default(), Dialect::Sqlite, json!({"type": {"kind": "union", "label": label}}));
        assert_eq!(lite("timestamptz"), ("std.time.Timestamp".into(), "reylo_built(v) { v => reylo_cell(v) { c => try { reylo_timestamp(c)? } } }?".into()));
        assert_eq!(lite("NUMERIC"), ("sql.Val".into(), "reylo_built(v) { v => reylo_cell(v) { c => .Ok(c.clone()) } }?".into()));
    }

    #[test]
    fn a_document_is_a_struct_a_list_a_tuple_or_json_where_its_type_is_several() {
        let mut module = Module::default();
        let text = json!({"kind": "string", "label": "text"});
        let int = json!({"kind": "integer", "bits": 32});
        let status = json!({"kind": "enum", "label": "public.status", "type": {"kind": "string"}, "values": [{"value": "paid"}, {"value": "due"}]});
        let fields = json!([
            {"name": "id", "type": int},
            {"name": "two words", "type": text, "nullable": true},
            {"name": "status", "type": status},
            {"name": "only", "type": {"kind": "literal", "label": "public.status", "type": {"kind": "string"}, "value": "paid"}},
            {"name": "gone", "type": int, "optional": true},
            {"name": "cleared", "type": int, "optional": true, "nullable": true},
            {"name": "tags", "type": {"kind": "array", "label": "_text", "element": {"type": text, "nullable": true}}},
            {"name": "pair", "type": {"kind": "tuple", "elements": [{"type": int}, {"type": text}]}},
            {"name": "keys", "type": {"kind": "map", "key": {"type": text}, "value": {"type": int}}},
            {"name": "either", "type": {"kind": "union", "members": [int, text]}},
            {"name": "words", "type": {"kind": "union", "members": [{"kind": "date"}, text]}},
            {"name": "raw", "type": {"kind": "json"}, "nullable": true},
            {"name": "shape", "type": {"kind": "geometry", "label": "public.geometry"}},
        ]);
        let list = json!({"type": {"kind": "array", "element": {"type": {"kind": "struct", "fields": fields}}}});
        assert_eq!(built(&mut module, Dialect::Postgres, list), ("Vec<GetDocItem>".into(), "reylo_built(v) { v => reylo_items(v, GetDocItem.read) }?".into()));
        let item = &module.defined["GetDocItem"];
        for field in [
            "id: i32,", "two_words: Option<str>,", "status: Status,", "only: str,", "gone: Option<i32>,", "cleared: std.FieldPatch<i32>,", "tags: Vec<Option<str>>,", "pair: (i32, str),",
            "keys: std.BTreeMap<str, i32>,", "either: std.json.Value,", "words: str,", "raw: std.json.Value,", "shape: std.json.Value,",
        ] {
            assert!(item.contains(&format!("    pub {field}\n")), "{field} in {item}");
        }
        assert!(item.contains("            two_words: reylo_key(v, \"two words\") { v => reylo_null(v) { v => reylo_leaf(v) { c => try { sql.FromVal.from_val(c)? } } } }?,\n"), "{item}");
        // One key's values in two objects are two enums.
        let state = |values: &[&str]| json!({"name": "state", "type": checked(values)});
        let nested = json!({"type": {"kind": "struct", "fields": [state(&["a", "b"]), {"name": "inner", "type": {"kind": "struct", "fields": [state(&["c", "d"])]}}, {"name": "same", "type": {"kind": "struct", "fields": [state(&["a", "b"])]}}]}});
        let mut module = Module::default();
        built(&mut module, Dialect::Postgres, nested);
        assert!(module.defined["GetDoc"].contains("pub state: GetDocState,") && module.defined["GetDocInner"].contains("pub state: GetDocInnerState,"));
        // A column's own list still takes the short name.
        assert_eq!(module.ty(Dialect::Postgres, &checked(&["e", "f"]), "GetState", "state").unwrap().blood, "State");
        // A schema's number is no float of a later parameter's.
        built(&mut module, Dialect::Postgres, json!({"type": {"kind": "json", "schema": {"type": ["number", "null"]}}, "nullable": true}));
        assert!(!module.floats);
        // SQL's NULL and JSON's null are one `.None`.
        let either = json!({"name": "doc", "nullable": true, "type": {"kind": "json_encoded", "value": {"nullable": true, "type": int}}});
        let ty = module.column(Dialect::Postgres, &either, "GetDoc").unwrap();
        assert_eq!(ty.name(&either), "Option<i32>");
        assert_eq!(ty.read(&either, "v"), "if v is .Null { .None } else { reylo_built(v) { v => reylo_null(v) { v => reylo_digits(v) { c => try { reylo_int(c)? } } } }? }");
    }

    #[test]
    fn a_null_json_value_is_an_option_and_an_open_object_keeps_its_keys() {
        let mut module = Module::default();
        for (schema, blood) in [
            (json!({"type": ["string", "null"]}), "Option<str>"),
            (json!({"anyOf": [{"type": "integer", "format": "int64"}, {"type": "null"}]}), "Option<i64>"),
            (json!({"type": "array", "items": {"type": ["boolean", "null"]}}), "Vec<Option<bool>>"),
            (json!({"type": "object", "properties": {"a": {"type": "string"}}}), "std.json.Value"),
            (json!({"type": ["object", "null"]}), "std.json.Value"),
            (json!({"type": "string", "enum": ["", "a"]}), "str"),
            (json!({"type": "object", "additionalProperties": false, "required": ["a"], "properties": {"a": {"type": ["string", "null"]}, "b": {"type": "string"}, "c": {"type": ["string", "null"]}}}), "Item"),
        ] {
            assert_eq!(module.json("Item", &schema).unwrap(), blood);
        }
        let item = &module.defined["Item"];
        assert!(item.contains("    pub a: Option<str>,\n    @std.Json(omit_empty: true) pub b: Option<str>,\n    @std.Json(omit_empty: true) pub c: std.FieldPatch<str>,\n"), "{item}");
    }

    #[test]
    fn an_array_s_null_is_none_and_never_reaches_the_element_s_reader() {
        let array = |nullable: bool| json!({"kind": "array", "label": "_int4", "element": {"type": {"kind": "integer", "bits": 32}, "nullable": nullable}});
        let ty = |t: Value| Module::default().ty(Dialect::Postgres, &t, "Counts", "counts").unwrap();
        assert_eq!(ty(array(true)).blood, "Vec<Option<i32>>");
        assert_eq!(ty(array(true)).read(&json!({}), "v"), "[reylo_opt(e, reylo_int)? for e in reylo_elements(v, ',')?]");
        assert_eq!(ty(array(false)).read(&json!({}), "v"), "[reylo_int(e)? for e in reylo_elements(v, ',')?]");
    }

    #[test]
    fn a_project_picks_the_type_of_a_family_on_either_database() {
        let text = BloodCodecs { date: Some(BloodDate::Text), instant: Some(BloodInstant::Text), uuid: Some(BloodUuid::Text), decimal: Some(BloodDecimal::Text), ..Default::default() };
        for t in [json!({"kind": "date"}), json!({"kind": "instant"}), json!({"kind": "uuid"}), json!({"kind": "decimal", "precision": 10, "max_scale": 2})] {
            assert_eq!(postgres(&t, &text).blood, "str", "{t}");
        }
        for (declared, blood) in [("DATE", "std.time.Date"), ("datetime", "std.time.DateTime"), ("TIMESTAMPTZ", "std.time.Timestamp"), ("Uuid", "std.Uuid"), ("NUMERIC", "sql.Val")] {
            assert_eq!(sqlite(&json!({"kind": "union", "label": declared}), &BloodCodecs::default()).blood, blood, "{declared}");
        }
        assert_eq!(sqlite(&json!({"kind": "union", "label": "DATE"}), &text).blood, "str");
        // `check (typeof(day) = 'text')` leaves the column a string of the name it was declared.
        assert_eq!(sqlite(&json!({"kind": "string", "label": "date"}), &BloodCodecs::default()).blood, "std.time.Date");
        assert_eq!(sqlite(&json!({"kind": "string", "label": "TEXT"}), &BloodCodecs::default()).blood, "str");
        // Sent, alone or in a row, a SQLite date is the text its column holds.
        let mut sent = Module::default();
        let day = json!({"kind": "string", "label": "date"});
        assert_eq!(sent.param(Dialect::Sqlite, &json!({"name": "day", "type": day}), "Day").unwrap().blood, "str");
        let rows = json!({"name": "visits", "members": [{"written": "date"}], "type": {"kind": "array", "element": {"type": {"kind": "struct", "fields": [{"name": "day", "type": {"kind": "union", "label": "NUMERIC"}}]}}}});
        sent.param(Dialect::Sqlite, &rows, "AddVisits").unwrap();
        assert!(sent.defined["AddVisitsItem"].contains("pub day: str,"));
        let mut module = Module { codecs: BloodCodecs { json: Some(BloodJson::Text), ..Default::default() }, ..Default::default() };
        assert_eq!(module.ty(Dialect::Postgres, &json!({"kind": "json"}), "Meta", "meta").unwrap().blood, "str");
        assert_eq!(module.ty(Dialect::Postgres, &json!({"kind": "json", "schema": {"type": "array", "items": {"type": "boolean"}}}), "Flags", "flags").unwrap().blood, "Vec<bool>");
    }

    fn checked(values: &[&str]) -> Value {
        json!({"kind": "enum", "type": {"kind": "string", "label": "text"}, "values": values.iter().map(|v| json!({"value": v})).collect::<Vec<_>>()})
    }

    #[test]
    fn a_column_s_values_are_one_enum_and_two_columns_of_one_name_are_told_apart_by_an_alias() {
        let mut module = Module::default();
        let mut of = |own: &str, values: &[&str]| module.ty(Dialect::Postgres, &checked(values), own, "status").map(|ty| ty.blood);
        assert_eq!(of("GetPostStatus", &["draft", "published"]).unwrap(), "Status");
        assert_eq!(of("SetStatusStatus", &["draft", "published"]).unwrap(), "Status");
        assert!(of("GetOrderStatus", &["paid", "due"]).unwrap_err().contains("status as order_status"));
        assert_eq!(module.shared.len(), 1);
        let option = json!({"kind": "enum", "type": {"kind": "string", "label": "public.option"}, "label": "public.option", "values": [{"value": "a"}]});
        assert_eq!(module.ty(Dialect::Postgres, &option, "GetPick", "pick").unwrap().blood, "OptionValue");
        let one = |label: &str| json!({"kind": "literal", "type": {"kind": "string"}, "value": "a", "label": label});
        let mut named = |t: Value| module.ty(Dialect::Postgres, &t, "GetRole", "role").unwrap().blood;
        assert_eq!(named(one("public.\"UserRole\"")), "UserRole");
        assert_eq!(named(json!({"kind": "array", "label": "public.\"_UserRole\"", "element": {"type": one("public.\"UserRole\"")}})), "Vec<UserRole>");
        assert_eq!(named(one("public.\"日本\"")), "Role");
        assert_eq!(named(json!({"kind": "literal", "type": {"kind": "string", "label": "text"}, "value": "a"})), "str");
    }

    #[test]
    fn a_row_inside_a_column_is_refused_with_what_to_write() {
        for t in [
            json!({"kind": "struct", "fields": [], "label": "public.pair"}),
            json!({"kind": "opaque", "label": "record"}),
            json!({"kind": "array", "label": "_record", "element": {"type": {"kind": "opaque", "label": "record"}}}),
        ] {
            let refused = Module::default().ty(Dialect::Postgres, &t, "FeedPairs", "pairs").map(|ty| ty.blood);
            assert!(refused.unwrap_err().contains("json_build_object"), "{t}");
        }
    }

    #[test]
    fn a_list_of_rows_is_a_struct_whose_optional_member_can_be_left_out() {
        let mut module = Module::default();
        let member = |name: &str, optional: bool, nullable: bool| json!({"name": name, "type": {"kind": "string", "label": "text"}, "optional": optional, "nullable": nullable});
        let param = json!({"name": "users", "members": [{"written": "text"}], "type": {"kind": "array", "element": {"type": {"kind": "struct", "fields": [member("email", false, false), member("bio", false, true), member("role", true, false)]}}}});
        assert_eq!(module.param(Dialect::Postgres, &param, "AddUsers").unwrap().blood, "Vec<AddUsersItem>");
        let item = &module.defined["AddUsersItem"];
        assert!(item.contains("    pub email: str,\n    pub bio: Option<str>,\n    /// `.None` leaves the column's default.\n    pub role: Option<str>,\n"), "{item}");
        assert!(item.contains(".None => .Some(\"null\")") && item.contains(".None => .None"), "{item}");
    }

    #[test]
    fn values_that_make_one_name_get_two_variants() {
        assert_eq!(variants(&["in-progress", "in_progress", "50%", "self"]), ["InProgress", "InProgress2", "Value3", "Value4"]);
    }
}
