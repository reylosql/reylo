//! A query's items on tokio-postgres: which types it reads and binds (plain scalars, arrays, JSON and
//! enums), and the functions `.run()` and `.stream()` are made of. The fields' types are the ones
//! sqlx's queries have; only how a value is read and bound differs, which reylo's wrappers do
//! (`reylo::__private::tokio`), so no enum or struct needs an impl of its own.

use crate::types::{Leaf, Shape, Types};
use proc_macro2::{Ident, Literal, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use reylo_engine_core::types::{Kind, Type};

/// The name of the type `t` in `tokio_postgres::types::Type`, for the types queries on tokio-postgres
/// take, none for any other.
fn constant(t: &Type) -> Option<&'static str> {
    Some(match (t.label.as_deref(), &t.kind) {
        (Some("bool"), _) | (None, Kind::Boolean(_)) => "BOOL",
        (Some("int2"), _) => "INT2",
        (Some("int4"), _) => "INT4",
        (Some("int8"), _) => "INT8",
        (None, Kind::Integer(i)) => match i.bits {
            Some(16) => "INT2",
            Some(32) => "INT4",
            Some(64) => "INT8",
            _ => return None,
        },
        (Some("float4"), _) => "FLOAT4",
        (Some("float8"), _) => "FLOAT8",
        (Some("text"), _) | (None, Kind::String(_)) => "TEXT",
        (Some("varchar"), _) => "VARCHAR",
        (Some("bpchar"), _) => "BPCHAR",
        (Some("name"), _) => "NAME",
        (Some("bytea"), _) | (None, Kind::Bytes(_)) => "BYTEA",
        (Some("uuid"), _) => "UUID",
        (Some("json"), _) => "JSON",
        (Some("jsonb"), _) | (None, Kind::Json(_)) => "JSONB",
        _ => return None,
    })
}

