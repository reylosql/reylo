//! The check of a JSON value against the JSON Schema its statement writes, in a parameter's cast
//! (`:p::jsonb('{…}')`) or a member's type (`:rows::rows(meta jsonb('{…}'))`), before it is sent: the database
//! gets the statement without it. It is TypeScript's (`src/json-schema.ts`, `src/json-formats.ts`) rule for rule,
//! and the two change together. The engine refuses the keywords neither has (references,
//! `unevaluatedItems`, a schema in `unevaluatedProperties`, the dynamic keywords) before a module is written.

use crate::finite::Held;
use crate::json::{entries, Json, Object};
use regress::Regex;
use serde::{Serialize, Serializer};
use serde_json::value::{to_raw_value, RawValue};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::OnceLock;

/// A schema as its statement writes it, read the first time it checks a value.
pub struct JsonSchema {
    text: &'static str,
    read: OnceLock<Result<Read, String>>,
}

struct Read {
    schema: Json,
    rules: Rules,
}

impl JsonSchema {
    pub const fn new(text: &'static str) -> Self {
        JsonSchema { text, read: OnceLock::new() }
    }

    /// The JSON `text` with the defaults it leaves out, where it leaves one out; or why the schema refuses it, by
    /// where in the value and what is wrong there, never what it holds.
    pub(crate) fn check(&self, text: &RawValue) -> Result<Option<Box<RawValue>>, String> {
        let read = self.read.get_or_init(|| {
            let schema = serde_json::from_str(self.text).map_err(|e| e.to_string()).and_then(Json::read).map_err(|e| format!("has a JSON Schema that is no JSON: {e}"))?;
            let mut rules = Rules::default();
            rules.read(&schema)?;
            Ok(Read { schema, rules })
        });
        let Read { schema, rules } = read.as_ref().map_err(Clone::clone)?;
        let mut value = Json::read(text)?;
        let filled = rules.fill(schema, &mut value);
        rules.check(schema, &value, &At::Root, false).map_err(|failure| if failure.at.is_empty() { failure.why } else { format!("at {} {}", failure.at, failure.why) })?;
        filled.then(|| RawValue::from_string(completed(text, &value)?).map_err(|e| e.to_string())).transpose()
    }
}

/// A JSON parameter as its schema takes it, or why the schema refuses it, which fails the query before it
/// is sent.
pub struct Checked(Result<Box<RawValue>, String>);

impl Serialize for Checked {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().map_err(serde::ser::Error::custom)?.serialize(serializer)
    }
}

/// The parameter `name`, checked against `schema`.
pub fn checked<T: Serialize + ?Sized>(name: &str, schema: &JsonSchema, value: &T) -> Checked {
    let Checked(written) = written(name, value);
    Checked(written.and_then(|text| schema.check(&text).map(|filled| filled.unwrap_or(text)).map_err(|why| format!("the parameter {name} {why}"))))
}

/// The parameter `name` as JSON, which holds each of its floats.
pub fn written<T: Serialize + ?Sized>(name: &str, value: &T) -> Checked {
    Checked(to_raw_value(&Held(value)).map_err(|e| format!("the parameter {name}: {e}")))
}

/// `text` with what `value` has beside it, its defaults, each value it writes itself kept digit for digit.
fn completed(text: &RawValue, value: &Json) -> Result<String, String> {
    let json = |e: serde_json::Error| e.to_string();
    match value {
        Json::Object(object) => {
            let entries = entries(text.get())?;
            let member = |key: &str, value: String| Ok(format!("{}:{value}", serde_json::to_string(key).map_err(json)?));
            let own = entries.iter().map(|(key, text)| member(key, completed(text, &object[key])?));
            let added = object.iter().filter(|(key, _)| !entries.iter().any(|(own, _)| own == *key)).map(|(key, value)| member(key, value.to_string()));
            Ok(format!("{{{}}}", own.chain(added).collect::<Result<Vec<_>, String>>()?.join(",")))
        }
        Json::Array(items) => {
            let own: Vec<&RawValue> = serde_json::from_str(text.get()).map_err(json)?;
            let added = items[own.len()..].iter().map(|item| Ok(item.to_string()));
            Ok(format!("[{}]", own.iter().zip(items).map(|(text, item)| completed(text, item)).chain(added).collect::<Result<Vec<_>, String>>()?.join(",")))
        }
        _ => Ok(text.get().to_owned()),
    }
}

/// Why a schema refuses a value: the place in it, as a JSON Pointer, and what is wrong there.
struct Failure {
    at: String,
    why: String,
}

/// A place in the value, written only where a rule fails there.
enum At<'a> {
    Root,
    Key(&'a At<'a>, &'a str),
    Item(&'a At<'a>, usize),
}

impl fmt::Display for At<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            At::Root => Ok(()),
            At::Key(of, key) => write!(f, "{of}/{}", key.replace('~', "~0").replace('/', "~1")),
            At::Item(of, i) => write!(f, "{of}/{i}"),
        }
    }
}

impl At<'_> {
    fn fail<T>(&self, why: impl Into<String>) -> Result<T, Failure> {
        Err(Failure { at: self.to_string(), why: why.into() })
    }
}

