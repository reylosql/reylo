//! A JSON value as its text writes it, for the checks of one before it is sent: each number by its digits, which an
//! `f64` would round, and no key twice in one object, of which a database may read either.

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::hash::{Hash, Hasher};

/// Equal to another of the same value: a number by its amount, an object by its keys whatever their order.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Json>),
    Object(Object),
}

pub(crate) type Object = BTreeMap<String, Json>;

/// A number's text and its value: the digits, with no zero before or after them, and how many of them, or of zeros
/// after them, stand before the point.
#[derive(Clone)]
pub(crate) struct Number {
    pub text: String,
    negative: bool,
    digits: String,
    point: i64,
}

impl Number {
    /// One past what any database holds is refused.
    fn read(text: &str) -> Result<Number, String> {
        let (negative, unsigned) = text.strip_prefix('-').map_or((false, text), |rest| (true, rest));
        let (number, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        let written = format!("{whole}{fraction}");
        let digits = written.trim_start_matches('0');
        if digits.is_empty() {
            return Ok(Number { text: text.into(), negative: false, digits: String::new(), point: 0 });
        }
        let before = whole.len() as i64 - (written.len() - digits.len()) as i64;
        let point = exponent.parse::<i64>().ok().and_then(|exponent| exponent.checked_add(before)).filter(|point| (-200_000..=200_000).contains(point));
        let point = point.ok_or("holds a number too large or too small to check")?;
        Ok(Number { text: text.into(), negative, digits: digits.trim_end_matches('0').into(), point })
    }

    pub fn is_whole(&self) -> bool {
        self.digits.len() as i64 <= self.point.max(0)
    }

    /// Whether it is `of` times a whole number.
    pub fn is_multiple(&self, of: &Number) -> bool {
        if self.digits.is_empty() || of.digits.is_empty() {
            return !of.digits.is_empty();
        }
        // As whole numbers, of which this one's then has so many zeros after its digits. It has none of its own, so
        // it is no multiple of ten.
        let zeros = (self.point - self.digits.len() as i64) - (of.point - of.digits.len() as i64);
        // A remainder and one digit more fit below 37 digits.
        let step = of.digits.parse::<u128>().ok().filter(|_| of.digits.len() <= 37);
        let (Some(step), Ok(zeros)) = (step, usize::try_from(zeros)) else { return self == of };
        let digits = self.digits.bytes().map(|b| u128::from(b - b'0')).chain(std::iter::repeat_n(0, zeros));
        digits.fold(0, |left, digit| (left * 10 + digit) % step) == 0
    }

    fn sign(&self) -> i8 {
        if self.digits.is_empty() { 0 } else if self.negative { -1 } else { 1 }
    }
}

impl Ord for Number {
    fn cmp(&self, other: &Self) -> Ordering {
        let size = || (self.point, &self.digits).cmp(&(other.point, &other.digits));
        self.sign().cmp(&other.sign()).then_with(|| if self.negative { size().reverse() } else { size() })
    }
}

impl PartialOrd for Number {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Number {}

impl Hash for Number {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.negative, &self.digits, self.point).hash(state);
    }
}

/// How many lists and objects deep a value is read, each level a call.
const DEEPEST: usize = 127;

fn too_deep() -> String {
    format!("nests more than {DEEPEST} levels")
}

/// `text`, JSON that a check goes on to walk level by level, where it nests no deeper than one is read. It is counted
/// with no call for a level, which one nested deep enough would overflow the stack with.
pub(crate) fn shallow(text: &str) -> Result<&str, String> {
    if !text.starts_with(['[', '{']) {
        return Ok(text);
    }
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    for byte in text.bytes() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b'[' | b'{' if !quoted => depth += 1,
            b']' | b'}' if !quoted => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth > DEEPEST {
            return Err(too_deep());
        }
    }
    Ok(text)
}

impl Json {
    pub fn read(text: &RawValue) -> Result<Json, String> {
        Json::nested(text, 0)
    }

    fn nested(text: &RawValue, depth: usize) -> Result<Json, String> {
        let json = |e: serde_json::Error| e.to_string();
        if depth > DEEPEST {
            return Err(too_deep());
        }
        let text = text.get();
        Ok(match text.as_bytes().first() {
            Some(b'{') => Json::Object(entries(text)?.into_iter().map(|(key, value)| Ok((key, Json::nested(value, depth + 1)?))).collect::<Result<_, String>>()?),
            Some(b'[') => Json::Array(serde_json::from_str::<Vec<&RawValue>>(text).map_err(json)?.into_iter().map(|item| Json::nested(item, depth + 1)).collect::<Result<_, _>>()?),
            Some(b'"') => Json::String(serde_json::from_str(text).map_err(json)?),
            Some(b't') => Json::Bool(true),
            Some(b'f') => Json::Bool(false),
            Some(b'n') => Json::Null,
            _ => Json::Number(Number::read(text)?),
        })
    }

