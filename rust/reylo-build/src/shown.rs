//! The `Query` struct, and what `.run()` returns, then `Row` and the enums and structs it names, as
//! `#[reylo::sql]` writes them, with the derives, the `run` method and the full paths the
//! expansion writes left out, as a reader writes them. The docs' inference cards (the `docs`
//! example) and the docs site's /play (its WebAssembly component, engine/wasip2) both print them
//! here.

use crate::{Dates, Decimals, Dialect, Driver, Options};
use proc_macro2::Span;
use quote::ToTokens;
use serde_json::Value;

/// Base sqlx options. The docs and playground also enable jiff, as in the install example.
pub const OPTIONS: Options = Options { dates: Some(Dates::Chrono), uuid: true, decimals: Some(Decimals::RustDecimal), pgvector: false, networks: None, mac_address: false, bit_vec: false, sqlx_0_8: false, driver: Driver::Sqlx };

/// A statement's parameters, `Query { id: i32 }`, and what `.run()` returns, each followed by the
/// items it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub params: String,
    pub returns: String,
}

/// The Rust types of a statement of `dialect`, from its analysis (the engine's `Analysis`, as JSON),
/// or the message the attribute fails with.
pub fn shown(dialect: reylo_engine_core::dialect::Dialect, analysis: &Value) -> Result<Shown, String> {
    let dialect = Dialect::of_engine(dialect);
    let options = Options { driver: Driver::of(dialect).unwrap_or_default(), ..OPTIONS };
    let features = crate::Features { jiff: true, ..options.into() };
    let tokens = features.module(dialect, analysis, Span::call_site(), &crate::Overrides::default(), false).map_err(|e| e.to_string())?.tokens;
    let file = syn::parse2(tokens).map_err(|e| format!("the generated items do not parse: {e}"))?;
    let (params, returns) = split(file)?;
    Ok(Shown { params, returns })
}