/// The keys of an object a passing check read, for `unevaluatedProperties: false`.
type Keys<'v> = BTreeSet<&'v str>;

/// A schema's regular expressions, by their text.
#[derive(Default)]
struct Rules(HashMap<String, Regex>);

impl Rules {
    /// Reads the patterns in `schema` and in every schema inside it.
    fn read(&mut self, schema: &Json) -> Result<(), String> {
        let Json::Object(s) = schema else { return Ok(()) };
        let keyed = |key: &str| s.get(key).and_then(Json::as_object).into_iter().flatten();
        for pattern in s.get("pattern").and_then(Json::as_str).into_iter().chain(keyed("patternProperties").map(|(pattern, _)| pattern.as_str())) {
            // As ECMAScript reads it with Unicode on, else without, as TypeScript does.
            let regex = Regex::with_flags(pattern, "u").or_else(|_| Regex::new(pattern)).map_err(|e| format!("has a JSON Schema whose pattern {pattern} can't be read: {e}"))?;
            self.0.insert(pattern.to_owned(), regex);
        }
        for key in ["properties", "patternProperties", "dependentSchemas"] {
            keyed(key).try_for_each(|(_, of)| self.read(of))?;
        }
        for key in ["prefixItems", "allOf", "anyOf", "oneOf"] {
            s.get(key).and_then(Json::as_array).into_iter().flatten().try_for_each(|of| self.read(of))?;
        }
        ["items", "contains", "additionalProperties", "propertyNames", "not", "if", "then", "else"].into_iter().filter_map(|key| s.get(key)).try_for_each(|of| self.read(of))
    }

    fn matches(&self, pattern: &str, text: &str) -> bool {
        self.0.get(pattern).is_some_and(|regex| regex.find(text).is_some())
    }

    /// Fills in the `default` of each key and item `value` leaves out, wherever `schema` applies whatever the
    /// value holds, and says whether there was one. A key that is null keeps its null.
    fn fill(&self, schema: &Json, value: &mut Json) -> bool {
        let Json::Object(s) = schema else { return false };
        let none = Object::new();
        let of = |key: &str| s.get(key).and_then(Json::as_object).unwrap_or(&none);
        let mut filled = false;
        match value {
            Json::Object(o) => {
                let (properties, patterns) = (of("properties"), of("patternProperties"));
                for (key, default) in properties.iter().filter_map(|(key, of)| Some((key, of.get("default")?))) {
                    if !o.contains_key(key) {
                        o.insert(key.clone(), default.clone());
                        filled = true;
                    }
                }
                for (key, value) in o.iter_mut() {
                    let mut named = false;
                    if let Some(of) = properties.get(key) {
                        named = true;
                        filled |= self.fill(of, value);
                    }
                    for (_, of) in patterns.iter().filter(|(pattern, _)| self.matches(pattern, key)) {
                        named = true;
                        filled |= self.fill(of, value);
                    }
                    if let Some(of) = s.get("additionalProperties").filter(|_| !named) {
                        filled |= self.fill(of, value);
                    }
                }
                for (key, of) in of("dependentSchemas") {
                    if value.get(key).is_some() {
                        filled |= self.fill(of, value);
                    }
                }
            }
            Json::Array(items) => {
                let prefix = s.get("prefixItems").and_then(Json::as_array).map_or(&[][..], Vec::as_slice);
                for default in prefix.iter().skip(items.len()).map_while(|of| of.get("default")) {
                    items.push(default.clone());
                    filled = true;
                }
                for (i, value) in items.iter_mut().enumerate() {
                    if let Some(of) = prefix.get(i).or_else(|| s.get("items")) {
                        filled |= self.fill(of, value);
                    }
                }
            }
            _ => {}
        }
        for of in s.get("allOf").and_then(Json::as_array).into_iter().flatten() {
            filled |= self.fill(of, value);
        }
        // Only the branch the value takes.
        if let Some(of) = s.get("if") {
            if let Some(branch) = s.get(if self.admits(of, value) { "then" } else { "else" }) {
                filled |= self.fill(branch, value);
            }
        }
        filled
    }

    fn admits(&self, schema: &Json, value: &Json) -> bool {
        self.check(schema, value, &At::Root, false).is_ok()
    }