    pub fn as_str(&self) -> Option<&str> {
        if let Json::String(text) = self { Some(text) } else { None }
    }

    pub fn as_number(&self) -> Option<&Number> {
        if let Json::Number(n) = self { Some(n) } else { None }
    }

    pub fn as_array(&self) -> Option<&Vec<Json>> {
        if let Json::Array(items) = self { Some(items) } else { None }
    }

    pub fn as_object(&self) -> Option<&Object> {
        if let Json::Object(object) = self { Some(object) } else { None }
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        self.as_object()?.get(key)
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let quoted = |text: &str| serde_json::to_string(text).map_err(|_| fmt::Error);
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(value) => write!(f, "{value}"),
            Json::Number(n) => f.write_str(&n.text),
            Json::String(text) => f.write_str(&quoted(text)?),
            Json::Array(items) => {
                f.write_str("[")?;
                for (i, item) in items.iter().enumerate() {
                    write!(f, "{}{item}", if i == 0 { "" } else { "," })?;
                }
                f.write_str("]")
            }
            Json::Object(object) => {
                f.write_str("{")?;
                for (i, (key, value)) in object.iter().enumerate() {
                    write!(f, "{}{}:{value}", if i == 0 { "" } else { "," }, quoted(key)?)?;
                }
                f.write_str("}")
            }
        }
    }
}

/// The keys of the object `text` writes and each one's own text, in order, or why it is no such object: a key it
/// has twice is refused.
pub(crate) fn entries(text: &str) -> Result<Vec<(String, &RawValue)>, String> {
    struct Entries<'t>(Vec<(String, &'t RawValue)>);
    impl<'t> Deserialize<'t> for Entries<'t> {
        fn deserialize<D: Deserializer<'t>>(deserializer: D) -> Result<Self, D::Error> {
            struct Keys;
            impl<'t> Visitor<'t> for Keys {
                type Value = Entries<'t>;
                fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                    f.write_str("an object")
                }
                fn visit_map<A: MapAccess<'t>>(self, mut map: A) -> Result<Entries<'t>, A::Error> {
                    let mut entries = Vec::new();
                    while let Some(entry) = map.next_entry()? {
                        entries.push(entry);
                    }
                    Ok(Entries(entries))
                }
            }
            deserializer.deserialize_map(Keys)
        }
    }
    let Entries(entries) = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut seen = BTreeSet::new();
    match entries.iter().find(|(key, _)| !seen.insert(key)) {
        Some((key, _)) => Err(format!("has the key {key:?} twice in one object")),
        None => Ok(entries),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_has_the_value_of_its_digits() {
        let of = |text: &str| Number::read(text).unwrap();
        for (same, as_this) in [("1.0", "1"), ("0.10e1", "1"), ("-0", "0"), ("0e999999999999", "0"), ("1e400", "10e399"), ("120", "1.2e2")] {
            assert!(of(same) == of(as_this) && Json::Number(of(same)) == Json::Number(of(as_this)), "{same}");
        }
        for (less, more) in [("0.15", "0.2"), ("1", "1.00000000000000001"), ("-2", "-1.5"), ("-1", "0"), ("0", "1e-400"), ("9007199254740992", "9007199254740993"), ("99", "100")] {
            assert!(of(less) < of(more), "{less}");
        }
        assert!(["1", "-3.0", "1e400", "0", "18446744073709551617"].iter().all(|n| of(n).is_whole()));
        assert!(["1.00000000000000001", "1e-400", "0.5"].iter().all(|n| !of(n).is_whole()));
        for (n, step) in [("0.3", "0.1"), ("20", "4"), ("5", "0.5"), ("1", "0.25"), ("0", "7"), ("1e400", "2"), ("-4.5", "1.5"), ("18446744073709551618", "2")] {
            assert!(of(n).is_multiple(&of(step)), "{n}");
        }
        for (n, step) in [("0.35", "0.1"), ("15", "10"), ("2", "4"), ("18446744073709551617", "2"), ("1", "0"), ("1e400", "3")] {
            assert!(!of(n).is_multiple(&of(step)), "{n}");
        }
        assert!(["1e200001", "1e-99999999999999999999", "0.1e-9223372036854775808", "1e9223372036854775807"].iter().all(|n| Number::read(n).is_err()));
    }

    #[test]
    fn a_value_prints_as_it_was_written() {
        let text = r#"{"a":[1.50,-0,1e400],"b":{"\n\"é":null},"c":true}"#;
        assert_eq!(Json::read(&RawValue::from_string(text.into()).unwrap()).unwrap().to_string(), text);
        assert_eq!(entries(r#"{"a":1,"b":2,"a":3}"#).unwrap_err(), r#"has the key "a" twice in one object"#);
    }
}
