//! The TypeScript query module emitter: the single implementation shared by `reylo generate:typescript`
//! and every JavaScript bundler (`reylo/vite`, `reylo/esbuild`, `reylo/webpack`,
//! `reylo/turbopack`, `reylo/next`, `reylo/jest`, `reylo/register`) through `reylo engine <db>`'s
//! `emit` op.
//!
//! Emits the module source (`module_code`), its statement (`module_statement`), its imports
//! (`module_imports`), and its placeholder marks (`marks_of`), held character for character
//! against `tests/module-code.json`. A statement is data, with each column's reader and each
//! parameter's writer named outright (`ts_pieces.rs`), so that a bundle holds the ones its
//! statements use and no other.

use crate::ts_documents::{described, plain, LEAF, LEVELS};
use crate::ts_pieces::{module_statement, FORMAT};
use crate::typescript::{
    admits_array, analysis_with_nested_arrays, column_kind, is_decimal_schema, is_false_schema, is_true, items, js_entries, js_string, json_decimal, kind, kinds_of,
    last_of_each_name, leaf_codec, nests_any_deep, is_non_finite_text, schema_of, text_codec, text_family,
};
use reylo_engine_core::api::utf16_offset;
use reylo_engine_core::dialect::Dialect;
use serde_json::{json, Map, Value};
use std::cell::Cell;
use std::sync::LazyLock;

/// What a statement's module is written from (src/loader.ts, `ModuleInput`).
pub(crate) struct ModuleInput<'a> {
    pub(crate) analysis: &'a Value,
    pub(crate) raw: &'a str,
    pub(crate) params: &'a [String],
    pub(crate) marks: Option<Vec<[usize; 2]>>,
    pub(crate) source: &'a str,
    pub(crate) dialect: Dialect,
    pub(crate) codecs: &'a Value,
    pub(crate) sqlcommenter: bool,
    pub(crate) allow_nested_arrays: bool,
}

/// Builds a `serde_json::Map` ordered as JavaScript orders object keys: canonical array indices
/// (`0`..`2^32 - 2`) ascending first, then all other keys in insertion order.
fn js_ordered_map(entries: Vec<(String, Value)>) -> Map<String, Value> {
    let mut raw = Map::new();
    for (k, v) in entries {
        raw.insert(k, v);
    }
    let ordered = js_entries(&raw);
    let mut out = Map::with_capacity(raw.len());
    for (k, v) in ordered {
        out.insert(k.clone(), v.clone());
    }
    out
}

/// A statement without its trailing ASCII whitespace, keeping one character after a trailing `/*`
/// (src/loader.ts, `trimmedStatement`).
pub(crate) fn trimmed_statement(sql: &str) -> String {
    let trimmed = sql.trim_end_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000c}' | '\u{000b}'));
    if trimmed.ends_with("/*") && trimmed.len() < sql.len() {
        let next = sql[trimmed.len()..].chars().next().map_or(0, char::len_utf8);
        sql[..trimmed.len() + next].to_string()
    } else {
        trimmed.to_string()
    }
}

/// The compiled statement without trailing blank lines.
pub(crate) fn compiled_text(analysis: &Value) -> String {
    trimmed_statement(analysis["rewritten"]["sql"].as_str().unwrap_or_default())
}

// ---------------------------------------------------------------------------------------------
// Codec plans and libraries (src/codecs.ts, `planOf` and `planLibraries`).

/// Where the codecs of a value of type `t` stand (src/codecs.ts, `planOf`).
pub(crate) fn plan_of(t: &Value, dialect: Dialect, codecs: &Value, param: bool) -> Option<Value> {
    if codecs.as_object().is_none_or(Map::is_empty) {
        return None;
    }
    let leaf = leaf_codec(t, dialect, codecs);
    if leaf.as_deref() == Some("geometry") {
        let srid = if kind(t) == "geometry" {
            t.get("srid")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| if t["model"].as_str() == Some("geodetic") && dialect == Dialect::Postgres { 4326 } else { 0 })
        } else {
            0
        };
        return Some(json!({ "geometry": dialect.name(), "srid": srid }));
    }
    if let Some(l) = leaf {
        return Some(Value::String(l));
    }
    match kind(t) {
        "array" => {
            if !column_kind(t, dialect).ends_with("[]") && !(param && kind(&t["element"]["type"]) == "struct") {
                return None;
            }
            let element = plan_of(&t["element"]["type"], dialect, codecs, param)?;
            Some(json!({ "array": element }))
        }
        "tuple" => {
            if dialect != Dialect::Clickhouse {
                return None;
            }
            let elements: Vec<Value> = items(&t["elements"]).iter().map(|e| plan_of(&e["type"], dialect, codecs, param).unwrap_or(Value::Null)).collect();
            elements.iter().any(|e| !e.is_null()).then(|| json!({ "elements": elements }))
        }
        "struct" => {
            if dialect != Dialect::Postgres && dialect != Dialect::Clickhouse && !param {
                return None;
            }
            // A pattern field names no key, so the run time has none to read it by.
            let entries: Vec<(String, Value)> = items(&t["fields"])
                .iter()
                .filter(|f| f.get("name").is_some())
                .filter_map(|f| Some((f["name"].as_str().unwrap_or_default().to_string(), plan_of(&f["type"], dialect, codecs, param)?)))
                .collect();
            if entries.is_empty() {
                None
            } else {
                Some(json!({ "fields": Value::Object(js_ordered_map(entries)) }))
            }
        }
        k @ ("range" | "multirange") => {
            if dialect != Dialect::Postgres {
                return None;
            }
            let bound = plan_of(&t["subtype"], dialect, codecs, param)?;
            let fields = json!({ "fields": { "lower": bound.clone(), "upper": bound } });
            Some(if k == "range" { fields } else { json!({ "array": fields }) })
        }
        "tagged_union" => {
            let entries: Vec<(String, Value)> = items(&t["alternatives"])
                .iter()
                .filter_map(|a| Some((a["tag"].as_str().unwrap_or_default().to_string(), plan_of(&a["type"], dialect, codecs, param)?)))
                .collect();
            if entries.is_empty() {
                None
            } else {
                Some(json!({ "tags": Value::Object(js_ordered_map(entries)) }))
            }
        }
        _ => None,
    }
}