    /// Checks `value`, and gives the keys it read of an object where `gather` says that a schema around this one
    /// asks for them.
    fn check<'v>(&self, schema: &Json, value: &'v Json, at: &At, gather: bool) -> Result<Keys<'v>, Failure> {
        let s = match schema {
            Json::Bool(false) => return at.fail("must not be there: no value is allowed"),
            Json::Object(s) => s,
            _ => return Ok(Keys::new()),
        };
        let number = |key: &str| s.get(key).and_then(Json::as_number);
        let count = |key: &str| number(key).and_then(|n| n.text.parse::<f64>().ok()).map(|n| n as usize);
        let list = |key: &str| s.get(key).and_then(Json::as_array).map(Vec::as_slice);
        let none = Object::new();
        let of = |key: &str| s.get(key).and_then(Json::as_object).unwrap_or(&none);

        if let Some(kinds) = s.get("type") {
            let kinds: Vec<&str> = match kinds {
                Json::Array(kinds) => kinds.iter().filter_map(Json::as_str).collect(),
                kind => kind.as_str().into_iter().collect(),
            };
            if !kinds.iter().any(|kind| is(kind, value)) {
                return at.fail(format!("must be {}, got {}", kinds.join(" or "), kind(value)));
            }
        }
        if let Some(values) = list("enum").filter(|values| !values.contains(value)) {
            return at.fail(format!("must be one of {}", values.iter().map(Json::to_string).collect::<Vec<_>>().join(", ")));
        }
        if let Some(only) = s.get("const").filter(|only| *only != value) {
            return at.fail(format!("must be {only}"));
        }

        let mut keys = Keys::new();
        let gather = gather || s.get("unevaluatedProperties") == Some(&Json::Bool(false));
        match value {
            Json::Number(n) => {
                let bounds = [("maximum", "at most", Ordering::Greater, false), ("exclusiveMaximum", "less than", Ordering::Greater, true), ("minimum", "at least", Ordering::Less, false), ("exclusiveMinimum", "more than", Ordering::Less, true)];
                if let Some(of) = number("multipleOf").filter(|of| !n.is_multiple(of)) {
                    return at.fail(format!("must be a multiple of {}", of.text));
                }
                for (key, says, past, exclusive) in bounds {
                    let Some(bound) = number(key) else { continue };
                    let order = n.cmp(bound);
                    if order == past || exclusive && order == Ordering::Equal {
                        return at.fail(format!("must be {says} {}", bound.text));
                    }
                }
            }
            Json::String(text) => {
                if s.contains_key("maxLength") || s.contains_key("minLength") {
                    let length = text.chars().count();
                    if let Some(most) = count("maxLength").filter(|most| length > *most) {
                        return at.fail(format!("must be at most {most} characters long"));
                    }
                    if let Some(least) = count("minLength").filter(|least| length < *least) {
                        return at.fail(format!("must be at least {least} characters long"));
                    }
                }
                if let Some(pattern) = s.get("pattern").and_then(Json::as_str).filter(|pattern| !self.matches(pattern, text)) {
                    return at.fail(format!("must match the pattern {pattern}"));
                }
                if let Some(format) = s.get("format").and_then(Json::as_str).filter(|name| !format(name, text)) {
                    return at.fail(format!("must be a {format}"));
                }
            }
            Json::Array(items) => {
                if let Some(most) = count("maxItems").filter(|most| items.len() > *most) {
                    return at.fail(format!("must have at most {most} items"));
                }
                if let Some(least) = count("minItems").filter(|least| items.len() < *least) {
                    return at.fail(format!("must have at least {least} items"));
                }
                if s.get("uniqueItems") == Some(&Json::Bool(true)) {
                    let mut seen = HashMap::new();
                    for (i, item) in items.iter().enumerate() {
                        if let Some(first) = seen.insert(item, i) {
                            return at.fail(format!("must have no two equal items ({first} and {i})"));
                        }
                    }
                }
                let prefix = list("prefixItems").unwrap_or_default();
                for (i, item) in items.iter().enumerate() {
                    if let Some(of) = prefix.get(i).or_else(|| s.get("items")) {
                        self.check(of, item, &At::Item(at, i), false)?;
                    }
                }
                if let Some(of) = s.get("contains") {
                    let found = items.iter().filter(|item| self.admits(of, item)).count();
                    let least = count("minContains").unwrap_or(1);
                    if found < least {
                        return at.fail(if least == 1 { "must contain an item that matches its `contains` schema".into() } else { format!("must contain at least {least} items that match its `contains` schema") });
                    }
                    if let Some(most) = count("maxContains").filter(|most| found > *most) {
                        return at.fail(format!("must contain at most {most} items that match its `contains` schema"));
                    }
                }
            }
            Json::Object(o) => {
                if let Some(most) = count("maxProperties").filter(|most| o.len() > *most) {
                    return at.fail(format!("must have at most {most} keys"));
                }
                if let Some(least) = count("minProperties").filter(|least| o.len() < *least) {
                    return at.fail(format!("must have at least {least} keys"));
                }
                let lacks = |needs: &Json| needs.as_array().into_iter().flatten().filter_map(Json::as_str).find(|key| !o.contains_key(*key)).map(str::to_owned);
                if let Some(key) = s.get("required").and_then(lacks) {
                    return at.fail(format!("must have the key {key:?}"));
                }
                for (key, needs) in of("dependentRequired").iter().filter(|(key, _)| o.contains_key(*key)) {
                    if let Some(need) = lacks(needs) {
                        return at.fail(format!("must have the key {need:?} beside {key:?}"));
                    }
                }
                let (properties, patterns) = (of("properties"), of("patternProperties"));
                for (key, value) in o {
                    let here = At::Key(at, key);
                    let mut named = false;
                    if let Some(of) = properties.get(key) {
                        named = true;
                        self.check(of, value, &here, false)?;
                    }
                    for (_, of) in patterns.iter().filter(|(pattern, _)| self.matches(pattern, key)) {
                        named = true;
                        self.check(of, value, &here, false)?;
                    }
                    match s.get("additionalProperties").filter(|_| !named) {
                        Some(Json::Bool(false)) => return here.fail("is a key the schema does not allow"),
                        Some(of) => {
                            named = true;
                            self.check(of, value, &here, false)?;
                        }
                        None => {}
                    }
                    if gather && named {
                        keys.insert(key);
                    }
                    if s.get("propertyNames").is_some_and(|of| !self.admits(of, &Json::String(key.clone()))) {
                        return here.fail("is a key whose name the schema does not allow");
                    }
                }
                for (_, of) in of("dependentSchemas").iter().filter(|(key, _)| o.contains_key(*key)) {
                    keys.extend(self.check(of, value, at, gather)?);
                }
            }
            Json::Null | Json::Bool(_) => {}
        }

        // The applicators: a schema's keys count only where the value passed it.
        for of in list("allOf").unwrap_or_default() {
            keys.extend(self.check(of, value, at, gather)?);
        }
        if let Some(any) = list("anyOf") {
            let mut passed = false;
            for read in any.iter().filter_map(|of| self.check(of, value, at, gather).ok()) {
                passed = true;
                keys.extend(read);
                if !gather {
                    break;
                }
            }
            if !passed {
                return at.fail("must match one of its `anyOf` schemas");
            }
        }
        if let Some(one) = list("oneOf") {
            let mut passed = one.iter().filter_map(|of| self.check(of, value, at, gather).ok());
            match (passed.next(), passed.next()) {
                (Some(read), None) => keys.extend(read),
                (None, _) => return at.fail("must match one of its `oneOf` schemas"),
                _ => return at.fail("must match only one of its `oneOf` schemas, and matches more"),
            }
        }
        if s.get("not").is_some_and(|of| self.admits(of, value)) {
            return at.fail("must not match its `not` schema");
        }
        if let Some(of) = s.get("if") {
            let read = self.check(of, value, at, gather).ok();
            if let Some(branch) = s.get(if read.is_some() { "then" } else { "else" }) {
                keys.extend(self.check(branch, value, at, gather)?);
            }
            keys.extend(read.into_iter().flatten());
        }
        if let (Some(Json::Bool(allowed)), Json::Object(o)) = (s.get("unevaluatedProperties"), value) {
            if let Some(key) = o.keys().find(|key| !allowed && !keys.contains(key.as_str())) {
                return At::Key(at, key).fail("is a key the schema does not allow");
            }
            // `true` reads every key left, for a schema around this one.
            if gather {
                keys.extend(o.keys().map(String::as_str));
            }
        }
        Ok(keys)
    }
}