/// The `Query` struct, and what `run` returns followed by the items it names.
fn split(file: syn::File) -> Result<(String, String), String> {
    let mut params = None;
    let mut out = None;
    let mut named: Vec<syn::Item> = Vec::new();
    for item in file.items {
        match item {
            syn::Item::Struct(mut s) => {
                s.attrs.clear();
                for field in s.fields.iter_mut() {
                    field.attrs.clear();
                }
                if s.ident == "Params" {
                    s.ident = syn::Ident::new("Query", s.ident.span());
                    params = Some(s);
                } else {
                    named.push(syn::Item::Struct(s));
                }
            }
            syn::Item::Enum(mut e) => {
                e.attrs.clear();
                named.push(syn::Item::Enum(e));
            }
            syn::Item::Impl(i) if i.trait_.is_none() && i.self_ty.to_token_stream().to_string().starts_with("Params") => {
                for item in i.items {
                    if let syn::ImplItem::Fn(f) = item {
                        if let syn::ReturnType::Type(_, ty) = f.sig.output {
                            // `::reylo::sqlx::Result<T>`: T.
                            if let syn::Type::Path(p) = *ty {
                                if let Some(syn::PathArguments::AngleBracketed(a)) = p.path.segments.last().map(|s| s.arguments.clone()) {
                                    if let Some(syn::GenericArgument::Type(t)) = a.args.first() {
                                        out = Some(t.clone());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let params = params.ok_or("the generated items hold no `Params` struct")?;
    let out = out.ok_or("the generated items hold no `run` method")?;
    let alias: syn::Item = syn::parse_quote!(type Returns = #out;);
    let returns = unparse(vec![alias]).trim().trim_start_matches("type Returns = ").trim_end_matches(';').to_string();
    // Each item the parameters or the row names goes under that side, in the order the attribute
    // writes them, the row first under what `run` returns.
    let mentions = |text: &str, item: &syn::Item| {
        let name = match item {
            syn::Item::Struct(s) => s.ident.to_string(),
            syn::Item::Enum(e) => e.ident.to_string(),
            _ => return false,
        };
        text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == name)
    };
    // `Query { id: i32 }`, the fields as the struct's literal names them; a unit `Query` as it is declared.
    let params_text = if params.fields.is_empty() { unparse(vec![syn::Item::Struct(params.clone())]) } else { format!("Query {}", record(&params)) };
    let row = named.iter().position(|item| matches!(item, syn::Item::Struct(s) if s.ident == "Row")).map(|i| named.remove(i));
    let mut taken = vec![false; named.len()];
    let mut side = |seed: String| {
        let mut text = seed.clone();
        let mut parts = vec![seed];
        // Items named by items already shown, as a JSON struct inside another.
        loop {
            let next = named.iter().enumerate().find(|(i, item)| !taken[*i] && mentions(&text, item));
            let Some((i, item)) = next else { break };
            taken[i] = true;
            let shown = unparse(vec![item.clone()]).trim_end().to_string();
            text.push_str(&shown);
            parts.push(shown);
        }
        parts.join("\n\n")
    };
    let params_side = side(params_text.trim_end().to_string());
    // The row written in place, as sqlx's docs write the record `query!` returns, `{ country: String,
    // count: i64 }`: its fields with no `pub`, then the items they name.
    let returns_side = match row {
        Some(syn::Item::Struct(row)) => {
            side(replace_word(&returns, "Row", &record(&row)))
        }
        _ => returns,
    };
    Ok((params_side, returns_side))
}

/// `text` with `word` replaced where it stands alone, not inside another name.
fn replace_word(text: &str, word: &str, with: &str) -> String {
    let ident = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(word) {
        let before = out.chars().last().or_else(|| rest[..at].chars().last());
        let before = if at > 0 { rest[..at].chars().last() } else { before };
        let after = rest[at + word.len()..].chars().next();
        out.push_str(&rest[..at]);
        out.push_str(if ident(before) || ident(after) { word } else { with });
        rest = &rest[at + word.len()..];
    }
    out + rest
}

/// A row's fields as a record: on one line where it is short, else one field a line.
fn record(row: &syn::ItemStruct) -> String {
    let fields: Vec<String> = row
        .fields
        .iter()
        .map(|f| {
            let ty = &f.ty;
            let alias: syn::Item = syn::parse_quote!(type T = #ty;);
            let ty = unparse(vec![alias]).trim().trim_start_matches("type T = ").trim_end_matches(';').to_string();
            format!("{}: {ty}", f.ident.as_ref().map(ToString::to_string).unwrap_or_default())
        })
        .collect();
    let line = format!("{{ {} }}", fields.join(", "));
    if line.len() <= 48 && !line.contains('\n') {
        line
    } else {
        let body: Vec<String> = fields.iter().map(|f| format!("    {},", f.replace('\n', "\n    "))).collect();
        format!("{{\n{}\n}}", body.join("\n"))
    }
}

/// Items as Rust source, each path as a reader writes it.
fn unparse(items: Vec<syn::Item>) -> String {
    let text = shorten(prettyplease::unparse(&syn::File { shebang: None, attrs: Vec::new(), items }));
    // Printed again, so that a line is broken where the short paths make it too long, not where the
    // full ones did: `Option<chrono::DateTime<chrono::Utc>>` stays on one line.
    syn::parse_file(&text).map_or(text, |file| prettyplease::unparse(&file))
}

/// The expansion's full paths as a reader writes them.
fn shorten(text: String) -> String {
    [
        ("::reylo::clickhouse::types::Int256", "clickhouse::types::Int256"),
        ("::reylo::clickhouse::types::UInt256", "clickhouse::types::UInt256"),
        // Each driver names the same crates' types.
        ("::reylo::tokio_postgres::types::", "::reylo::sqlx::types::"),
        ("::reylo::tiberius::types::", "::reylo::sqlx::types::"),
        ("::reylo::clickhouse::types::", "::reylo::sqlx::types::"),
        ("::core::option::", ""),
        ("::std::vec::", ""),
        ("::std::string::", ""),
        ("::reylo::sqlx::types::chrono::", "chrono::"),
        ("::reylo::__private::jiff::", "jiff::"),
        ("::reylo::sqlx::types::Decimal", "rust_decimal::Decimal"),
        ("::reylo::sqlx::types::BigDecimal", "bigdecimal::BigDecimal"),
        ("::reylo::sqlx::types::Uuid", "uuid::Uuid"),
        ("::reylo::sqlx::types::Json", "Json"),
        ("::reylo::serde_json::", "serde_json::"),
        ("::reylo::sqlx::", "sqlx::"),
    ]
    .iter()
    .fold(text, |text, (from, to)| text.replace(from, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_breaks_where_the_short_paths_make_it_too_long() {
        let item: syn::Item = syn::parse_quote!(type T = ::core::option::Option<::reylo::sqlx::types::chrono::DateTime<::reylo::sqlx::types::chrono::Utc>>;);
        assert_eq!(unparse(vec![item]), "type T = Option<chrono::DateTime<chrono::Utc>>;\n");
    }

    #[test]
    fn a_type_is_its_crates_on_every_driver() {
        let item: syn::Item = syn::parse_quote!(type T = (::reylo::tiberius::types::Decimal, ::reylo::clickhouse::types::Uuid, ::reylo::clickhouse::types::UInt256, ::reylo::tokio_postgres::types::BigDecimal););
        assert_eq!(shorten(prettyplease::unparse(&syn::File { shebang: None, attrs: Vec::new(), items: vec![item] })).split_whitespace().collect::<String>(), "typeT=(rust_decimal::Decimal,uuid::Uuid,clickhouse::types::UInt256,bigdecimal::BigDecimal,);");
    }

    #[test]
    fn structured_parameters_show_their_row_struct_under_query() {
        let analysis = serde_json::json!({
            "columns": [{ "name": "id", "type": { "kind": "integer", "bits": 64, "label": "int8" }, "nullable": false }],
            "cardinality": "many",
            "params": [{
                "name": "events",
                "type": {
                    "kind": "array",
                    "element": {
                        "type": {
                            "kind": "struct",
                            "fields": [
                                { "name": "id", "type": { "kind": "integer", "bits": 64, "label": "int8" } },
                                { "name": "at", "type": { "kind": "instant", "label": "timestamptz" } },
                                { "name": "status", "type": { "kind": "string", "label": "text" }, "optional": true }
                            ]
                        }
                    }
                }
            }],
            "rewritten": { "sql": "select 1", "order": ["events"] }
        });
        let got = shown(reylo_engine_core::dialect::Dialect::Postgres, &analysis).unwrap();
        assert!(got.params.starts_with("Query { events: Vec<Event> }"), "{}", got.params);
        assert!(got.params.contains("pub struct Event"), "{}", got.params);
        assert!(got.params.contains("pub at: jiff::Timestamp"), "{}", got.params);
        assert!(got.params.contains("pub status: Option<String>"), "{}", got.params);
        assert!(!got.params.contains("serde"), "{}", got.params);
    }

    #[test]
    fn ranges_timetz_and_composites_show_clean_rust_types() {
        let analysis = serde_json::json!({
            "columns": [
                { "name": "span", "type": { "kind": "range", "label": "int4range", "subtype": { "kind": "integer", "bits": 32, "label": "int4" } }, "nullable": false },
                { "name": "at", "type": { "kind": "time", "offset": true, "label": "timetz" }, "nullable": false },
                {
                    "name": "buyer",
                    "type": {
                        "kind": "struct",
                        "label": "public.users",
                        "fields": [
                            { "name": "id", "type": { "kind": "integer", "bits": 32, "label": "int4" } },
                            { "name": "name", "type": { "kind": "string", "label": "text" } }
                        ]
                    },
                    "nullable": false
                }
            ],
            "cardinality": "one",
            "params": [],
            "rewritten": { "sql": "select 1", "order": [] }
        });
        let got = shown(reylo_engine_core::dialect::Dialect::Postgres, &analysis).unwrap();
        assert!(got.returns.contains("span: sqlx::postgres::types::PgRange<i32>"), "{}", got.returns);
        assert!(got.returns.contains("at: sqlx::postgres::types::PgTimeTz<jiff::civil::Time, jiff::tz::Offset>"), "{}", got.returns);
        assert!(got.returns.contains("buyer: Users"), "{}", got.returns);
        assert!(got.returns.contains("pub struct Users"), "{}", got.returns);
        assert!(!got.returns.contains("__Reylo"), "{}", got.returns);
    }
}
