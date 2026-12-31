//! A JSON parameter, and a JSON member of a row, held to the JSON Schema its statement writes before it is sent.
use serde_json::json;
use sqlx::types::Json as J;

#[reylo::sql(r#"select :p::jsonb('{"type":"integer","minimum":1}')::text as p"#)]
mod least {}
#[reylo::sql(r#"select :p::jsonb('{"type":"string","pattern":"^a","maxLength":3}')::text as p"#)]
mod pattern {}
#[reylo::sql(r#"select :p::jsonb('{"type":"string","enum":["draft","live"]}')::text as p"#)]
mod listed {}
#[reylo::sql(r#"select :p::jsonb('{"type":"object","properties":{"n":{"type":"number"},"tags":{"type":"array","items":{"type":"string"},"minItems":1}},"required":["n","tags"]}')::text as p"#)]
mod nested {}
#[reylo::sql(r#"select :p::jsonb('{"type":"number"}')::text as p"#)]
mod number {}
#[reylo::sql(r#"select r.m::text as p, r.x::text as x from :rows::rows(m jsonb('{"type":"object","properties":{"n":{"type":"number","minimum":1},"k":{"type":"string","default":"a"}},"required":["n"]}') not null, x jsonb('{"type":"number"}')) as r"#)]
mod members {}
#[reylo::sql(r#"select r.m::text as p from :input::row(m jsonb('{"type":"integer","minimum":1}') not null) as r"#)]
mod one {}
#[reylo::sql(r#"select :p::jsonb('{"type":"object","properties":{"role":{"type":"string","default":"member"}}}')::text as p"#)]
mod defaults {}
#[reylo::sql(r#"select :p::nullable(jsonb('{"type":"integer","minimum":1}'))::text as p"#)]
mod nullable {}
#[reylo::sql(r#"select :p::jsonb('{"type":"object","properties":{"n":{"type":"integer"}},"required":["n"]}')::text as p"#)]
mod owned {
    pub struct Params { pub p: serde_json::Value }
}
#[reylo::sql(r#"select r.m::text as p from :rows::rows(m jsonb('{"type":"object","properties":{"n":{"type":"number"},"k":{"type":"string","default":"a"}},"required":["n"]}') not null, id int not null) as r"#)]
mod owned_rows {
    pub struct Params { pub rows: Vec<serde_json::Value> }
}

#[reylo::sql(r#"select :p::jsonb('{"type":["number","null"],"minimum":0}')::text as p"#)]
mod maybe {}
#[reylo::sql(r#"select :p::jsonb('{"type":"null"}')::text as p"#)]
mod nothing {}
#[reylo::sql(r#"select :p::jsonb('{"type":"object","properties":{"n":{"type":"integer"}}}')::text as p"#)]
mod open {}
// Keys that may be left out: one that may be null too, one that may not, and one of any JSON.
#[reylo::sql(r#"select :p::jsonb('{"type":"object","properties":{"bio":{"type":["string","null"]},"name":{"type":"string"},"any":{}},"additionalProperties":false}')::text as p"#)]
mod edit {}
#[reylo::sql("select case when :noted::bool then jsonb_build_object('id', u.id, 'note', u.nickname) else jsonb_build_object('id', u.id) end as p from users u where u.id = :id")]
mod noted {}
#[reylo::sql(r#"select r.m::text as p from :rows::rows(m jsonb('{"type":"array","items":{"type":"number"}}') not null) as r"#)]
mod lists {}
#[reylo::sql("select :p::jsonb::text as p")]
mod any {
    pub struct Params { pub p: Vec<f64> }
}

/// Runs a query, which gives back the text `$want`, or is refused with a reason that holds it.
macro_rules! holds {
    ($query:expr, $pool:expr, $text:expr, $want:expr) => {{
        let got = $query.run($pool).await.map($text).unwrap_or_else(|e| e.to_string());
        assert!(got == $want || got.contains($want), "{got}");
    }};
}