fn is(kind: &str, value: &Json) -> bool {
    match kind {
        "null" => matches!(value, Json::Null),
        "boolean" => matches!(value, Json::Bool(_)),
        "number" => matches!(value, Json::Number(_)),
        "integer" => matches!(value, Json::Number(n) if n.is_whole()),
        "string" => matches!(value, Json::String(_)),
        "array" => matches!(value, Json::Array(_)),
        "object" => matches!(value, Json::Object(_)),
        _ => false,
    }
}

fn kind(value: &Json) -> &'static str {
    match value {
        Json::Null => "null",
        Json::Bool(_) => "a boolean",
        Json::Number(_) if is("integer", value) => "an integer",
        Json::Number(_) => "a number",
        Json::String(_) => "a string",
        Json::Array(_) => "an array",
        Json::Object(_) => "an object",
    }
}

/// Whether `text` is of the format `name`: RFC 3339's dates and times, a UUID, an email and an IP address, a host
/// name, a URI and a regular expression. Any other format holds nothing.
fn format(name: &str, text: &str) -> bool {
    match name {
        "date" => date(text),
        "time" => time(text),
        "date-time" => text.is_char_boundary(10) && text.is_char_boundary(11) && matches!(text.get(10..11), Some("T" | "t" | " ")) && date(&text[..10]) && time(&text[11..]),
        "uuid" => text.len() == 36 && text.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() }),
        "email" => email(text),
        "ipv4" => text.parse::<std::net::Ipv4Addr>().is_ok(),
        "ipv6" => text.parse::<std::net::Ipv6Addr>().is_ok(),
        "hostname" => text.len() <= 253 && text.split('.').all(label),
        "uri" => uri(text),
        "regex" => Regex::with_flags(text, "u").is_ok(),
        _ => true,
    }
}

