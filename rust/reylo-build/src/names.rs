//! The Rust names of what a query module writes: an enum's variants, from the values the database
//! stores, and a type's name, from the database type or the column it is written for.
//!
//! A variant is its value in PascalCase, `_`, `-` and spaces separating the words (`send_email` and
//! `send-email` are each `SendEmail`). A value that is no Rust name that way (`1st`, `a/b`, `Self`),
//! or that would share its name with another value of the enum, is spelled out after a leading `_`:
//! each ASCII letter and digit as it is, every other character as `_`, its code point in hex and `_`
//! again (`send_email` and `send-email`, together, are `_send_5f_email` and `_send_2d_email`). A
//! PascalCase name never starts with `_` and the spelling-out can be read back, so no two values
//! of an enum ever share a name, and each value's name depends on the values alone, never on their
//! order: a value added before another cannot take that one's name.

use proc_macro2::TokenStream;
use quote::quote;
use std::collections::HashMap;

/// A comment the statement or the database holds, as the item's doc comment, a `///` to a line. `cargo test`
/// runs the Markdown code in one as Rust, so a comment that may hold some, which takes four spaces in a row, a
/// tab or a fence, is left out while it looks for tests.
pub fn docs(comment: Option<&str>) -> TokenStream {
    // A character that turns the text's direction is an error in Rust's source.
    let turns = |c: char| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let text = comment.unwrap_or_default().replace("\r\n", "\n").replace('\r', "\n").replace(turns, "");
    if text.trim().is_empty() {
        return TokenStream::new();
    }
    let lines = text.trim_matches('\n').trim_end().split('\n').map(|line| if line.trim().is_empty() { String::new() } else { format!(" {}", line.trim_end()) });
    if ["    ", "\t", "```", "~~~"].iter().any(|code| text.contains(code)) {
        quote!(#[cfg_attr(not(doctest), #(doc = #lines),*)])
    } else {
        quote!(#(#[doc = #lines])*)
    }
}

/// The variants of an enum whose values are `labels`, in the same order.
pub fn variants(labels: &[String]) -> Vec<String> {
    let candidates: Vec<Option<String>> = labels.iter().map(|l| pascal(l)).collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for c in candidates.iter().flatten() {
        *counts.entry(c.as_str()).or_default() += 1;
    }
    labels
        .iter()
        .zip(&candidates)
        .map(|(label, candidate)| match candidate {
            Some(c) if counts[c.as_str()] == 1 => c.clone(),
            _ => spelled_out(label),
        })
        .collect()
}

/// A type's name from a database name or a column's: its PascalCase, else its spelling-out.
pub fn type_name(name: &str) -> String {
    pascal(name).unwrap_or_else(|| spelled_out(name))
}

/// How many letters a plural drops where its ending alone doesn't tell: `movies` is `movie`, not
/// `movy`. The Go generator holds the same words (go/internal/gen/names.go).
const PLURALS: &[(&str, usize)] = &[
    ("movies", 1),
    ("cookies", 1),
    ("calories", 1),
    ("caches", 1),
    ("statuses", 2),
    ("aliases", 2),
    ("bonuses", 2),
    ("quizzes", 3),
    ("series", 0),
    ("species", 0),
    ("news", 0),
];

/// One element of a list's name, as the Go generator's `singular` has it: `users` is `user`,
/// `entries` is `entry`, `addresses` is `address`, `sizes` is `size`; names ending in `ss`, `us` or
/// `is` (`status`), short names (`ids`) and words that are their own plural (`series`) stay as
/// written.
pub fn singular(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let ends = |ending: &str| lower.ends_with(ending);
    let drop = if let Some((_, drop)) = PLURALS.iter().find(|(word, _)| ends(word)) {
        *drop
    } else if ends("ies") && lower.len() > 4 {
        return format!("{}y", &name[..name.len() - 3]);
    } else if ["sses", "xes", "ches", "shes", "zzes"].iter().any(|e| ends(e)) {
        2
    } else if ends("s") && !ends("ss") && !ends("us") && !ends("is") && lower.len() > 3 {
        1
    } else {
        0
    };
    name[..name.len() - drop].to_string()
}

/// Whether Rust's prelude gives every module a type or a trait of this name, which an item beside
/// the crate's own code would hide.
pub fn in_prelude(name: &str) -> bool {
    [
        "AsMut", "AsRef", "AsyncFn", "AsyncFnMut", "AsyncFnOnce", "Box", "Clone", "Copy", "Default", "DoubleEndedIterator", "Drop", "Eq", "ExactSizeIterator", "Extend", "Fn", "FnMut", "FnOnce", "From", "FromIterator", "Future",
        "Into", "IntoFuture", "IntoIterator", "Iterator", "Option", "Ord", "PartialEq", "PartialOrd", "Result", "Send", "Sized", "String", "Sync", "ToOwned", "ToString", "TryFrom", "TryInto", "Unpin", "Vec",
    ]
    .contains(&name)
}

/// `name` in PascalCase, where it is a Rust name that way: ASCII letters and digits in words that
/// `_`, `-` and spaces separate, starting with a letter, and not `Self`.
pub fn pascal(name: &str) -> Option<String> {
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ')) {
        return None;
    }
    let out: String = name.split(['_', '-', ' ']).filter(|w| !w.is_empty()).map(|w| w[..1].to_ascii_uppercase() + &w[1..]).collect();
    (out.starts_with(|c: char| c.is_ascii_alphabetic()) && out != "Self").then_some(out)
}

/// `_`, then each ASCII letter and digit of `name` as it is and every other character as `_`, its
/// code point in hex, and `_`; `__` for the empty name.
pub fn spelled_out(name: &str) -> String {
    if name.is_empty() {
        return "__".into();
    }
    let mut out = String::from("_");
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push_str(&format!("_{:x}_", c as u32));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[cfg(feature = "shown")]
    #[test]
    fn a_comment_is_a_doc_comment_and_no_example() {
        let printed = |comment: &str| {
            let docs = docs(Some(comment));
            prettyplease::unparse(&syn::parse_quote!(#docs struct S;))
        };
        assert_eq!(printed("One user, by id."), "/// One user, by id.\nstruct S;\n");
        assert_eq!(printed("A\r\n\rB */ */\n"), "/// A\n///\n/// B */ */\nstruct S;\n");
        assert_eq!(printed("Left\u{202E} to right"), "/// Left to right\nstruct S;\n");
        // What Markdown reads as code, wherever it stands, is no test.
        for code in ["As in:\n\n    a < b", "One of:\n\n\tactive", "- ```\n  a\n  ```", "-     draft", "~~~\na\n~~~"] {
            let printed = printed(code);
            assert!(printed.starts_with("#[cfg_attr(") && printed.contains("not(doctest)"), "{printed}");
        }
        assert_eq!(printed(" \n"), "struct S;\n");
        assert!(docs(None).is_empty());
    }

    #[test]
    fn a_value_is_its_pascal_case() {
        assert_eq!(variants(&labels(&["queued", "send_email", "resize-image", "in progress", "HTTP2"])), ["Queued", "SendEmail", "ResizeImage", "InProgress", "HTTP2"]);
    }

    #[test]
    fn a_value_that_is_no_name_is_spelled_out() {
        assert_eq!(variants(&labels(&["1st", "a/b", "Self", "", "é"])), ["_1st", "_a_2f_b", "_Self", "__", "__e9_"]);
    }

    #[test]
    fn values_that_share_a_name_are_each_spelled_out() {
        assert_eq!(variants(&labels(&["send_email", "send-email", "other"])), ["_send_5f_email", "_send_2d_email", "Other"]);
        assert_eq!(variants(&labels(&["admin", "Admin"])), ["_admin", "_Admin"]);
    }

    #[test]
    fn a_name_does_not_depend_on_the_order_of_the_values() {
        let forward = variants(&labels(&["send-email", "send_email", "x"]));
        let backward = variants(&labels(&["x", "send_email", "send-email"]));
        assert_eq!(forward[0], backward[2]);
        assert_eq!(forward[1], backward[1]);
        assert_eq!(forward[2], backward[0]);
    }

    #[test]
    fn singular_names_one_element_of_a_list() {
        // The Go generator's TestNames holds the same words.
        for (list, one) in [
            ("users", "user"), ("posts", "post"), ("entries", "entry"), ("addresses", "address"), ("boxes", "box"), ("batches", "batch"), ("rows", "row"), ("coupon_uses", "coupon_use"),
            ("warehouses", "warehouse"), ("statuses", "status"), ("job_statuses", "job_status"), ("aliases", "alias"), ("bonuses", "bonus"), ("quizzes", "quiz"), ("movies", "movie"),
            ("cookies", "cookie"), ("caches", "cache"), ("sizes", "size"), ("prizes", "prize"), ("buzzes", "buzz"), ("status", "status"), ("class", "class"), ("analysis", "analysis"),
            ("data", "data"), ("ids", "ids"), ("news", "news"), ("species", "species"), ("time_series", "time_series"), ("Movies", "Movie"), ("s", "s"), ("ies", "ies"), ("\u{e9}s", "\u{e9}s"),
        ] {
            assert_eq!(singular(list), one, "{list}");
        }
    }

    #[test]
    fn no_two_values_share_a_name() {
        // Every value of up to three characters from an alphabet of lookalikes, in one enum.
        let alphabet = ['a', 'A', '_', '-', ' ', '1', '.', 'S'];
        let mut values = vec![String::new()];
        for len in 1..=3 {
            let mut stack = vec![String::new()];
            for _ in 0..len {
                stack = stack.into_iter().flat_map(|s| alphabet.iter().map(move |c| format!("{s}{c}"))).collect();
            }
            values.extend(stack);
        }
        let names = variants(&values);
        let mut seen = std::collections::HashSet::new();
        for (value, name) in values.iter().zip(&names) {
            assert!(syn::parse_str::<syn::Ident>(name).is_ok(), "{value:?} is {name:?}, no Rust name");
            assert!(seen.insert(name.clone()), "{value:?} shares the name {name:?}");
        }
    }
}
