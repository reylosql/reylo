//! A `${VAR}` in the project file, and its value. A variable is `${NAME}`, or `${NAME:-fallback}`,
//! whose fallback is read where `NAME` is unset or empty and may hold variables of its own, as a
//! shell reads one. A name is a letter or `_`, then letters, digits and `_`; a `${` that opens
//! neither is text. A value is taken as it is, never read for variables again. In the file's text,
//! before YAML has read where its values end, a variable is written on one line ([`file_vars`]); in
//! a value YAML has read, a fallback may span lines. The type check reads
//! `direct_url` the same way (`interpolate` in src/project.ts), and both are held to
//! variable-cases.json.

/// A variable in a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Var<'a> {
    /// Its byte offset in the text.
    pub at: usize,
    /// It as the text writes it, `${NAME:-fallback}`.
    pub written: &'a str,
    pub name: &'a str,
    pub fallback: Option<&'a str>,
}

/// Each variable of `text`, a value, in order; a fallback's own are in its [`Var::fallback`].
pub fn vars(text: &str) -> Vec<Var<'_>> {
    scan(text, false)
}

/// Each variable the project file's `text` writes on one line, in order. Before YAML has read where
/// its values end, a fallback that ran past its line could take in the keys after it, so one that
/// does is text there.
pub fn file_vars(text: &str) -> Vec<Var<'_>> {
    scan(text, true)
}

fn scan(text: &str, one_line: bool) -> Vec<Var<'_>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(n) = text[at..].find("${") {
        let start = at + n;
        let after = &text[start + 2..];
        let name_len = if after.starts_with(|c: char| c.is_ascii_digit()) { 0 } else { after.find(|c: char| !(c == '_' || c.is_ascii_alphanumeric())).unwrap_or(after.len()) };
        let (name, tail) = after.split_at(name_len);
        let closed = if name.is_empty() {
            None
        } else if tail.starts_with('}') {
            Some((None, start + 2 + name_len + 1))
        } else {
            tail.strip_prefix(":-").and_then(|body| fallback_end(body, one_line).map(|close| (Some(&body[..close]), start + 2 + name_len + 2 + close + 1)))
        };
        match closed {
            Some((fallback, end)) => {
                found.push(Var { at: start, written: &text[start..end], name, fallback });
                at = end;
            }
            None => at = start + 2,
        }
    }
    found
}

/// Where the `}` that closes a `${NAME:-` falls in what follows it, past any `${…}` inside, and
/// where `one_line`, before the line ends at any character YAML ends a line at.
fn fallback_end(body: &str, one_line: bool) -> Option<usize> {
    let mut depth = 1;
    let mut opened = false;
    for (at, c) in body.char_indices() {
        match c {
            '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}' if one_line => return None,
            '{' if opened => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
        opened = c == '$';
    }
    None
}

/// A text with each variable replaced by its value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Substituted {
    /// The text, a variable that needs one nothing sets kept as written.
    pub text: String,
    /// Each variable whose value the text took, in order.
    pub read: Vec<String>,
    /// Each variable the text needs that nothing sets, in order.
    pub unset: Vec<String>,
}

/// `text` with each variable replaced by its value, which `get` gives where something sets it.
pub fn substitute(text: &str, get: &dyn Fn(&str) -> Option<String>) -> Substituted {
    let mut out = Substituted::default();
    let mut from = 0;
    for var in vars(text) {
        out.text.push_str(&text[from..var.at]);
        match value(&var, get) {
            Ok((value, read)) => {
                out.text.push_str(&value);
                out.read.extend(read);
            }
            Err(unset) => {
                out.text.push_str(var.written);
                out.unset.extend(unset);
            }
        }
        from = var.at + var.written.len();
    }
    out.text.push_str(&text[from..]);
    out
}

/// A variable's value and the variables it was read from, or the variables it needs that nothing
/// sets.
pub fn value(var: &Var, get: &dyn Fn(&str) -> Option<String>) -> Result<(String, Vec<String>), Vec<String>> {
    match (get(var.name), var.fallback) {
        (Some(value), None) => Ok((value, vec![var.name.to_string()])),
        (Some(value), Some(_)) if !value.is_empty() => Ok((value, vec![var.name.to_string()])),
        (None, None) => Err(vec![var.name.to_string()]),
        (_, Some(fallback)) => {
            let read = substitute(fallback, get);
            if read.unset.is_empty() {
                Ok((read.text, read.read))
            } else {
                Err(read.unset)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn substitutes_as_variable_cases_says() {
        // The type check's `interpolate` is held to the same cases (tests/project.test.ts).
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("variable-cases.json")).unwrap();
        for case in &cases {
            let name = case["case"].as_str().unwrap();
            let vars: HashMap<String, String> = serde_json::from_value(case["vars"].clone()).unwrap();
            let got = substitute(case["text"].as_str().unwrap(), &|n| vars.get(n).cloned());
            let strings = |key: &str| case[key].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect::<Vec<_>>();
            assert_eq!(got, Substituted { text: case["value"].as_str().unwrap().to_string(), read: strings("read"), unset: strings("unset") }, "{name}");
        }
    }

    #[test]
    fn finds_each_variable_where_the_text_writes_it() {
        let text = "a${X}b${Y:-${Z}}c${1}${";
        let found = vars(text);
        assert_eq!(found.iter().map(|v| (v.at, v.written, v.name, v.fallback)).collect::<Vec<_>>(), [(1, "${X}", "X", None), (6, "${Y:-${Z}}", "Y", Some("${Z}"))]);
        // In the file's text a fallback ends on its own line, or is text, and the scan goes on after its `${`.
        let text = "${M:-a\nb: ${N}} ${O:-c\r\nd} ${P:-e\u{85}f} ${Q:-g\u{2028}h} ${R:-i\u{2029}j}";
        assert_eq!(file_vars(text).iter().map(|v| v.written).collect::<Vec<_>>(), ["${N}"]);
        assert_eq!(vars(text).iter().map(|v| v.written).collect::<Vec<_>>(), ["${M:-a\nb: ${N}}", "${O:-c\r\nd}", "${P:-e\u{85}f}", "${Q:-g\u{2028}h}", "${R:-i\u{2029}j}"]);
    }
}
