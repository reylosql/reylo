//! What a query's own `query!`, `filter!` and `order_by!` expand to, for a module whose statement returns a list
//! (`reylo::List`). Each is a macro of the module's (`reylo::__private::queryable`), which hands on what the crate
//! gave it after what its module goes by (`reylo_build::clauses::Module`).

use crate::query::{features, project, query_inputs, refused};
use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2, TokenTree};
use quote::{quote, ToTokens};
use reylo_build::analysis::Found;
use reylo_build::clauses::{named, Kind};
use reylo_build::{Dialect, Driver};
use std::sync::Arc;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream, Parser};
use syn::{Expr, Ident, LitStr, Token};

/// What a module goes by.
struct Module {
    name: LitStr,
    query: Result<Query, String>,
}

struct Query {
    /// Which it is, as a type's argument.
    id: TokenTree,
    dialect: LitStr,
    driver: LitStr,
    /// The `.sql` file its statement is in, from the file that holds the module, or nothing for one in the code.
    file: LitStr,
    statement: Option<LitStr>,
    params: Vec<Param>,
}

struct Param {
    name: Ident,
    /// Whether it is text, and that may be null.
    text: Option<bool>,
}

impl Parse for Param {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = input.call(Ident::parse_any)?;
        let text = if input.parse::<Option<Token![=]>>()?.is_some() { Some(input.parse::<Ident>()? == "Option") } else { None };
        Ok(Param { name, text })
    }
}

impl Parse for Module {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = input.parse()?;
        if input.peek(LitStr) {
            return Ok(Module { name, query: Err(input.parse::<LitStr>()?.value()) });
        }
        let (id, dialect, driver, file) = (input.parse()?, input.parse()?, input.parse()?, input.parse()?);
        let (statement, params);
        syn::parenthesized!(statement in input);
        syn::parenthesized!(params in input);
        let statement = if statement.is_empty() { None } else { Some(statement.parse()?) };
        let params = params.parse_terminated(Param::parse, Token![,])?.into_iter().collect();
        Ok(Module { name, query: Ok(Query { id, dialect, driver, file, statement, params }) })
    }
}

pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let parse = |input: ParseStream| {
        let kind: Ident = input.parse()?;
        let of;
        syn::bracketed!(of in input);
        let Module { name, query } = of.parse()?;
        let name = name.value();
        let query = query.map_err(|why| syn::Error::new(Span::call_site(), format!("{name} can't be filtered: {why}")));
        match kind.to_string().as_str() {
            "query" => {
                let query = query?;
                around(&name, &query)?;
                start(&name, &query, input)
            }
            "filter" => clause(Kind::Filter, &name, query, input),
            _ => clause(Kind::OrderBy, &name, query, input),
        }
    };
    parse.parse(input).unwrap_or_else(|e| {
        let error = e.to_compile_error();
        quote!({ #error })
    }).into()
}

/// `posts::query!(user_id = 3)`, or `posts::query!(user_id)` for a variable of the parameter's name.
fn start(name: &str, query: &Query, input: ParseStream) -> syn::Result<TokenStream2> {
    let id = &query.id;
    let started = |values: TokenStream2| quote!(<::reylo::__private::Of<#id> as ::reylo::__private::Starts<_, _>>::start(#values).__list());
    values(name, &query.params, input).map(&started).or_else(|e| {
        // Of its own type still, so that what follows it is no error too.
        let (error, started) = (e.to_compile_error(), started(quote!(::core::unreachable!())));
        input.parse::<TokenStream2>()?;
        Ok(quote!({ #error #[allow(unreachable_code)] #started }))
    })
}

/// The values given, in the order of `params`, as a tuple.
fn values(name: &str, params: &[Param], input: ParseStream) -> syn::Result<TokenStream2> {
    let mut given: Vec<(Ident, TokenStream2)> = Vec::new();
    while !input.is_empty() {
        if !input.peek(Ident::peek_any) {
            let example = params.first().map_or_else(|| "id".into(), |param| param.name.unraw().to_string());
            return Err(input.error(format!("name each value, as {name}::query!({example} = …)")));
        }
        let field = input.call(Ident::parse_any)?;
        let value = if input.parse::<Option<Token![=]>>()?.is_some() {
            let value: Expr = input.parse()?;
            quote!(#value)
        } else {
            quote!(#field)
        };
        if !params.iter().any(|param| param.name.unraw() == field.unraw()) {
            let takes = if params.is_empty() { "takes no values".into() } else { format!("takes {}", listed(params.iter())) };
            return Err(syn::Error::new(field.span(), format!("{name}::query! {takes}: its statement has no :{}", field.unraw())));
        }
        if given.iter().any(|(other, _)| other.unraw() == field.unraw()) {
            return Err(syn::Error::new(field.span(), format!("{} is given twice", field.unraw())));
        }
        given.push((field, value));
        if !input.is_empty() {
            input.parse::<Token![,]>()?;
        }
    }
    let missing: Vec<&Param> = params.iter().filter(|param| !given.iter().any(|(field, _)| field.unraw() == param.name.unraw())).collect();
    if let Some(first) = missing.first() {
        return Err(syn::Error::new(Span::call_site(), format!("{name}::query! needs {}: write {name}::query!({} = …)", listed(missing.iter().copied()), first.name.unraw())));
    }
    let values = params.iter().filter_map(|param| {
        let value = given.iter().find(|(field, _)| field.unraw() == param.name.unraw())?.1.clone();
        Some(match param.text {
            None => value,
            Some(false) => reylo_build::kept_text(value),
            Some(true) => reylo_build::kept_text_or_null(value),
        })
    });
    Ok(quote!((#(#values,)*)))
}

fn listed<'p>(params: impl Iterator<Item = &'p Param>) -> String {
    params.map(|param| param.name.unraw().to_string()).collect::<Vec<_>>().join(", ")
}

/// `posts::filter!("title ilike :term", term = term)`, on the variable `posts`, or on the one before the text.
fn clause(kind: Kind, name: &str, query: syn::Result<Query>, input: ParseStream) -> syn::Result<TokenStream2> {
    let (macro_, example) = if kind == Kind::Filter { ("filter", "title = :title") } else { ("order_by", "title desc") };
    let write = || format!("write the clause's SQL in quotes, as {name}::{macro_}!({example:?})");
    let mut on = None;
    if !input.peek(LitStr) {
        if input.is_empty() {
            return Err(syn::Error::new(Span::call_site(), write()));
        }
        let first: Expr = input.parse()?;
        if matches!(first, Expr::Assign(_)) || !input.peek(Token![,]) {
            return Err(syn::Error::new_spanned(first, write()));
        }
        input.parse::<Token![,]>()?;
        if !input.peek(LitStr) {
            return Err(input.error(write()));
        }
        on = Some(quote!(#first));
    }
    let text: LitStr = input.parse()?;
    if !input.is_empty() {
        input.parse::<Token![,]>()?;
    }
    let args = input.parse_terminated(Expr::parse, Token![,])?;
    let query = query.map_err(|e| syn::Error::new(text.span(), e))?;
    // As a name in `format!`'s text is, the variable is the caller's.
    let on = on.unwrap_or_else(|| {
        let ident = name.strip_prefix("r#").map_or_else(|| Ident::new(name, text.span()), |name| Ident::new_raw(name, text.span()));
        quote!(#ident)
    });
    let add = Ident::new(if kind == Kind::Filter { "__filter" } else { "__order_by" }, Span::call_site());
    Ok(match checked(kind, name, &query, &text, &args) {
        Ok(clause) => quote!(::reylo::List::#add(&#on, #clause)),
        // The query as it was, so that what follows it is no error too.
        Err(e) => {
            let error = e.to_compile_error();
            quote!({ #error ::core::clone::Clone::clone(&#on) })
        }
    })
}

/// The project of the query, whose database a clause of it runs on, and its statement.
fn read(query: &Query) -> syn::Result<(Arc<Found>, String)> {
    match &query.statement {
        Some(statement) => Ok((project(statement.span())?, statement.value())),
        None => in_file(&query.file),
    }
}

fn dialect(query: &Query) -> Result<(Dialect, Driver), String> {
    named(&query.dialect.value(), &query.driver.value()).ok_or_else(|| "the query's module is of another version of reylo: generate it again".into())
}

/// Whether the database takes a query around this one, which a page and a count alone are, and names its columns
/// as the query alone does, as its rows are read.
fn around(name: &str, query: &Query) -> syn::Result<()> {
    let failed = |why: String| syn::Error::new(Span::call_site(), format!("{name} can't be filtered: {why}"));
    let (dialect, _) = dialect(query).map_err(failed)?;
    let (project, statement) = read(query)?;
    let analyze = |sql: &str| reylo_build::analysis::analyze_in(&project, sql, None).map(|(_, analysis)| analysis).map_err(|why| failed(why.to_string()));
    let (alone, inside) = (analyze(&statement)?, analyze(&reylo_build::clauses::around(dialect, name, &statement))?);
    if let Some(refused) = inside["diagnostics"].as_array().and_then(|diagnostics| diagnostics.first()) {
        return Err(failed(format!("its database refuses a query around it: {}", refused["message"].as_str().unwrap_or_default())));
    }
    let names = |analysis: &serde_json::Value| analysis["columns"].as_array().into_iter().flatten().map(|column| column["name"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>();
    match names(&alone).into_iter().zip(names(&inside)).find(|(alone, inside)| alone != inside) {
        Some((alone, inside)) => Err(failed(format!("a query around it names its column {alone} {inside}: write `as {alone}` after it"))),
        None => Ok(()),
    }
}

/// The clause, once its database has read it around the query.
fn checked(kind: Kind, name: &str, query: &Query, text: &LitStr, args: &syn::punctuated::Punctuated<Expr, Token![,]>) -> syn::Result<TokenStream2> {
    let failed = |message: String| syn::Error::new(text.span(), message);
    let (dialect, driver) = dialect(query).map_err(failed)?;
    let (project, mut statement) = read(query)?;
    if dialect == Dialect::Clickhouse {
        // As it is sent, with the type of each parameter beside its name.
        let sent = reylo_build::analysis::analyze_in(&project, &statement, None).ok().and_then(|(_, own)| Some(own["rewritten"]["sql"].as_str()?.to_string()));
        statement = sent.unwrap_or(statement);
    }
    let clause = reylo_build::clauses::clause(dialect, kind, name, &statement, &text.value()).map_err(|(why, at)| refused(text, [(why.as_str(), at)].into_iter()))?;
    let (_, analysis) = reylo_build::analysis::analyze_in(&project, &clause.sql, None).map_err(|why| failed(why.to_string()))?;
    if let Some(diagnostics) = analysis["diagnostics"].as_array().filter(|d| !d.is_empty()) {
        let end = text.value().len();
        let place = |d: &serde_json::Value| d["start"].as_u64().and_then(|at| (at as usize).checked_sub(clause.start)).filter(|at| *at < end).unwrap_or(0);
        let columns = reylo_build::analysis::analyze_in(&project, &statement, None).map(|(_, own)| own["columns"].as_array().into_iter().flatten().filter_map(|c| c["name"].as_str().map(String::from)).collect::<Vec<_>>().join(", ")).unwrap_or_default();
        let messages: Vec<(String, usize)> = diagnostics.iter().map(|d| {
            let said = d["message"].as_str().unwrap_or("the clause cannot be analyzed");
            let hint = if reylo_build::clauses::lacks_column(d) { format!("\na clause of {name} reads the columns it returns: {columns}") } else { String::new() };
            (format!("{said}{hint}"), place(d))
        }).collect();
        return Err(refused(text, messages.iter().map(|(message, at)| (message.as_str(), *at))));
    }
    // MySQL without its ONLY_FULL_GROUP_BY lets a sort hold an aggregate, which makes one row of them all.
    if kind == Kind::OrderBy && analysis["cardinality"] != "many" {
        return Err(failed("this sort holds an aggregate, which makes one row of the query's: sort by its columns".into()));
    }
    let duration = reylo_build::holds_duration(&analysis["params"]);
    features(driver, &project.config, duration, text.span()).clause(dialect, (&clause, &query.id.to_token_stream()), &analysis, text.span(), args, query_inputs(Some(&project), duration))
}

/// The project of the `.sql` file `file`, named from the generated file that holds it, and its statement.
fn in_file(file: &LitStr) -> syn::Result<(Arc<Found>, String)> {
    use std::path::{Component, Path};
    let failed = |message: String| syn::Error::new(Span::call_site(), message);
    let (krate, folder) = crate::folder(file.span())?;
    // Named from its crate, which is all an editor says of where the code is.
    let folder = folder.ancestors().find(|dir| dir.join("Cargo.toml").is_file()).unwrap_or(&folder).to_path_buf();
    let file = file.value();
    // Part by part, since Windows reads no `..` in a path with its links resolved.
    let path = Path::new(&file).components().fold(folder, |mut path, part| {
        if part == Component::ParentDir {
            path.pop();
        } else {
            path.push(part);
        }
        path
    });
    let path = path.canonicalize().map_err(|e| failed(format!("cannot read {file}: {e}")))?;
    let statement = std::fs::read_to_string(&path).map_err(|e| failed(format!("cannot read {file}: {e}")))?;
    let folder = path.parent().unwrap_or(&path);
    let own = krate.canonicalize().is_ok_and(|krate| folder.starts_with(krate));
    let project = if own { reylo_build::analysis::code_project(folder, &krate) } else { reylo_build::analysis::project(folder, &krate) };
    Ok((project.map_err(failed)?, statement))
}