/// The libraries a value's plan builds values with (src/codecs.ts, `planLibraries`), preserving
/// JavaScript `Set` insertion order.
fn plan_libraries(plan: &Value, into: &mut Vec<String>) {
    let push = |into: &mut Vec<String>, lib: &str| {
        if !into.iter().any(|existing| existing == lib) {
            into.push(lib.to_string());
        }
    };
    if let Some(s) = plan.as_str() {
        if let Some(rest) = s.strip_prefix("decimal:") {
            if rest != "number" {
                push(into, rest);
            }
        }
        if s == "inet:ip-address" {
            push(into, "ip-address");
        }
        return;
    }
    let Some(m) = plan.as_object() else { return };
    if let Some(inner) = m.get("array") {
        plan_libraries(inner, into);
    } else if m.contains_key("geometry") {
        // GeoJSON is plain objects, typed by @types/geojson alone.
    } else if let Some(elements) = m.get("elements").and_then(Value::as_array) {
        for p in elements {
            if !p.is_null() {
                plan_libraries(p, into);
            }
        }
    } else if let Some(fields) = m.get("fields").or_else(|| m.get("tags")).and_then(Value::as_object) {
        for (_, p) in js_entries(fields) {
            plan_libraries(p, into);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// JSON numbers plan (src/render.ts, `jsonNumbers`).

/// Whether no value of a text format spells NaN's or an infinity's text (src/render.ts,
/// `isWordless`): a UUID, an address, a date or a time, whose infinity Postgres writes in lower
/// case. Another type's text may, as an `ltree`'s label does.
fn is_wordless(format: &str) -> bool {
    matches!(format, "uuid" | "email" | "time") || text_family(format).is_some()
}

/// Whether a bound is written, and is one up to which a double holds every integer (src/render.ts,
/// `safe`).
fn is_safe_bound(n: Option<&Value>) -> bool {
    n.and_then(Value::as_f64).is_some_and(|f| f.abs() <= 9007199254740991.0)
}

/// Where JSON a schema describes holds what the run time reads (src/render.ts, `schemaNumbers`): a
/// 64-bit integer, a number that may be an integer past 2^53 - 1, as every other integer may but
/// those its bounds hold within it, a decimal and a date's or a time's text, which its `format`
/// says, read as `reads` says, and on Postgres an array whose items hold no array, in a document
/// that isn't one another of its alternatives describes.
pub(crate) fn schema_numbers(schema: &Value, reads: Reads<'_>) -> Option<Value> {
    let nests = Cell::new(false);
    let at = place_numbers(&[members_of(schema)], Place { reads, repeated: 0, nests: &nests })?;
    Some(if nests.get() { json!({ "either": parts_of(&at), "nested": [plain(schema)] }) } else { at })
}

/// What a value inside a document of `dialect` is read by (src/render.ts, `Reads`): how a decimal is
/// ([`json_decimal`]), and the project's codecs.
#[derive(Clone, Copy)]
pub(crate) struct Reads<'a> {
    pub(crate) dialect: Dialect,
    pub(crate) decimal: Option<&'a str>,
    pub(crate) codecs: &'a Value,
}

/// What the values at a place are read by (src/render.ts, `Place`), how many places above it are ones
/// whose schemas are each read at several places beneath (`repeated`), and whether an array held to
/// one level was found where another alternative's holds arrays (`nests`).
#[derive(Clone, Copy)]
struct Place<'a> {
    reads: Reads<'a>,
    repeated: usize,
    nests: &'a Cell<bool>,
}

/// One of the schemas a value may be described by (src/render.ts, `Member`): one that is no union,
/// of whose list only the scalars are its own, or one of the values a schema lists, alone.
#[derive(Clone, Copy)]
enum Member<'v> {
    Schema(&'v Map<String, Value>),
    Listed(&'v Value),
}

/// The schemas one of which describes a value a schema admits (src/render.ts, `membersOf`): each
/// alternative of its unions, and each array and object it lists. A schema of any JSON is empty.
fn members_of(schema: &Value) -> Vec<Member<'_>> {
    static ANY: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);
    if is_false_schema(schema) {
        return Vec::new();
    }
    let Some(m) = schema.as_object() else { return vec![Member::Schema(&ANY)] };
    if let Some(any_of) = m.get("anyOf").and_then(Value::as_array) {
        return any_of.iter().flat_map(members_of).collect();
    }
    let (listed, scalars): (Vec<_>, Vec<_>) = listed_of(m).unwrap_or_default().into_iter().partition(|v| v.is_array() || v.is_object());
    let own = (listed.is_empty() || !scalars.is_empty()).then_some(Member::Schema(m));
    own.into_iter().chain(listed.into_iter().map(Member::Listed)).collect()
}

/// The values a schema lists, none where it lists none (src/render.ts, `literalsOf`).
fn listed_of(m: &Map<String, Value>) -> Option<Vec<&Value>> {
    m.get("enum").and_then(Value::as_array).map(|values| values.iter().collect()).or_else(|| m.get("const").map(|v| vec![v]))
}

/// Whether a schema of an array's items or an object's other keys says anything of them
/// (src/render.ts, `isTyped`).
fn is_typed(schema: Option<&Value>) -> bool {
    schema.is_some_and(|s| s.is_object() && members_of(s).iter().any(|m| !m.is_any()))
}

impl<'v> Member<'v> {
    fn kinds(self) -> Vec<String> {
        match self {
            Member::Schema(m) => kinds_of(m),
            Member::Listed(Value::Array(_)) => vec!["array".into()],
            Member::Listed(Value::Object(_)) => vec!["object".into()],
            Member::Listed(_) => Vec::new(),
        }
    }