/// The number `text` writes in exactly `width` digits.
fn digits(text: &str, width: usize) -> Option<i32> {
    (text.len() == width && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
}

fn date(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let [y, m, d] = parts[..] else { return false };
    let (Some(y), Some(m), Some(d)) = (digits(y, 4), digits(m, 2), digits(d, 2)) else { return false };
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    (1..=12).contains(&m) && (1..=days[m as usize - 1]).contains(&d)
}

fn time(text: &str) -> bool {
    let minutes = |text: &str, sep: char| {
        let (h, m) = text.split_once(sep)?;
        let (h, m) = (digits(h, 2)?, digits(m, 2)?);
        (h <= 23 && m <= 59).then_some(h * 60 + m)
    };
    let read = || {
        let at = text.find(['Z', 'z', '+', '-'])?;
        let (clock, zone) = text.split_at(at);
        let offset = match zone.as_bytes()[0] {
            b'+' => minutes(&zone[1..], ':')?,
            b'-' => -minutes(&zone[1..], ':')?,
            _ => (zone.len() == 1).then_some(0)?,
        };
        let (clock, fraction) = clock.split_once('.').unwrap_or((clock, "0"));
        if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (clock, second) = clock.rsplit_once(':')?;
        let (clock, second) = (minutes(clock, ':')?, digits(second, 2)?);
        // A leap second is 23:59:60 in UTC.
        Some(second < 60 || second == 60 && (clock - offset).rem_euclid(1440) == 23 * 60 + 59)
    };
    read() == Some(true)
}

/// A host name's label: letters, digits and hyphens inside, at most 63. One with `--` in its third and fourth
/// places is an encoded name, `xn--`, which decodes to one IDNA 2008 allows.
fn label(text: &str) -> bool {
    let plain = !text.is_empty() && text.len() <= 63 && !text.starts_with('-') && !text.ends_with('-') && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    plain && (text.get(2..4) != Some("--") || text[..2].eq_ignore_ascii_case("xn") && punycode(&text[4..].to_ascii_lowercase()).is_some_and(|label| unicode_label(&label)))
}

/// RFC 3492's decoding of a Punycode string, none where it is not one.
fn punycode(text: &str) -> Option<Vec<char>> {
    const BASE: u64 = 36;
    let (plain, encoded) = text.rsplit_once('-').filter(|(plain, _)| !plain.is_empty()).unwrap_or(("", text));
    if plain.is_empty() && encoded.is_empty() {
        return None;
    }
    let mut out: Vec<char> = plain.chars().collect();
    let (mut n, mut i, mut bias) = (128u64, 0u64, 72u64);
    let mut digits = encoded.bytes().map(|b| match b {
        b'a'..=b'z' => Some(u64::from(b - b'a')),
        b'0'..=b'9' => Some(u64::from(b - b'0') + 26),
        _ => None,
    });
    while digits.len() > 0 {
        let (old, mut weight, mut k) = (i, 1u64, BASE);
        loop {
            let digit = digits.next()??;
            i = i.checked_add(digit.checked_mul(weight)?)?;
            let threshold = k.saturating_sub(bias).clamp(1, 26);
            if digit < threshold {
                break;
            }
            weight = weight.checked_mul(BASE - threshold)?;
            k += BASE;
        }
        let points = out.len() as u64 + 1;
        let mut delta = (i - old) / if old == 0 { 700 } else { 2 };
        delta += delta / points;
        bias = 0;
        while delta > 455 {
            delta /= BASE - 1;
            bias += BASE;
        }
        bias += BASE * delta / (delta + 38);
        n = n.checked_add(i / points)?;
        i %= points;
        out.insert(i as usize, char::from_u32(u32::try_from(n).ok()?)?);
        i += 1;
    }
    Some(out)
}

/// Whether IDNA 2008 allows a decoded label: the contextual rules of RFC 5892's appendix A for a middle dot, a Greek
/// keraia, a Hebrew geresh and gershayim, a Katakana middle dot, both sets of Arabic digits and the joiners, no
/// combining mark first, and none of the characters it disallows by name. A zero width non-joiner that follows no
/// virama is taken where it joins two letters of a joining script, short of the joining types the rule names.
fn unicode_label(label: &[char]) -> bool {
    const VIRAMA: [u32; 65] = [
        0x094d, 0x09cd, 0x0a4d, 0x0acd, 0x0b4d, 0x0bcd, 0x0c4d, 0x0ccd, 0x0d3b, 0x0d3c, 0x0d4d, 0x0dca, 0x0e3a, 0x0eba, 0x0f84, 0x1039, 0x103a, 0x1714, 0x1715, 0x1734, 0x17d2, 0x1a60, 0x1b44, 0x1baa, 0x1bab, 0x1bf2, 0x1bf3, 0x2d7f, 0xa806, 0xa82c, 0xa8c4, 0xa953,
        0xa9c0, 0xaaf6, 0xabed, 0x10a3f, 0x11046, 0x11070, 0x1107f, 0x110b9, 0x11133, 0x11134, 0x111c0, 0x11235, 0x112ea, 0x1134d, 0x11442, 0x114c2, 0x115bf, 0x1163f, 0x116b6, 0x1172b, 0x11839, 0x1193d, 0x1193e, 0x119e0, 0x11a34, 0x11a47, 0x11a99, 0x11c3f, 0x11d44, 0x11d45, 0x11d97, 0x11f41, 0x11f42,
    ];
    const JOINING: &str = r"[\p{Script=Arabic}\p{Script=Syriac}\p{Script=Nko}\p{Script=Mongolian}\p{Script=Mandaic}\p{Script=Manichaean}\p{Script=Adlam}\p{Script=Hanifi_Rohingya}\p{Script=Sogdian}]";
    let is = |c: Option<&char>, class: &str| c.is_some_and(|c| Regex::with_flags(class, "u").is_ok_and(|class| class.find(c.encode_utf8(&mut [0; 4])).is_some()));
    let virama = |c: Option<&char>| c.is_some_and(|c| VIRAMA.contains(&u32::from(*c)));
    if label.is_empty() || is(label.first(), r"\p{M}") || label.get(2..4) == Some(&['-', '-']) {
        return false;
    }
    let allowed = |(i, c): (usize, &char)| {
        let (before, after) = (i.checked_sub(1).and_then(|i| label.get(i)), label.get(i + 1));
        match u32::from(*c) {
            0x0640 | 0x07fa | 0x302e | 0x302f | 0x3031..=0x3035 | 0x303b => false,
            0x00b7 => before == Some(&'l') && after == Some(&'l'),
            0x0375 => is(after, r"\p{Script=Greek}"),
            0x05f3 | 0x05f4 => is(before, r"\p{Script=Hebrew}"),
            0x30fb => label.iter().any(|c| *c != '\u{30fb}' && is(Some(c), r"[\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Han}]")),
            0x200d => virama(before),
            0x200c => {
                let letter = |c: &&char| !is(Some(*c), r"\p{Mn}");
                virama(before) || is(label[..i].iter().rev().find(letter), JOINING) && is(label[i + 1..].iter().find(letter), JOINING)
            }
            _ => true,
        }
    };
    let has = |digits: std::ops::RangeInclusive<char>| label.iter().any(|c| digits.contains(c));
    label.iter().enumerate().all(allowed) && !(has('\u{660}'..='\u{669}') && has('\u{6f0}'..='\u{6f9}'))
}

/// RFC 5321's mailbox, in ASCII: a dot-string or a quoted string, `@`, and a domain or an address in brackets.
fn email(text: &str) -> bool {
    let Some((local, domain)) = text.rsplit_once('@') else { return false };
    let atom = |atom: &str| !atom.is_empty() && atom.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&b));
    let quoted = |text: &str| {
        let Some(inside) = text.strip_prefix('"').and_then(|text| text.strip_suffix('"')) else { return false };
        let mut bytes = inside.bytes();
        while let Some(b) = bytes.next() {
            let written = if b == b'\\' { bytes.next() } else { Some(b).filter(|b| *b != b'"') };
            if !written.is_some_and(|b| (0x20..0x7f).contains(&b)) {
                return false;
            }
        }
        true
    };
    if !(local.split('.').all(atom) || local.len() > 1 && quoted(local)) {
        return false;
    }
    if let Some(address) = domain.strip_prefix('[').and_then(|domain| domain.strip_suffix(']')) {
        return match address.get(..5).filter(|tag| tag.eq_ignore_ascii_case("ipv6:")) {
            Some(_) => format("ipv6", &address[5..]),
            None => format("ipv4", address),
        };
    }
    let label = |label: &str| !label.is_empty() && label.len() <= 63 && !label.starts_with('-') && !label.ends_with('-') && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    domain.len() <= 255 && domain.split('.').all(label)
}