pub async fn held(pool: &sqlx::PgPool) {
    holds!(least::Query { p: J(0) }, pool, |r| r.p, "the parameter p must be at least 1");
    holds!(least::Query { p: J(1234) }, pool, |r| r.p, "1234");
    holds!(pattern::Query { p: J("bb".into()) }, pool, |r| r.p, "the parameter p must match the pattern ^a");
    holds!(pattern::Query { p: J("abcd".into()) }, pool, |r| r.p, "the parameter p must be at most 3 characters long");
    holds!(listed::Query { p: J("gone".into()) }, pool, |r| r.p, r#"the parameter p must be one of "draft", "live""#);
    holds!(number::Query { p: J(f64::NAN) }, pool, |r| r.p, "JSON has no number for NaN");
    holds!(number::Query { p: J(1.5) }, pool, |r| r.p, "1.5");
    let p = |n, tags: &[&str]| J(nested::P { n, tags: tags.iter().map(|t| t.to_string()).collect(), additional_properties: Default::default() });
    holds!(nested::Query { p: p(f64::NAN, &["a"]) }, pool, |r| r.p, "NaN");
    holds!(nested::Query { p: p(1.0, &[]) }, pool, |r| r.p, "at /tags must have at least 1 items");
    let row = |n, x| members::RowInput { m: members::M { n, k: None, additional_properties: Default::default() }, x };
    let text = |r: Vec<members::Row>| format!("{} {:?}", r[0].p, r[0].x);
    holds!(members::Query { rows: vec![row(1.0, None), row(0.5, None)] }, pool, text, "m of row 2 at /n must be at least 1");
    holds!(members::Query { rows: vec![row(1.0, None)] }, pool, text, r#"{"k": "a", "n": 1.0} None"#);
    holds!(members::Query { rows: vec![row(1.0, Some(f64::NAN))] }, pool, text, "JSON has no number for NaN");
    holds!(one::Query { input: one::Input { m: 0 } }, pool, |r| r.unwrap().p, "m must be at least 1");
    holds!(defaults::Query { p: J(defaults::P { role: None, additional_properties: Default::default() }) }, pool, |r| r.p, r#"{"role": "member"}"#);
    holds!(nullable::Query { p: Some(J(0)) }, pool, |r| r.p.unwrap_or_default(), "must be at least 1");
    holds!(nullable::Query { p: None }, pool, |r| r.p.unwrap_or("NULL".into()), "NULL");
    holds!(owned::Query { p: json!({ "n": "x" }) }, pool, |r| r.p, "at /n must be integer, got a string");
    holds!(owned::Query { p: json!({ "n": 2 }) }, pool, |r| r.p, r#"{"n": 2}"#);
    let own = |row| owned_rows::Query { rows: vec![row] };
    let text = |r: Vec<owned_rows::Row>| r[0].p.clone();
    holds!(own(json!({ "id": 1, "m": { "n": 1 } })), pool, text, r#"{"k": "a", "n": 1}"#);
    holds!(own(json!({ "id": 1, "m": { "n": "x" } })), pool, text, "m of row 1 at /n must be number, got a string");
    holds!(own(json!({ "id": 1 })), pool, text, "row 1 has no m, which is declared `not null`");
    holds!(own(json!({ "id": 1, "m": { "n": 1 }, "k": 1 })), pool, text, r#"row 1 has "k", which the column list doesn't name"#);
    // A key left out isn't a null.
    let edit = |bio: Option<Option<&str>>, name: Option<&str>, any| J(edit::P { bio: bio.map(|b| b.map(Into::into)), name: name.map(Into::into), any });
    holds!(edit::Query { p: edit(None, None, None) }, pool, |r| r.p, "{}");
    holds!(edit::Query { p: edit(Some(None), None, Some(json!(null))) }, pool, |r| r.p, r#"{"any": null, "bio": null}"#);
    holds!(edit::Query { p: edit(Some(Some("x")), Some("y"), Some(json!(1))) }, pool, |r| r.p, r#"{"any": 1, "bio": "x", "name": "y"}"#);
    for (text, bio) in [("{}", None), (r#"{"any":null,"bio":null}"#, Some(None)), (r#"{"any":1,"bio":"x"}"#, Some(Some("x")))] {
        let read: edit::P = serde_json::from_str(text).unwrap();
        assert_eq!(read.bio.as_ref().map(|b| b.as_deref()), bio);
        assert_eq!(serde_json::to_value(&read).unwrap(), serde_json::from_str::<serde_json::Value>(text).unwrap());
    }
    assert!(serde_json::from_str::<edit::P>(r#"{"name":null}"#).is_err());
    for (noted, id, want) in [(true, 1, json!({ "id": 1, "note": "countess" })), (true, 2, json!({ "id": 2, "note": null })), (false, 2, json!({ "id": 2 }))] {
        let read = noted::Query { noted, id }.run(pool).await.unwrap().unwrap().p.0;
        let known: &Option<Option<String>> = &read.note;
        assert_eq!((known.is_some(), serde_json::to_value(&read).unwrap()), (noted, want));
    }
    // What a type holds by itself, and what it doesn't.
    holds!(maybe::Query { p: J(Some(f64::NAN)) }, pool, |r| r.p, "JSON has no number for NaN");
    holds!(maybe::Query { p: J(None) }, pool, |r| r.p, "null");
    holds!(nothing::Query { p: json!("x") }, pool, |r| r.p, "must be null, got a string");
    holds!(any::Query { p: vec![1.0, f64::INFINITY] }, pool, |r| r.p, "JSON has no number for inf");
    holds!(lists::Query { rows: vec![lists::RowInput { m: vec![1.0, f64::NAN] }] }, pool, |r| r[0].p.clone(), "JSON has no number for NaN");
    let more = |key: &str| J(open::P { n: None, additional_properties: [(key.to_string(), json!("x"))].into_iter().collect() });
    holds!(open::Query { p: more("m") }, pool, |r| r.p, r#"{"m": "x"}"#);
    holds!(open::Query { p: more("n") }, pool, |r| r.p, "\"n\" has a field of its own");
}
