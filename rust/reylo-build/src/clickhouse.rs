//! A query's items on the `clickhouse` crate. Reylo reads and writes every value itself there
//! (`reylo::__private::ch`), by the type the server names beside it, so a value's Rust type says all that its
//! reader and its writer need.

use proc_macro2::{Ident, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use serde_json::Value;
use std::collections::BTreeMap;

/// The type each placeholder writes for its parameter, `{name:Type}`, by the parameter's name.
pub(crate) fn declared(analysis: &Value) -> BTreeMap<String, String> {
    let sql = analysis["rewritten"]["sql"].as_str().unwrap_or_default();
    let spans: Vec<(usize, usize, usize, usize)> = serde_json::from_value(analysis["rewritten"]["spans"].clone()).unwrap_or_default();
    let placeholder = |&(_, _, start, end): &(usize, usize, usize, usize)| {
        let (name, ty) = sql.get(start..end)?.strip_prefix('{')?.strip_suffix('}')?.split_once(':')?;
        Some((name.trim().to_string(), ty.trim().to_string()))
    };
    spans.iter().filter_map(placeholder).collect()
}

/// What reads values of `types` in the order the server has them.
pub(crate) struct Reads {
    /// A `let` for each.
    pub lets: TokenStream2,
    /// The arms of a `match` on the place of the one that is next.
    pub arms: TokenStream2,
    /// Each, once all are read.
    pub helds: Vec<TokenStream2>,
}

pub(crate) fn reads(types: &[&TokenStream2], from: TokenStream2) -> Reads {
    let held: Vec<Ident> = (0..types.len()).map(|i| format_ident!("__f_{i}")).collect();
    let at: Vec<_> = (0..types.len()).map(proc_macro2::Literal::usize_unsuffixed).collect();
    Reads {
        lets: quote!(#(let mut #held: ::core::option::Option<#types> = ::core::option::Option::None;)*),
        arms: quote!(#(#at => #held = #from.value()?,)* _ => #from.pass()?,),
        helds: held.iter().zip(&at).map(|(held, at)| quote!(#from.held(#held, #at)?)).collect(),
    }
}

/// What a statement's items on ClickHouse are made of.
pub(crate) struct Runs<'a> {
    /// Each column's name and the type it is read as, and the variable that holds it, and each of the row's
    /// fields made of those.
    pub columns: &'a [&'a str],
    pub types: &'a [TokenStream2],
    pub locals: &'a [Ident],
    pub values: &'a [TokenStream2],
    pub args: &'a [TokenStream2],
    /// The constant that holds the statement as it is sent.
    pub statement: &'a TokenStream2,
    pub cardinality: Option<&'a str>,
    pub expression: bool,
}

impl Runs<'_> {
    /// The row's decoder, and `.run()` and `.stream()`.
    pub(crate) fn tokens(&self) -> (Option<TokenStream2>, TokenStream2) {
        let Runs { columns, types, locals, values, args, statement, .. } = self;
        let ch = quote!(::reylo::__private::ch);
        let sent = quote!(#ch::Sent::new(#statement, ::std::vec![#(#args),*]));
        let receiver = if self.expression { quote!(self) } else { quote!(&self) };
        if columns.is_empty() {
            let run = quote! {
                /// Runs the statement. ClickHouse doesn't say how many rows it wrote.
                #[allow(dead_code)]
                pub async fn run(#receiver, db: &::reylo::clickhouse::Client) -> #ch::Result<()> {
                    #ch::none(db, #sent).await
                }
            };
            return (None, run);
        }
        let Reads { lets, arms, helds } = reads(&types.iter().collect::<Vec<_>>(), quote!(row));
        let decode = quote! {
            const __REYLO_COLUMNS: &[#ch::Field] = &[#((#columns, <#types as #ch::ChRead>::takes)),*];
            #[allow(clippy::useless_conversion, clippy::let_unit_value)]
            fn __reylo_decode(row: &mut #ch::Members<'_, '_, '_>) -> ::core::result::Result<Row, #ch::Stop> {
                #lets
                while let ::core::option::Option::Some(place) = row.next() {
                    match place { #arms }
                }
                #(let #locals = #helds;)*
                ::core::result::Result::Ok(Row { #(#values,)* })
            }
        };
        let (out, run) = match self.cardinality {
            Some("one") => (quote!(Row), quote!(exactly_one)),
            Some("at_most_one") => (quote!(::core::option::Option<Row>), quote!(at_most_one)),
            _ => (quote!(::std::vec::Vec<Row>), quote!(many)),
        };
        let stream = (!matches!(self.cardinality, Some("one" | "at_most_one"))).then(|| {
            quote! {
                /// Runs the statement and hands its rows on one at a time, as they arrive.
                #[allow(dead_code)]
                pub fn stream(#receiver, db: &::reylo::clickhouse::Client) -> ::reylo::__private::BoxStream<'static, #ch::Result<Row>> {
                    #ch::stream(db, #sent, __REYLO_COLUMNS, __reylo_decode)
                }
            }
        });
        let methods = quote! {
            /// Runs the statement on a `clickhouse::Client`.
            #[allow(dead_code)]
            pub async fn run(#receiver, db: &::reylo::clickhouse::Client) -> #ch::Result<#out> {
                #ch::#run(db, #sent, __REYLO_COLUMNS, __reylo_decode).await
            }
            #stream
        };
        (Some(decode), methods)
    }
}