    /// The scalars it lists, none where it is no list of them.
    fn scalars(self) -> Option<Vec<&'v Value>> {
        match self {
            Member::Schema(m) => listed_of(m).map(|all| all.into_iter().filter(|v| !v.is_array() && !v.is_object()).collect()),
            Member::Listed(v) => (!v.is_array() && !v.is_object()).then(|| vec![v]),
        }
    }

    /// Whether a value it describes may be any JSON (src/render.ts, `isAny`).
    fn is_any(self) -> bool {
        self.kinds().is_empty() && self.scalars().is_none()
    }

    /// The format of the values it describes.
    fn format(self) -> Option<&'v str> {
        match self {
            Member::Schema(m) => m.get("format").and_then(Value::as_str),
            Member::Listed(_) => None,
        }
    }

    /// What a value inside a document a statement built is as a column ([`LEAF`]), none in any other JSON.
    fn leaf(self) -> Option<&'v Value> {
        match self {
            Member::Schema(m) => m.get(LEAF),
            Member::Listed(_) => None,
        }
    }

    /// Whether no text it describes spells NaN's or an infinity's text ([`is_wordless`]).
    fn is_wordless(self) -> bool {
        self.leaf().map_or_else(|| self.format().is_some_and(is_wordless), |leaf| leaf["wordless"] == true)
    }

    /// How many levels an array it describes may have, where Postgres wrote it from one of its own ([`LEVELS`]).
    fn levels_kept(self) -> Option<&'v str> {
        match self {
            Member::Schema(m) => m.get(LEVELS).and_then(Value::as_str),
            Member::Listed(_) => None,
        }
    }

    /// Whether a value it describes may be text.
    fn may_be_text(self) -> bool {
        self.is_any() || self.scalars().map_or_else(|| self.kinds().iter().any(|k| k == "string"), |values| values.iter().any(|v| v.is_string()))
    }

    /// Whether it describes a 64-bit integer, by its format (src/render.ts, `isWideInteger`).
    fn is_wide_integer(self) -> bool {
        if let Some(leaf) = self.leaf() {
            return leaf["wide"] == true;
        }
        matches!(self.format(), Some("int64" | "uint64")) && self.kinds().iter().any(|k| k == "integer" || k == "number")
    }

    /// Whether a number it describes may be no integer: a float is none, whichever whole one is
    /// listed (src/render.ts, `mayBeFraction`).
    fn may_be_fraction(self) -> bool {
        let float = self.kinds().iter().any(|k| k == "number") && !self.is_wide_integer();
        self.is_any() || float || self.scalars().unwrap_or_default().into_iter().any(|v| v.as_f64().is_some_and(|f| f.fract() != 0.0))
    }

    /// Whether a value it describes may be of a JSON type (src/render.ts, `mayBe`).
    fn may_be(self, kind: &str) -> bool {
        self.is_any() || (self.scalars().is_none() && self.kinds().iter().any(|k| k == kind))
    }

    /// An array's tuple positions.
    fn prefix(self) -> &'v [Value] {
        match self {
            Member::Schema(m) => m.get("prefixItems").map_or(&[], items),
            Member::Listed(v) => items(v),
        }
    }

    /// The schema of an array's items past its tuple positions, of any JSON where it has none.
    fn items(self) -> Option<&'v Value> {
        match self {
            Member::Schema(m) => m.get("items"),
            Member::Listed(_) => Some(&Value::Bool(false)),
        }
    }

    /// What an array holds at position `i`, or past every one it names.
    fn at(self, i: usize) -> Vec<Member<'v>> {
        match (self, self.prefix().get(i)) {
            (Member::Listed(_), Some(v)) => vec![Member::Listed(v)],
            (_, Some(schema)) => members_of(schema),
            (_, None) => members_of(self.items().unwrap_or(&Value::Bool(true))),
        }
    }

    /// What an array holds at each place: each position it names, and past them.
    fn places(self) -> Vec<Vec<Member<'v>>> {
        (0..=self.prefix().len()).map(|i| self.at(i)).collect()
    }

    /// What an array holds at any depth, and each array in it, in turn.
    fn levels(self) -> Vec<Vec<Member<'v>>> {
        let split = |held: Vec<Member<'v>>| {
            let (arrays, others): (Vec<_>, Vec<_>) = held.into_iter().partition(|m| !m.is_any() && m.may_be("array"));
            std::iter::once(others).chain(arrays.into_iter().flat_map(Member::levels)).collect::<Vec<_>>()
        };
        self.places().into_iter().flat_map(split).collect()
    }

    /// Whether an array may hold an array.
    fn holds_array(self) -> bool {
        match self {
            Member::Schema(_) => self.prefix().iter().chain([self.items().unwrap_or(&Value::Bool(true))]).any(admits_array),
            Member::Listed(v) => items(v).iter().any(Value::is_array),
        }
    }

    /// An object's named keys, each with its schema, or its value where that is listed.
    fn properties(self) -> Option<&'v Map<String, Value>> {
        match self {
            Member::Schema(m) => m.get("properties").and_then(Value::as_object),
            Member::Listed(v) => v.as_object(),
        }
    }

    /// The schemas of a value under a key an object doesn't name (src/render.ts, `unnamedOf`): each
    /// pattern's, and `additionalProperties`'s.
    fn unnamed(self) -> Vec<&'v Value> {
        let Member::Schema(m) = self else { return Vec::new() };
        let patterns = m.get("patternProperties").and_then(Value::as_object).into_iter().flat_map(Map::values);
        patterns.chain([m.get("additionalProperties").unwrap_or(&Value::Bool(true))]).collect()
    }

    /// What an object holds under each key it names, and under any it doesn't.
    fn held(self) -> Vec<Vec<Member<'v>>> {
        let named = self.properties().into_iter().flat_map(js_entries).map(|(key, _)| self.under(Some(key)));
        named.chain(self.unnamed().into_iter().map(members_of)).collect()
    }

    /// What an object holds under `key`, or under any it doesn't name.
    fn under(self, key: Option<&str>) -> Vec<Member<'v>> {
        match (self, key.and_then(|key| self.properties()?.get(key))) {
            (Member::Listed(_), Some(v)) => vec![Member::Listed(v)],
            (_, Some(schema)) => members_of(schema),
            (_, None) => self.unnamed().into_iter().flat_map(members_of).collect(),
        }
    }
}