impl Types {
    /// What a parameter of `t` is declared as on tokio-postgres: its own type, by an id every
    /// database shares, or for an enum type, whose id no other database has, what leaves the type to
    /// the server. None for a type no query on tokio-postgres reads or binds yet.
    pub(crate) fn tokio_type(&self, t: &Type) -> Option<TokenStream2> {
        let named = |name: &str| {
            let name = format_ident!("{name}");
            quote!(::reylo::__private::tokio::Type::#name)
        };
        let t = &*self.based(t);
        if self.is_postgres_enum(t) {
            return Some(named("UNKNOWN"));
        }
        match &t.kind {
            Kind::Array(a) if self.plain_array(t) => {
                let element = &*self.based(&a.element.ty);
                if self.is_postgres_enum(element) {
                    return Some(quote!(::reylo::__private::tokio::unknown_array()));
                }
                let name = match &element.kind {
                    Kind::Array(_) => None,
                    Kind::Enum(e) | Kind::Literal(e) => constant(&e.ty),
                    _ => constant(element),
                };
                name.map(|name| named(&format!("{name}_ARRAY")))
            }
            Kind::Array(_) => None,
            // A list of values, as a CHECK's: its values' own type.
            Kind::Enum(e) | Kind::Literal(e) => constant(&Type { label: e.ty.label.clone().or_else(|| t.label.clone()), ..(*e.ty).clone() }).map(named),
            _ => constant(t).map(named),
        }
    }

    /// The error for a type no query on tokio-postgres reads or binds yet.
    pub(crate) fn no_tokio(&self, t: &Type, label: &str) -> syn::Error {
        let what = t.label.clone().unwrap_or_else(|| t.short());
        let name = label.strip_prefix(':').unwrap_or(label);
        syn::Error::new(self.span(), format!("{label} is {what}, which Reylo doesn't run on tokio-postgres yet: cast it in the statement, as `{name}::text`, or run the query on sqlx"))
    }
}

impl Shape {
    /// The type the driver decodes a column of this shape into, and `v`, a value of it, as the
    /// field's own.
    pub(crate) fn tokio_read(&self, v: TokenStream2) -> (TokenStream2, TokenStream2) {
        match self {
            Shape::Leaf { ty, enumeration: Some(_), .. } => (quote!(::reylo::__private::tokio::Label<#ty>), quote!(#v.0)),
            Shape::Leaf { ty, .. } => (ty.clone(), v),
            Shape::Option(s) => {
                let (ty, inner) = s.tokio_read(quote!(v));
                let same = inner.to_string() == "v";
                (quote!(::core::option::Option<#ty>), if same { v } else { quote!(#v.map(|v| #inner)) })
            }
            Shape::Vec(s) => {
                let (ty, inner) = s.tokio_read(quote!(v));
                let same = inner.to_string() == "v";
                (quote!(::reylo::__private::tokio::Array<#ty>), if same { quote!(#v.0) } else { quote!(#v.0.into_iter().map(|v| #inner).collect::<::std::vec::Vec<_>>()) })
            }
        }
    }

    /// The value the driver binds for the field `v` refers to, or none where it is that field itself.
    pub(crate) fn tokio_bound(&self, v: TokenStream2) -> Option<TokenStream2> {
        let label = self.enumeration().is_some();
        if !label && !matches!(self.innermost().1, Leaf::Json(Some(_))) {
            return None;
        }
        Some(self.encode_leaves(v, &|_, _, v| if label { quote!(::reylo::__private::tokio::Label(*#v)) } else { quote!(::reylo::__private::tokio::JsonArg(&(#v).0)) }))
    }
}

/// A parameter as a query on tokio-postgres binds it: the field itself or a value made from it, and
/// the type it is declared as.
pub(crate) struct Bound {
    pub value: Option<TokenStream2>,
    pub declared: TokenStream2,
}

/// One statement's items on tokio-postgres.
pub(crate) struct Items {
    /// `let` a value for each parameter that needs one, and `args`, the parameters in order.
    args: TokenStream2,
    /// The row's decoder, and the body of `.run()` over `db`.
    pub decode: TokenStream2,
    pub run: TokenStream2,
    many: bool,
}

/// The items, from each column's `let` (`reads`), the row's fields (`values`), and each placeholder's
/// field and how it is bound (`order`).
pub(crate) fn items(cardinality: Option<&str>, reads: &[TokenStream2], values: &[TokenStream2], order: &[(Ident, Bound)]) -> Items {
    let mut lets = Vec::new();
    let mut args = Vec::new();
    for (i, (field, bound)) in order.iter().enumerate() {
        let declared = &bound.declared;
        let value = match &bound.value {
            None => quote!(&self.#field),
            Some(value) => {
                let local = format_ident!("__arg_{}", Literal::usize_unsuffixed(i).to_string());
                lets.push(quote!(let #local = #value;));
                quote!(&#local)
            }
        };
        args.push(quote!((#value as &(dyn ::reylo::tokio_postgres::types::ToSql + ::core::marker::Sync), #declared)));
    }
    let args = quote!(#(#lets)* let args: ::std::vec::Vec<::reylo::__private::tokio::Arg<'_>> = ::std::vec![#(#args),*];);
    if reads.is_empty() {
        return Items { run: quote!(#args ::reylo::__private::tokio::affected(db, SQL, args).await), args, decode: quote!(), many: false };
    }
    let decode = quote! {
        #[allow(clippy::useless_conversion)]
        fn __reylo_decode_tokio(row: &::reylo::__private::tokio::Row) -> ::core::result::Result<Row, ::reylo::Error> {
            #(#reads)*
            ::core::result::Result::Ok(Row { #(#values,)* })
        }
    };
    let (run, many) = match cardinality {
        Some("one") => (quote!(__reylo_decode_tokio(&::reylo::__private::tokio::exactly_one(db, SQL, args).await?)), false),
        Some("at_most_one") => (quote!(::reylo::__private::tokio::at_most_one(db, SQL, args).await?.as_ref().map(__reylo_decode_tokio).transpose()), false),
        _ => (quote!(::reylo::__private::tokio::many(db, SQL, args, __reylo_decode_tokio).await), true),
    };
    Items { run: quote!(#args #run), args, decode, many }
}

impl Items {
    /// `.run()` and `.stream()`.
    pub(crate) fn methods(&self, out: &TokenStream2, expression: bool, borrows: bool) -> TokenStream2 {
        let (run, args) = (&self.run, &self.args);
        let receiver = if expression { quote!(self) } else { quote!(&self) };
        let stream = self.many.then(|| {
            let receiver = if expression { quote!(self) } else { quote!(&'e self) };
            let outlives = borrows.then(|| quote!('a: 'e,));
            quote! {
                /// Runs the statement and hands its rows on one at a time, as they arrive.
                #[allow(dead_code)]
                pub fn stream<'e, C>(#receiver, db: &'e C) -> ::reylo::__private::tokio::BoxStream<'e, ::core::result::Result<Row, ::reylo::Error>>
                where
                    #outlives
                    C: ::reylo::Connection,
                {
                    ::reylo::__private::tokio::stream(async move { #args ::reylo::Connection::rows(db, SQL, args).await }, __reylo_decode_tokio)
                }
            }
        });
        quote! {
            /// Runs the statement on a `tokio_postgres::Client` or `Transaction`, sent whole the first
            /// time the future is polled.
            pub async fn run<C>(#receiver, db: &C) -> ::core::result::Result<#out, ::reylo::Error>
            where
                C: ::reylo::Connection,
            {
                #run
            }
            #stream
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Dialect, Driver, Options};
    use proc_macro2::Span;
    use serde_json::{json, Value};

    fn module(dialect: Dialect, column: Value, param: Value) -> syn::Result<String> {
        let analysis = json!({ "columns": [{ "name": "c", "type": column, "nullable": true }], "cardinality": "at_most_one", "params": [{ "name": "p", "type": param }], "rewritten": { "sql": "select 1", "order": ["p"] } });
        let options = Options { driver: Driver::TokioPostgres, uuid: true, ..Options::default() };
        crate::items(dialect, options, &analysis, Span::call_site()).map(|t| t.to_string().replace(' ', ""))
    }

    fn text() -> Value {
        json!({ "kind": "string", "label": "text" })
    }

    /// Each parameter is declared as its own type, and one whose id no other database has is left to
    /// the server, so that nothing is looked up before the query is sent.
    #[test]
    fn a_parameter_is_declared_without_asking_the_database() {
        let mood = json!({ "kind": "enum", "label": "public.mood", "type": text(), "values": [{ "value": "ok" }, { "value": "sad" }] });
        let status = json!({ "kind": "enum", "type": text(), "values": [{ "value": "draft" }, { "value": "live" }] });
        let array = |label: &str, element: &Value| json!({ "kind": "array", "label": label, "element": { "type": element } });
        for (param, declared) in [
            (json!({ "kind": "integer", "bits": 32, "label": "int4" }), "(&self.pas&(dyn::reylo::tokio_postgres::types::ToSql+::core::marker::Sync),::reylo::__private::tokio::Type::INT4)"),
            (json!({ "kind": "string", "label": "varchar" }), "::reylo::__private::tokio::Type::VARCHAR)"),
            (array("_text", &text()), "::reylo::__private::tokio::Type::TEXT_ARRAY)"),
            (mood.clone(), "let__arg_0=::reylo::__private::tokio::Label(*&self.p);"),
            (mood.clone(), "::reylo::__private::tokio::Type::UNKNOWN)"),
            (array("public._mood", &mood), "::reylo::__private::tokio::unknown_array())"),
            (status, "::reylo::__private::tokio::Type::TEXT)"),
        ] {
            let module = module(Dialect::Postgres, text(), param).unwrap();
            assert!(module.contains(declared), "{declared} in {module}");
            assert!(!module.contains("::reylo::sqlx"), "{module}");
        }
    }

    #[test]
    fn a_type_it_does_not_run_is_refused_by_name() {
        let instant = json!({ "kind": "instant", "label": "timestamptz" });
        assert!(module(Dialect::Postgres, instant.clone(), text()).unwrap_err().to_string().starts_with("c is timestamptz, which Reylo doesn't run on tokio-postgres yet"));
        assert!(module(Dialect::Postgres, text(), instant).unwrap_err().to_string().starts_with(":p is timestamptz"));
        assert!(module(Dialect::Mysql, text(), text()).unwrap_err().to_string().contains("run on sqlx"));
    }
}