/// RFC 3986's URI: a scheme, an authority after `//` or a path, a query and a fragment, each of the characters its
/// part allows.
fn uri(text: &str) -> bool {
    /// Whether `text` holds only letters, digits, `also` and `%` before two hexadecimal digits.
    fn holds(text: &str, also: &str) -> bool {
        let mut rest = text.as_bytes();
        while let Some((&b, after)) = rest.split_first() {
            rest = match b {
                b'%' if after.len() > 1 && after[0].is_ascii_hexdigit() && after[1].is_ascii_hexdigit() => &after[2..],
                _ if b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=".contains(&b) || also.as_bytes().contains(&b) => after,
                _ => return false,
            };
        }
        true
    }
    let Some((scheme, rest)) = text.split_once(':') else { return false };
    if !scheme.starts_with(|c: char| c.is_ascii_alphabetic()) || !scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b)) {
        return false;
    }
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    if !holds(fragment, ":@/?") || !holds(query, ":@/?") {
        return false;
    }
    let Some(rest) = rest.strip_prefix("//") else { return holds(rest, ":@/") };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (user, host) = authority.rsplit_once('@').unwrap_or(("", authority));
    if !holds(path, ":@/") || !holds(user, ":") {
        return false;
    }
    let port = |port: &str| port.bytes().all(|b| b.is_ascii_digit());
    if let Some(address) = host.strip_prefix('[') {
        let Some((address, after)) = address.split_once(']') else { return false };
        // A form of address yet to come: `v`, its version, a dot and its text.
        let later = address.strip_prefix(['v', 'V']).and_then(|text| text.split_once('.')).is_some_and(|(version, text)| {
            !version.is_empty() && version.bytes().all(|b| b.is_ascii_hexdigit()) && !text.is_empty() && !text.contains('%') && holds(text, ":")
        });
        return (later || format("ipv6", address)) && (after.is_empty() || after.strip_prefix(':').is_some_and(port));
    }
    let (host, digits) = host.rsplit_once(':').unwrap_or((host, ""));
    port(digits) && holds(host, "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structured::{held_rows, Names, Rule};
    use serde_json::{json, Value};

    fn sent(schema: &'static str, value: Value) -> Result<String, String> {
        serde_json::to_string(&checked("p", &JsonSchema::new(schema), &value)).map_err(|e| e.to_string())
    }

    #[test]
    fn a_value_is_held_to_its_schema() {
        assert_eq!(sent(r#"{"type":"integer","minimum":1}"#, json!(1)), Ok("1".into()));
        let refused = |schema, value| sent(schema, value).unwrap_err();
        assert_eq!(refused(r#"{"type":"integer","minimum":1}"#, json!(0)), "the parameter p must be at least 1");
        // Where the value is refused, and nothing of what it holds.
        assert_eq!(refused(r#"{"properties":{"a/b":{"items":{"type":"string","pattern":"^sk_"}}}}"#, json!({ "a/b": ["sk_1", "hunter2"] })), "the parameter p at /a~1b/1 must match the pattern ^sk_");
        // JSON has no NaN, which serde writes as null.
        assert_eq!(refused(r#"{"type":["number","string"]}"#, json!(null)), "the parameter p must be number or string, got null");
        assert_eq!(refused(r#"{"enum":["a",{"b":1}]}"#, json!(2)), r#"the parameter p must be one of "a", {"b":1}"#);
        // Exact past what an f64 holds, on both sides.
        assert!(sent(r#"{"maximum":9007199254740992}"#, json!(9007199254740993u64)).is_err());
        assert_eq!(sent(r#"{"multipleOf":0.1}"#, json!(0.3)), Ok("0.3".into()));
        assert!(sent(r#"{"multipleOf":1}"#, json!(1.0000000000000002)).is_err() && sent(r#"{"multipleOf":1e-300}"#, json!(1e300)).is_ok());
        assert_eq!(refused(r#"{"uniqueItems":true}"#, json!([1, { "a": 1, "b": 2 }, 2, { "b": 2.0, "a": 1 }])), "the parameter p must have no two equal items (1 and 3)");
        assert_eq!(refused(r#"{"pattern":"("}"#, json!("a")).split(" can't").next(), Some("the parameter p has a JSON Schema whose pattern ("));
    }

    #[test]
    fn a_default_fills_what_the_value_leaves_out() {
        let sent = |schema, value| serde_json::from_str::<Value>(&sent(schema, value).unwrap()).unwrap();
        const ROLE: &str = r#"{"type":"object","properties":{"role":{"type":"string","default":"member"},"at":{"type":"array","prefixItems":[{},{"default":2}]}}}"#;
        assert_eq!(sent(ROLE, json!({ "at": [1] })), json!({ "at": [1, 2], "role": "member" }));
        assert_eq!(sent(ROLE, json!({ "role": "admin" })), json!({ "role": "admin" }));
        const KIND: &str = r#"{"patternProperties":{"^x":{"properties":{"n":{"default":1}}}},"additionalProperties":{"properties":{"n":{"default":2}}},"if":{"required":["y"]},"then":{"properties":{"z":{"default":{}}}}}"#;
        assert_eq!(sent(KIND, json!({ "xa": {}, "y": {} })), json!({ "xa": { "n": 1 }, "y": { "n": 2 }, "z": {} }));
    }

    #[test]
    fn a_default_leaves_the_rest_as_it_was_written() {
        let sent = |schema: &'static str, text: &str| {
            let text = RawValue::from_string(text.into()).unwrap();
            serde_json::to_string(&checked("p", &JsonSchema::new(schema), &text)).map_err(|e| e.to_string())
        };
        const OPEN: &str = r#"{"properties":{"k":{"default":"a"},"in":{"items":{"properties":{"b":{"default":1}}}},"pair":{"prefixItems":[{},{"default":2}]}}}"#;
        assert_eq!(
            sent(OPEN, r#"{"z":340282366920938463463374607431768211455,"in":[{"c":0.12345678901234567890123},{"b":1.50}],"pair":[1.0]}"#).unwrap(),
            r#"{"z":340282366920938463463374607431768211455,"in":[{"c":0.12345678901234567890123,"b":1},{"b":1.50}],"pair":[1.0,2],"k":"a"}"#
        );
        // Each number is checked as it is written, past what an f64 holds.
        for (schema, long) in [(r#"{"type":"integer"}"#, "1.00000000000000001"), (r#"{"maximum":1}"#, "1.00000000000000001"), (r#"{"multipleOf":2}"#, "18446744073709551617"), (r#"{"const":0.1}"#, "0.1000000000000000000001")] {
            assert!(sent(schema, long).is_err(), "{long}");
        }
        assert_eq!(sent(r#"{"type":"integer","multipleOf":2}"#, "1e400").as_deref(), Ok("1e400"));
        // Of two equal keys, a database may read either.
        assert_eq!(sent(OPEN, r#"{"k":1,"in":[],"k":2}"#).unwrap_err(), r#"the parameter p has the key "k" twice in one object"#);
        assert!(sent(OPEN, &format!("{}{}", "[".repeat(200), "]".repeat(200))).unwrap_err().ends_with("nests more than 127 levels"));
    }

    #[test]
    fn a_member_is_held_to_its_schema_in_every_row() {
        static META: JsonSchema = JsonSchema::new(r#"{"type":"object","properties":{"n":{"type":"integer","minimum":1},"kind":{"default":"a"}}}"#);
        // The other members go as they were written, digit for digit.
        let price = RawValue::from_string("0.10000000000000000000000001".into()).unwrap();
        #[derive(Serialize)]
        struct Row<'a> { price: &'a RawValue, meta: Option<Value> }
        let sent = |value: Vec<Option<Value>>| {
            let rows: Vec<Row> = value.into_iter().map(|meta| Row { price: &price, meta }).collect();
            held_rows("rows", true, &Names::Any, &[("meta", Rule::Schema(&META))], &rows).0
        };
        let text = sent(vec![Some(json!({ "n": 1 })), None]).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap()[0]["meta"], json!({ "n": 1, "kind": "a" }));
        assert_eq!(text.matches("0.10000000000000000000000001").count(), 2, "{text}");
        assert_eq!(sent(vec![None, Some(json!({ "n": 0 }))]), Err("the parameter rows: meta of row 2 at /n must be at least 1".into()));
        let twice = RawValue::from_string(r#"{"meta":{"n":0},"meta":{"n":1}}"#.into()).unwrap();
        assert_eq!(held_rows("row", false, &Names::Any, &[("meta", Rule::Schema(&META))], &twice).0, Err(r#"the parameter row: has the key "meta" twice in one object"#.into()));
        assert_eq!(held_rows("row", false, &Names::Any, &[("meta", Rule::Schema(&META))], &json!({ "meta": { "n": 0 } })).0, Err("the parameter row: meta at /n must be at least 1".into()));
    }

    /// JSON Schema's own test suite (json-schema-org/JSON-Schema-Test-Suite), where `REYLO_JSON_SCHEMA_SUITE` names a
    /// checkout, but for the keywords the engine refuses, as `lab/json-schema-suite` runs it on TypeScript.
    #[test]
    fn the_official_suite_passes() {
        let Some(suite) = std::env::var_os("REYLO_JSON_SCHEMA_SUITE") else { return };
        const REFUSED: [&str; 12] = ["$ref", "$defs", "definitions", "$dynamicRef", "$dynamicAnchor", "$recursiveRef", "$recursiveAnchor", "$anchor", "$id", "$vocabulary", "unevaluatedItems", "contentSchema"];
        fn refused(schema: &Json) -> bool {
            match schema {
                Json::Object(s) => s.iter().any(|(key, of)| {
                    REFUSED.contains(&key.as_str()) || key == "unevaluatedProperties" && !matches!(of, Json::Bool(_)) || key == "$schema" && of.as_str() != Some("https://json-schema.org/draft/2020-12/schema") || refused(of)
                }),
                Json::Array(of) => of.iter().any(refused),
                _ => false,
            }
        }
        const SKIP: [&str; 11] = ["ref", "refRemote", "anchor", "defs", "dynamicRef", "vocabulary", "infinite-loop-detection", "unevaluatedItems", "format", "content", "default"];
        const FORMATS: [&str; 11] = ["date-time", "date", "time", "email", "ipv4", "ipv6", "uuid", "hostname", "uri", "regex", "unknown"];
        const OPTIONAL: [&str; 4] = ["bignum", "ecmascript-regex", "non-bmp-regex", "float-overflow"];
        let tests = std::path::Path::new(&suite).join("tests/draft2020-12");
        let named = |dir: &str, keep: &dyn Fn(&str) -> bool| -> Vec<_> {
            let files = std::fs::read_dir(tests.join(dir)).unwrap().map(|file| file.unwrap().path());
            files.filter(|path| path.extension().is_some_and(|e| e == "json") && keep(path.file_stem().unwrap().to_str().unwrap())).collect()
        };
        let files = [named("", &|name| !SKIP.contains(&name)), named("optional/format", &|name| FORMATS.contains(&name)), named("optional", &|name| OPTIONAL.contains(&name))].concat();
        let (mut passed, mut failed) = (0, Vec::new());
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            let groups = Json::read(serde_json::from_str(&text).unwrap()).unwrap();
            for group in groups.as_array().unwrap() {
                let of = |key| group.get(key).unwrap();
                if refused(of("schema")) {
                    continue;
                }
                let schema = JsonSchema::new(Box::leak(of("schema").to_string().into_boxed_str()));
                for test in of("tests").as_array().unwrap() {
                    let valid = schema.check(&RawValue::from_string(test.get("data").unwrap().to_string()).unwrap());
                    if valid.is_ok() == (test.get("valid") == Some(&Json::Bool(true))) { passed += 1 } else { failed.push(format!("{}: {}: {} ({valid:?})", file.file_stem().unwrap().to_string_lossy(), of("description"), test.get("description").unwrap())) }
                }
            }
        }
        println!("{passed} passed");
        assert!(failed.is_empty(), "{} failed:\n{}", failed.len(), failed.join("\n"));
    }
}