/// What a place reads as where a value there is one that any of `values` describes, each the members
/// (`members_of`) of what one alternative of the document holds there (src/render.ts,
/// `placeNumbers`). The run time can't tell which alternative a document is, so every value of a kind
/// at a place is read alike: text (`leaf_text`), a number (`leaf_numbers`), and an array's items and
/// an object's fields by the places they stand at.
fn place_numbers(values: &[Vec<Member<'_>>], of: Place<'_>) -> Option<Value> {
    let all: Vec<Member<'_>> = values.iter().flatten().copied().collect();
    if all.iter().all(|m| m.is_any()) {
        return None;
    }
    let of_kind = |kind: &str| all.iter().copied().filter(|m| m.may_be(kind)).collect::<Vec<_>>();
    // A geometry a codec reads, where every object that may stand there is one.
    let objects = of_kind("object");
    let geometry = objects.first().and_then(|m| m.leaf()?.get("reads"));
    let object = if geometry.is_some() && objects.iter().all(|m| m.leaf().and_then(|leaf| leaf.get("reads")) == geometry) { geometry.cloned() } else { object_numbers(&objects, of) };
    either([leaf_text(&all, of), leaf_numbers(values, of), array_numbers(&of_kind("array"), of), object])
}

/// One plan of the readings of several kinds of value (src/values.ts), each once (src/render.ts, `either`).
pub(crate) fn either(readings: impl IntoIterator<Item = Option<Value>>) -> Option<Value> {
    let mut parts: Vec<Value> = Vec::new();
    for at in readings.into_iter().flatten() {
        for part in parts_of(&at) {
            if !parts.contains(part) {
                parts.push(part.clone());
            }
        }
    }
    if parts.len() > 1 { Some(json!({ "either": parts })) } else { parts.pop() }
}

/// A plan's readings, each of one kind of value (src/values.ts, `partsOf`).
pub(crate) fn parts_of(at: &Value) -> Vec<&Value> {
    match at.get("either").and_then(Value::as_array) {
        Some(parts) => parts.iter().collect(),
        None => vec![at],
    }
}

/// What the text at one place reads as (src/render.ts, `leafText`): by its format, the codec or the
/// column's own reader, where all the text that may stand there is of formats read as one. Text of any
/// other is left as it is, and so is all of it there, since the run time can't tell the two apart.
fn leaf_text(members: &[Member<'_>], of: Place<'_>) -> Option<Value> {
    let read = |m: &Member<'_>| match m.leaf() {
        None => text_codec(m.format(), of.reads.dialect, of.reads.codecs),
        Some(leaf) => leaf.get("reads").filter(|_| leaf["decimal"] != true).cloned(),
    };
    let mut text = members.iter().filter(|m| m.may_be_text());
    let first = read(text.next()?)?;
    text.all(|m| read(m).as_ref() == Some(&first)).then_some(first)
}

/// What the numbers at one place read as, and the text Postgres writes for a decimal's NaN and
/// infinities (src/render.ts, `leafNumbers`). Where a 64-bit integer may stand, every number is a
/// BigInt, where all of them are integers. Where a decimal may stand, every number is read as its
/// digits, as Postgres makes a decimal of the two where one `case` gives either. Two values a
/// decimal's reading would change are no decimal: a number in JSON of any type, and under a codec,
/// which reads that text too, the same text where another alternative holds it as its own and not a
/// float's, since a check of another key can tell the two apart. The decimal there is the number JSON gives, refused where that
/// isn't its digits (`"unrounded"`). Integers read apart are read as the widest, which refuses all
/// that each refuses, and so are they beside a number and beside a decimal read as one.
fn leaf_numbers(values: &[Vec<Member<'_>>], of: Place<'_>) -> Option<Value> {
    // A truth value written as a number, where every number there is one: a 1 that may be a count is that.
    let number = |m: &&Member<'_>| m.may_be("integer") || m.may_be("number") || m.scalars().is_some_and(|all| all.iter().any(|v| v.is_number()));
    let mut truths = values.iter().flatten().filter(number).map(|m| m.leaf().and_then(|leaf| leaf.get("reads")).filter(|at| at.is_object()));
    if let Some(Some(first)) = truths.next() {
        if truths.all(|at| at == Some(first)) {
            return Some(first.clone());
        }
    }
    let leaves: Vec<Vec<Option<&str>>> = values.iter().map(|members| members.iter().map(|m| leaf_of(*m, of)).collect()).collect();
    let read = |leaves: &[Option<&str>], at: &str| leaves.contains(&Some(at));
    let integer = ["unbounded", "unsigned", "integer"].into_iter().find(|at| leaves.iter().any(|leaves| read(leaves, at))).map(Value::from);
    let Some(decimal) = of.reads.decimal.filter(|decimal| leaves.iter().any(|leaves| read(leaves, decimal))) else {
        let mut all = values.iter().flatten();
        return if all.clone().any(|m| m.is_wide_integer()) && !all.any(|m| m.may_be_fraction()) { Some("bigint".into()) } else { integer };
    };
    let another = decimal != "decimal" && values.iter().zip(&leaves).any(|(members, leaves)| !read(leaves, decimal) && holds_non_finite_text(members));
    let at = if another || values.iter().flatten().any(|m| m.is_any()) { "unrounded" } else { decimal };
    either([integer.filter(|_| at == "unrounded" || at == "decimal:number"), Some(at.into())])
}

/// Whether text one alternative holds may be what Postgres writes for a decimal's NaN or infinities,
/// which a decimal codec takes; a float's own, beside its number, is read as that number is
/// (src/render.ts, `holdsNonFiniteText`).
fn holds_non_finite_text(members: &[Member<'_>]) -> bool {
    let float = members.iter().any(|m| m.kinds().iter().any(|k| k == "number"));
    members.iter().any(|m| match (m.scalars(), m) {
        (Some(values), _) => values.iter().any(|v| is_non_finite_text(v)) && !(float && values.iter().all(|v| is_non_finite_text(v))),
        (None, Member::Schema(schema)) => kinds_of(schema).iter().any(|k| k == "string") && !m.is_wordless(),
        (None, Member::Listed(_)) => false,
    })
}

/// What a number a member describes reads as by itself, a 64-bit integer as the one a number beside it
/// may be (src/render.ts, `leafOf`).
fn leaf_of<'a>(member: Member<'_>, of: Place<'a>) -> Option<&'a str> {
    // A CHECK's list has no type beside it, and a number in one past 64 bits is taken for a float.
    let wide = |v: &Value| v.as_f64().is_some_and(|f| f.abs() <= 2f64.powi(64)) && !is_safe_bound(Some(v));
    let listed = || member.scalars().is_some_and(|values| values.into_iter().any(wide)).then_some("unsigned");
    let Member::Schema(m) = member else { return listed() };
    if of.reads.decimal.is_some() && is_decimal_schema(m) {
        return of.reads.decimal;
    }
    if let Some(leaf) = member.leaf() {
        return ["integer", "unsigned"].into_iter().find(|at| leaf["reads"] == *at);
    }
    if member.is_wide_integer() {
        return Some(if member.format() == Some("uint64") { "unsigned" } else { "integer" });
    }
    let kinds = kinds_of(m);
    // An integer beside a number is read as that number, which a double is.
    if kinds.iter().any(|k| k == "integer") && !kinds.iter().any(|k| k == "number") {
        if is_safe_bound(m.get("minimum")) && is_safe_bound(m.get("maximum")) {
            return None;
        }
        // One of no width is a CHECK's, which jsonb keeps at any size, and MySQL to 64 bits.
        return Some(if of.reads.dialect == Dialect::Mysql { "unsigned" } else { "unbounded" });
    }
    if kinds.is_empty() { listed() } else { None }
}

/// How many places in one another may each read a schema at several places (src/render.ts, `REPEATS`).
const REPEATS: usize = 3;

/// What the arrays at one place read as: each tuple position, as what every array that may be so
/// long holds there, and the items past them all (src/render.ts, `arrayNumbers`). An array a
/// statement built holds no deeper array than its items, but one Postgres wrote from a Postgres
/// array may ([`LEVELS`]), since Postgres holds no array to the dimensions its type has. Where the
/// project lets such an array nest, its items are read at any depth (`deep`); else one whose items
/// hold no array is held to one level (`flat`).
///
/// A list's items are read once for each position a tuple beside it names, so a plan grows as many
/// times at each level of a list of such lists. Past `REPEATS` of them what stands at any position is
/// read as one. So is what stands at any depth where an array that nests is beside another that holds
/// arrays, since an array in them may be a level of the first or an item of the second.
fn array_numbers(arrays: &[Member<'_>], of: Place<'_>) -> Option<Value> {
    let holding: Vec<Member<'_>> = arrays.iter().copied().filter(|m| m.holds_array()).collect();
    let deep = arrays.iter().any(|m| m.levels_kept() == Some("deep"));
    let flat = !deep && arrays.iter().any(|m| m.levels_kept() == Some("flat") && is_typed(m.items()) && !m.holds_array());
    if flat && !holding.is_empty() {
        of.nests.set(true);
    }
    let width = arrays.iter().map(|m| m.prefix().len()).max().unwrap_or(0);
    let repeats = arrays.iter().any(|m| is_typed(m.items()) && m.prefix().len() < width);
    let inside = Place { repeated: of.repeated + usize::from(repeats), ..of };
    let mut elements = Vec::new();
    let rest = if deep && !holding.is_empty() {
        place_numbers(&arrays.iter().flat_map(|m| m.levels()).collect::<Vec<_>>(), inside)
    } else if repeats && of.repeated >= REPEATS {
        place_numbers(&arrays.iter().flat_map(|m| m.places()).collect::<Vec<_>>(), inside)
    } else {
        let at = |i: usize| place_numbers(&arrays.iter().map(|m| m.at(i)).collect::<Vec<_>>(), inside);
        elements.extend((0..width).map(at));
        let rest = at(width);
        // A position is listed where it reads otherwise than the items, `null` where it reads nothing.
        while elements.last().is_some_and(|last| *last == rest) {
            elements.pop();
        }
        rest
    };
    if rest.is_none() && elements.is_empty() && !flat {
        return None;
    }
    let mut plan = Map::new();
    plan.insert("items".into(), rest.unwrap_or(Value::Bool(false)));
    if !elements.is_empty() {
        plan.insert("elements".into(), elements.into_iter().map(|at| at.unwrap_or(Value::Null)).collect());
    }
    if deep {
        plan.insert("deep".into(), Value::Bool(true));
    }
    if flat {
        plan.insert("flat".into(), Value::Bool(true));
    }
    Some(Value::Object(plan))
}

/// What the objects at one place read as: each key any of them names, as what every object that may
/// hold it holds there, and every other key (src/render.ts, `objectNumbers`). An object that admits
/// no key it doesn't name holds none. What an object holds under any other key is read once for each
/// key another names, so past `REPEATS` of those what stands under any key is read as one, as at an
/// array's positions.
fn object_numbers(objects: &[Member<'_>], of: Place<'_>) -> Option<Value> {
    let mut names: Vec<&str> = Vec::new();
    for (key, _) in objects.iter().filter_map(|m| m.properties()).flat_map(js_entries) {
        if !names.contains(&key.as_str()) {
            names.push(key);
        }
    }
    let repeats = objects.iter().any(|m| m.unnamed().into_iter().any(|s| is_typed(Some(s))) && names.iter().any(|key| !m.properties().is_some_and(|p| p.contains_key(*key))));
    let inside = Place { repeated: of.repeated + usize::from(repeats), ..of };
    if repeats && of.repeated >= REPEATS {
        let held = objects.iter().flat_map(|m| m.held());
        return object_plan(Vec::new(), place_numbers(&held.collect::<Vec<_>>(), inside));
    }
    let at = |key: Option<&str>| place_numbers(&objects.iter().map(|m| m.under(key)).collect::<Vec<_>>(), inside);
    let others = at(None);
    let keys = names.into_iter().map(|key| (key, at(Some(key)))).filter(|(_, at)| *at != others).collect();
    object_plan(keys, others)
}

/// The plan of an object whose named keys read as `keys` and any other as `others` (src/render.ts,
/// `objectPlan`), none where neither reads anything; a key with no reading is recorded where the
/// others have one, which isn't its value's.
fn object_plan(keys: Vec<(&str, Option<Value>)>, others: Option<Value>) -> Option<Value> {
    let named: Vec<Value> = keys.into_iter().filter(|(_, at)| at.is_some() || others.is_some()).map(|(key, at)| json!([key, at])).collect();
    if named.is_empty() && others.is_none() {
        return None;
    }
    let mut obj = Map::new();
    obj.insert("keys".into(), Value::Array(named));
    if let Some(others) = others {
        obj.insert("others".into(), others);
    }
    Some(Value::Object(obj))
}

/// The readings a plan holds, each at its place: a string, or a column's own (src/values.ts, `JsonColumn`).
fn plan_leaves<'v>(at: &'v Value, into: &mut Vec<&'v Value>) {
    match at {
        Value::String(_) => into.push(at),
        Value::Object(m) if m.contains_key("column") => into.push(at),
        Value::Object(m) => {
            let lists = ["elements", "either"].into_iter().flat_map(|key| items(m.get(key).unwrap_or(&Value::Null)));
            let keys = items(m.get("keys").unwrap_or(&Value::Null)).iter().map(|pair| &pair[1]);
            for inner in [m.get("items"), m.get("others")].into_iter().flatten().chain(lists).chain(keys) {
                plan_leaves(inner, into);
            }
        }
        _ => {}
    }
}

/// Whether the JSON inside a column of `kind` is read with its numbers' texts from the start, which
/// only the JSON text keeps (src/values.ts, `readsExactly`).
pub(crate) fn reads_exactly(kind: &str, plan: &Value) -> bool {
    let mut leaves = Vec::new();
    plan_leaves(plan, &mut leaves);
    leaves.into_iter().filter_map(Value::as_str).any(|at| is_decimal_leaf(at) || at == "unrounded" || (at == "bigint" && kind != "json"))
}

/// The kinds of the columns' values a plan reads, each once (src/values.ts, `columnsOf`).
pub(crate) fn plan_columns(plan: &Value) -> Vec<&str> {
    let mut leaves = Vec::new();
    plan_leaves(plan, &mut leaves);
    let mut kinds: Vec<&str> = Vec::new();
    for kind in leaves.into_iter().filter_map(|leaf| leaf["column"].as_str()) {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
}

/// Whether a plan's string names a codec: a decimal's or that of text.
pub(crate) fn is_codec_leaf(at: &str) -> bool {
    !matches!(at, "decimal" | "unrounded" | "bigint" | "integer" | "unsigned" | "unbounded")
}

/// Whether a plan's leaf reads a decimal (src/values.ts, `isDecimal`).
pub(crate) fn is_decimal_leaf(at: &str) -> bool {
    at == "decimal" || at.starts_with("decimal:")
}

/// What the run time reads inside a JSON value (src/render.ts, `jsonNumbers`).
pub(crate) fn json_numbers(t: &Value, reads: Reads<'_>) -> Option<Value> {
    let dialect = reads.dialect;
    match kind(t) {
        "array" => {
            if dialect != Dialect::Postgres || !column_kind(t, Dialect::Postgres).ends_with("[]") {
                return None;
            }
            let items = json_numbers(&t["element"]["type"], reads)?;
            let mut obj = Map::new();
            obj.insert("items".into(), items);
            if nests_any_deep(t) {
                obj.insert("deep".into(), Value::Bool(true));
            }
            Some(Value::Object(obj))
        }
        "struct" if dialect == Dialect::Postgres => {
            let fields = last_of_each_name(items(&t["fields"]));
            object_plan(fields.into_iter().map(|f| (f["name"].as_str().unwrap_or_default(), json_numbers(&f["type"], reads))).collect(), None)
        }
        "json_encoded" => schema_numbers(&described(&t["value"]["type"], reads), reads),
        "json" => {
            if dialect == Dialect::Clickhouse || t.get("schema").is_none() {
                None
            } else {
                schema_numbers(&schema_of(t), reads)
            }
        }
        _ => None,
    }
}

/// The codecs a JSON column's plan gives the decimals (`decimal:<library>`) and the text inside its
/// document, a column's own as that column's plan.
pub(crate) fn json_plan_codecs<'v>(at: &'v Value, into: &mut Vec<&'v Value>) {
    let mut leaves = Vec::new();
    plan_leaves(at, &mut leaves);
    into.extend(leaves.into_iter().filter_map(|leaf| match leaf {
        Value::String(at) => is_codec_leaf(at).then_some(leaf),
        column => column.get("codec"),
    }));
}

// ---------------------------------------------------------------------------------------------
// Kind inspection helpers (src/values.ts).

pub(crate) fn whole_array_kind(kind: &str) -> Option<&str> {
    kind.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
}

pub(crate) fn element_kind(kind: &str) -> &str {
    let mut s = kind;
    while let Some(stripped) = s.strip_suffix("[]") {
        s = stripped;
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Module parts (src/loader.ts, src/row.ts).

pub(crate) fn module_inputs(m: &ModuleInput<'_>) -> Map<String, Value> {
    let entries: Vec<(String, Value)> = items(&m.analysis["params"])
        .iter()
        .map(|p| {
            let codec = plan_of(&p["type"], m.dialect, m.codecs, true);
            let mut obj = Map::new();
            obj.insert("type".into(), p["type"].clone());
            obj.insert("kind".into(), Value::String(column_kind(&p["type"], m.dialect)));
            if let Some(schema) = p.get("schema").filter(|v| !v.is_null()) {
                obj.insert("schema".into(), schema.clone());
            }
            if let Some(cast) = p.get("cast").filter(|v| !v.is_null()) {
                obj.insert("cast".into(), cast.clone());
            }
            if let Some(length) = p.get("bind_length").filter(|v| !v.is_null()) {
                obj.insert("bindLength".into(), length.clone());
            }
            if let Some(members) = p.get("members").filter(|v| !v.is_null()) {
                obj.insert("members".into(), members.clone());
            }
            if let Some(delimiter) = p.get("delimiter").filter(|v| !v.is_null()) {
                obj.insert("delimiter".into(), delimiter.clone());
            }
            obj.insert("nullable".into(), Value::Bool(is_true(&p["nullable"])));
            if let Some(c) = codec {
                obj.insert("codec".into(), c);
            }
            (p["name"].as_str().unwrap_or_default().to_string(), Value::Object(obj))
        })
        .collect();
    js_ordered_map(entries)
}

pub(crate) fn module_codecs(m: &ModuleInput<'_>) -> Map<String, Value> {
    let entries: Vec<(String, Value)> = items(&m.analysis["columns"])
        .iter()
        .filter_map(|c| {
            let plan = plan_of(&c["type"], m.dialect, m.codecs, false)?;
            Some((c["name"].as_str().unwrap_or_default().to_string(), plan))
        })
        .collect();
    js_ordered_map(entries)
}

pub(crate) fn module_libraries(m: &ModuleInput<'_>) -> Vec<String> {
    let mut libs = Vec::new();
    for (_, plan) in module_codecs(m) {
        plan_libraries(&plan, &mut libs);
    }
    for (_, input) in module_inputs(m) {
        if let Some(plan) = input.get("codec") {
            plan_libraries(plan, &mut libs);
        }
    }
    for codec in json_codecs(m) {
        plan_libraries(&codec, &mut libs);
    }
    libs
}

/// The codecs the values inside the module's documents take.
fn json_codecs(m: &ModuleInput<'_>) -> Vec<Value> {
    let plans = module_non_finite(m);
    let mut codecs = Vec::new();
    for at in &plans {
        json_plan_codecs(at, &mut codecs);
    }
    codecs.into_iter().cloned().collect()
}

pub(crate) fn module_non_finite(m: &ModuleInput<'_>) -> Vec<Value> {
    if m.dialect == Dialect::Clickhouse {
        return Vec::new();
    }
    let nested;
    let analysis = if m.dialect == Dialect::Postgres && m.allow_nested_arrays {
        nested = analysis_with_nested_arrays(m.analysis);
        &nested
    } else {
        m.analysis
    };
    let decimal = json_decimal(m.dialect, m.codecs);
    items(&analysis["columns"]).iter().map(|c| json_numbers(&c["type"], Reads { dialect: m.dialect, decimal: decimal.as_deref(), codecs: m.codecs }).unwrap_or(Value::Null)).collect()
}

/// The imports a module makes of the app's own packages: the libraries a codec builds values with.
pub(crate) fn module_imports(libraries: &[String]) -> Vec<String> {
    let mut imports = Vec::new();
    if let Some(lib) = libraries.iter().find(|l| l.as_str() != "ip-address") {
        imports.push(format!("import ReyloDecimal from {};", js_string(lib)));
    }
    if libraries.iter().any(|l| l == "ip-address") {
        imports.push(r#"import * as ReyloIpAddress from "ip-address";"#.into());
    }
    imports
}

/// The row builder expression (src/row.ts, `rowSource`).
pub(crate) fn row_source(names: &[String]) -> String {
    let props: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(i, name)| format!("{}: v[{i}]", if name == "__proto__" { r#"["__proto__"]"#.to_string() } else { js_string(name) }))
        .collect();
    format!("(v) => ({{ {} }})", props.join(", "))
}

/// A JSON value as module source, wrapping `__proto__` payloads in `JSON.parse(...)`.
pub(crate) fn literal(value: &Value) -> String {
    let text = value.to_string();
    if text.contains(r#""__proto__""#) {
        format!("JSON.parse({})", js_string(&text))
    } else {
        text
    }
}

/// A statement's text as its file has it, as the run time writes it (src/query.ts, `written`): a
/// colon and the parameter's name for each placeholder, which is found by its form alone. `None`
/// where a form found is no parameter's.
fn written(sql: &str, order: &[&str]) -> Option<String> {
    let mut text = String::with_capacity(sql.len());
    let (mut rest, mut places) = (sql, 0_usize);
    while let Some(at) = rest.find(['$', '@', '?']) {
        let from = at + if rest[at..].starts_with("@p_") { 3 } else { 1 };
        let digits = rest[from..].bytes().take_while(u8::is_ascii_digit).count();
        let (end, place) = match rest.as_bytes()[at] {
            b'?' => {
                places += 1;
                (at + 1, places)
            }
            mark if digits > 0 && (mark == b'$' || from == at + 3) => (from + digits, rest[from..from + digits].parse().ok()?),
            _ => {
                text.push_str(&rest[..=at]);
                rest = &rest[at + 1..];
                continue;
            }
        };
        text.push_str(&rest[..at]);
        text.push(':');
        text.push_str(order.get(place.checked_sub(1)?)?);
        rest = &rest[end..];
    }
    Some(text + rest)
}

/// What a module or a generated file passes `query(...)` after its statement for the file's own
/// text: nothing where the run time writes it from the statement, with the line break most files end
/// in, an empty string where it writes it without one, and else `raw`, an expression that holds it.
pub(crate) fn raw_argument(m: &ModuleInput<'_>, raw: &str) -> String {
    let order: Vec<&str> = items(&m.analysis["rewritten"]["order"]).iter().filter_map(Value::as_str).collect();
    match written(&compiled_text(m.analysis), &order).as_deref().and_then(|text| m.raw.strip_prefix(text)) {
        Some("\n") => String::new(),
        Some("") => r#", """#.into(),
        _ => format!(", {raw}"),
    }
}

/// The full text of a bundler `.sql` module.
pub(crate) fn module_code(m: &ModuleInput<'_>) -> String {
    let (statement, pieces) = module_statement(m, "sql", "", false);
    let sql = compiled_text(m.analysis);
    let named: Vec<&str> = std::iter::once("query").chain(pieces).collect();
    let mut lines = vec![format!(r#"import {{ {} }} from "reylo/module";"#, named.join(", "))];
    lines.extend(module_imports(&module_libraries(m)));
    lines.push(format!("export const sql = {};", js_string(&sql)));
    lines.push(if m.raw == sql { "export const raw = sql;".into() } else { format!("export const raw = {};", js_string(m.raw)) });
    lines.push(format!("export const params = {};", json!(m.params)));
    lines.push(format!("export default /* @__PURE__ */ query({FORMAT}, {statement}{});", raw_argument(m, "raw")));
    lines.push(String::new());
    lines.join("\n")
}

/// Each placeholder's UTF-16 offset range in `text`, the compiled statement (src/loader.ts, `marksOf`).
pub(crate) fn marks_of(analysis: &Value, text: &str, dialect: Dialect) -> Option<Vec<[usize; 2]>> {
    let rewritten_sql = analysis["rewritten"]["sql"].as_str()?;
    let bytes = rewritten_sql.as_bytes();
    let mode = analysis.get("sqlMode").filter(|v| !v.is_null());
    let other_mode = mode.is_some_and(|m| !is_true(&m["backslashEscapes"]) || is_true(&m["ansiQuotes"]));
    let mut marks = Vec::new();
    for span in items(&analysis["rewritten"]["spans"]) {
        let arr = span.as_array()?;
        let start = arr.get(2)?.as_u64()? as usize;
        let end = arr.get(3)?.as_u64()? as usize;
        if end > bytes.len() || start > end {
            return None;
        }
        let written = &bytes[start..end];
        let region = std::str::from_utf8(written).ok()?;
        let direct = match dialect {
            Dialect::Clickhouse => region.starts_with('{') && region.ends_with('}'),
            Dialect::Mysql | Dialect::Sqlite => region == "?",
            Dialect::Postgres | Dialect::Sqlserver => {
                region.starts_with('$') && region.len() > 1 && region.as_bytes()[1..].iter().all(u8::is_ascii_digit)
            }
        };
        if direct {
            marks.push([utf16_offset(text, start), utf16_offset(text, end)]);
            continue;
        }
        let lexed = reylo_engine_core::lex::lex(region, dialect).ok()?;
        if lexed.placeholders.len() != 1 {
            return None;
        }
        let p = &lexed.placeholders[0];
        if p.name.is_empty() || !p.name.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if other_mode && lexed.opaque.iter().any(|&(s, e)| written.get(s) == Some(&b'"') || written.get(s..e).is_some_and(|sl| sl.contains(&b'\\'))) {
            return None;
        }
        marks.push([utf16_offset(text, start + p.start), utf16_offset(text, start + p.end)]);
    }
    Some(marks)
}

/// The line and column (1-based) of a UTF-8 byte offset into `text` (src/loader.ts, `place`).
pub(crate) fn place(text: &str, byte_offset: usize) -> String {
    let clamped = byte_offset.min(text.len());
    let mut end = clamped;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let before = text[..end].strip_prefix('\u{feff}').unwrap_or(&text[..end]);
    let line = before.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = match before.rfind('\n') {
        Some(nl) => before[nl + 1..].encode_utf16().count() + 1,
        None => before.encode_utf16().count() + 1,
    };
    format!("{line}:{col}")
}

/// Answers an `op == "emit"` request on `reylo engine <db>` (both streaming and `call` modes).
pub(crate) fn handle_emit(request: &Value) -> Value {
    let input_val = &request["input"];
    let Some(dialect_str) = input_val["dialect"].as_str() else {
        return json!({ "status": "error", "message": "emit: missing input.dialect" });
    };
    let Some(dialect) = (match dialect_str {
        "postgres" => Some(Dialect::Postgres),
        "mysql" => Some(Dialect::Mysql),
        "sqlite" => Some(Dialect::Sqlite),
        "clickhouse" => Some(Dialect::Clickhouse),
        "sqlserver" => Some(Dialect::Sqlserver),
        _ => None,
    }) else {
        return json!({ "status": "error", "message": format!("emit: unknown dialect {dialect_str}") });
    };
    let analysis = &input_val["analysis"];
    let raw = input_val["raw"].as_str().unwrap_or_default();
    let params: Vec<String> = items(&input_val["params"]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let compute_marks = is_true(&request["computeMarks"]);
    let marks = if compute_marks {
        marks_of(analysis, &compiled_text(analysis), dialect)
    } else {
        input_val.get("marks").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .filter_map(|pair| {
                    let p = pair.as_array()?;
                    Some([p.first()?.as_u64()? as usize, p.get(1)?.as_u64()? as usize])
                })
                .collect()
        })
    };
    let source = input_val["source"].as_str().unwrap_or_default();
    let codecs = input_val.get("codecs").unwrap_or(&Value::Null);
    let sqlcommenter = is_true(&input_val["sqlcommenter"]);
    let allow_nested_arrays = is_true(&input_val["allowNestedArrays"]);
    let m = ModuleInput {
        analysis,
        raw,
        params: &params,
        marks,
        source,
        dialect,
        codecs,
        sqlcommenter,
        allow_nested_arrays,
    };
    json!({ "status": "emitted", "code": module_code(&m), "libraries": module_libraries(&m) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reylo_engine_core::lex;

    #[test]
    fn plans_and_types_every_union_in_json_union_plans_json_as_src_render_ts_does() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../../tests/json-union-plans.json")).expect("valid cases");
        assert!(!cases.is_empty());
        for case in &cases {
            let name = case["name"].as_str().unwrap();
            let dialect: Dialect = serde_json::from_value(case["dialect"].clone()).expect(name);
            let decimal = json_decimal(dialect, &case["codecs"]);
            assert_eq!(json_numbers(&case["type"], Reads { dialect, decimal: decimal.as_deref(), codecs: &case["codecs"] }).unwrap_or(Value::Null), case["plan"], "{name}");
            assert_eq!(crate::typescript::render_type(&case["type"], dialect, &case["codecs"]), case["ts"].as_str().unwrap(), "{name}");
        }
    }

    #[test]
    fn writes_a_files_text_back_from_the_statement_the_engine_sends() {
        let sql = "select id from t where a = :id and b = :id and c = :org.id or d = :length";
        for dialect in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite, Dialect::Sqlserver] {
            let sent = lex::rewrite(sql, &lex::lex(sql, dialect).unwrap(), dialect.binds());
            let order: Vec<&str> = sent.order.iter().map(String::as_str).collect();
            assert_eq!(written(&sent.sql, &order).as_deref(), Some(sql), "{}: {}", dialect.name(), sent.sql);
        }
        assert_eq!(written("select '$' || '@p_' || $1", &["a"]).as_deref(), Some("select '$' || '@p_' || :a"));
        assert_eq!(written("select '$2', $1", &["a"]), None);
    }

    #[test]
    fn emits_every_fixture_in_module_code_json_character_for_character() {
        let fixtures: Vec<Value> = serde_json::from_str(include_str!("../../../tests/module-code.json")).expect("valid fixtures");
        assert_eq!(fixtures.len(), 8);
        for fixture in &fixtures {
            let name = fixture["name"].as_str().unwrap();
            let expected = fixture["code"].as_str().unwrap();
            let reply = handle_emit(&json!({ "op": "emit", "input": fixture["input"] }));
            assert_eq!(reply["status"], "emitted", "{name}: {reply}");
            assert_eq!(reply["code"].as_str().unwrap(), expected, "fixture mismatch: {name}");
        }
    }

    #[test]
    fn compute_marks_matches_every_fixture_with_marks() {
        let fixtures: Vec<Value> = serde_json::from_str(include_str!("../../../tests/module-code.json")).expect("valid fixtures");
        for fixture in &fixtures {
            if fixture["input"].get("marks").is_none() {
                continue;
            }
            let name = fixture["name"].as_str().unwrap();
            let expected = fixture["code"].as_str().unwrap();
            let reply = handle_emit(&json!({ "op": "emit", "input": fixture["input"], "computeMarks": true }));
            assert_eq!(reply["status"], "emitted", "{name}");
            assert_eq!(reply["code"].as_str().unwrap(), expected, "computeMarks mismatch: {name}");
        }
    }

    #[test]
    fn trimmed_statement_keeps_one_char_after_unclosed_block_comment() {
        assert_eq!(trimmed_statement("select 1  \n"), "select 1");
        assert_eq!(trimmed_statement("select 1 /*   "), "select 1 /* ");
        assert_eq!(trimmed_statement("select 1 as x\u{00a0}  "), "select 1 as x\u{00a0}");
    }

    #[test]
    fn proto_key_uses_json_parse_and_computed_row_key() {
        assert_eq!(row_source(&["__proto__".into(), "id".into()]), r#"(v) => ({ ["__proto__"]: v[0], "id": v[1] })"#);
        assert_eq!(literal(&json!({ "__proto__": 1 })), r#"JSON.parse("{\"__proto__\":1}")"#);
    }
}
