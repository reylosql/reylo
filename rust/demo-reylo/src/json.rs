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
    holds!(members::Query { rows: vec![row(1.0, Some(f64::NAN))] }, pool, text, "the member x holds JSON's null");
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
}
