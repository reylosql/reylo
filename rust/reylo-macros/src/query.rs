//! What `reylo::query!`, `#[reylo::sql]` and `#[reylo::reflect]` expand to: a statement's analysis,
//! from the project's database or its cache, as the items of `reylo-build`.

use reylo_build::analysis::Found;
use reylo_build::clauses::Queryable;
use reylo_build::packages::Own;
use reylo_engine::project::manifest;
use reylo_build::{Dialect, Driver, Enabled, Features, Overrides, Partial, PartialField, Project, RowOverride};

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use syn::ext::IdentExt;
use syn::{Item, ItemEnum, ItemMod, LitStr, UseTree};

pub(crate) fn inline(input: TokenStream, driver: Option<Driver>) -> TokenStream {
    use syn::parse::{Parse, Parser};
    let parse = |input: syn::parse::ParseStream| {
        let sql: LitStr = input.parse()?;
        if !input.is_empty() {
            input.parse::<syn::Token![,]>()?;
        }
        let args = input.parse_terminated(syn::Expr::parse, syn::Token![,])?;
        let project = project(sql.span())?;
        let (dialect, analysis) = analyze(&project, &sql)?;
        let duration = reylo_build::holds_duration(&analysis);
        let driver = runs_on(driver, dialect, sql.span())?;
        features(driver, &project.config, duration, sql.span()).expression(dialect, &analysis, sql.span(), &args, query_inputs(Some(&project), duration))
    };
    parse.parse(input).unwrap_or_else(|e| {
        let error = e.to_compile_error();
        quote!({ #error })
    }).into()
}

pub(crate) fn module(attr: TokenStream, item: TokenStream, driver: Option<Driver>) -> TokenStream {
    let sql = syn::parse_macro_input!(attr as LitStr);
    let module = syn::parse_macro_input!(item as ItemMod);
    expand(&sql, module, driver).into()
}

fn expand(sql: &LitStr, module: ItemMod, driver: Option<Driver>) -> TokenStream2 {
    let ItemMod { attrs, vis, ident, content, .. } = module;
    let Some((_, mut own)) = content else {
        return syn::Error::new(ident.span(), format!("write the module with braces, `mod {ident} {{}}`: the query's types go inside it")).to_compile_error();
    };
    let overrides = match overrides(&mut own) {
        Ok(overrides) => Overrides { queryable: Some(queryable(sql, &ident)), ..overrides },
        Err(e) => {
            let error = e.to_compile_error();
            return quote!(#(#attrs)* #vis mod #ident { #error });
        }
    };
    // Where the statement cannot be typed, its error stands at the statement, and empty stand-ins
    // for the two structs keep the crate's own items in the module from adding errors of their own.
    let project = project(sql.span());
    let (body, duration) = project.clone().and_then(|project| items(&project, sql, &overrides, driver)).unwrap_or_else(|e| {
        let error = e.to_compile_error();
        let stand_ins = reylo_build::stand_ins(&overrides);
        (quote!(#error #stand_ins), false)
    });
    let inputs = query_inputs(project.as_ref().ok(), duration);
    quote! {
        #(#attrs)*
        #vis mod #ident {
            #[allow(unused_imports)]
            use super::*;
            #inputs
            #body
            #(#own)*
        }
    }
}

/// What the module's own macros go by.
fn queryable(sql: &LitStr, module: &syn::Ident) -> Queryable {
    let at = module.span().unwrap();
    let krate = |name: &str| std::env::var(name).unwrap_or_default();
    let mut place = vec![krate("CARGO_PKG_NAME"), krate("CARGO_PKG_VERSION"), krate("CARGO_CRATE_NAME"), krate("CARGO_BIN_NAME"), at.file(), at.line().to_string(), at.column().to_string(), sql.value()];
    // A file two modules include, and a module a macro writes twice, are each at one place.
    static MADE: Mutex<BTreeMap<Vec<String>, usize>> = Mutex::new(BTreeMap::new());
    if let Ok(mut made) = MADE.lock() {
        let made = made.entry(place.clone()).or_default();
        *made += 1;
        place.push(made.to_string());
    }
    Queryable::new(module.to_string(), Some(sql.clone()), String::new(), &place)
}

/// The project of the code at `span`, which an expansion looks up once.
pub(crate) fn project(span: proc_macro2::Span) -> syn::Result<Arc<Found>> {
    let (krate, folder) = crate::folder(span)?;
    reylo_build::analysis::code_project(&folder, &krate).map_err(|message| syn::Error::new(span, message))
}

/// What an expansion depends on, for Cargo: both forms of query and a reflected enum alike.
pub(crate) fn query_inputs(project: Option<&Arc<Found>>, duration: bool) -> TokenStream2 {
    let tracked = project.map(|project| tracked(project)).unwrap_or_default();
    let key = analysis_key();
    let settings = project.and_then(|project| project.settings.clone());
    let watched = crate::watched(own(duration).map(|own| own.manifests).unwrap_or_default().into_iter().chain(settings));
    quote! {
        #(const _: &str = ::core::include_str!(#tracked);)*
        #watched
        #key
    }
}

/// Include only the schema and lock. A build script can watch paths alone, but `include_str!`
/// puts their contents in the expansion, and the env files the project file names can hold
/// credentials.
fn tracked(project: &Found) -> Vec<LitStr> {
    let Ok(home) = project.home() else { return Vec::new() };
    [home.join("schema.sql"), home.join("reylo.lock")]
        .into_iter()
        .filter(|path| path.is_file())
        .map(|path| LitStr::new(&path.to_string_lossy(), proc_macro2::Span::call_site()))
        .collect()
}

/// What the module's own items stand in for, taken out of `own` where the generated item replaces
/// them: a partial `Row` or `Params` struct. The names of the rest are left to them.
fn overrides(own: &mut Vec<Item>) -> syn::Result<Overrides> {
    let mut found = Overrides::default();
    for item in own.iter_mut() {
        *item = syn::parse2(resolved(quote!(#item), &mut found.used))?;
    }
    let mut kept = Vec::new();
    for item in std::mem::take(own) {
        match &item {
            Item::Struct(s) if s.ident == "Row" || s.ident == "Params" => {
                if !s.generics.params.is_empty() {
                    return Err(syn::Error::new_spanned(&s.generics, format!("write `{}` without generics: the macro gives it the lifetime a text parameter needs", s.ident)));
                }
                let fields = match &s.fields {
                    syn::Fields::Named(named) => named.named.iter().map(|f| PartialField { name: f.ident.as_ref().map(|i| i.unraw().to_string()).unwrap_or_default(), attrs: f.attrs.clone(), vis: f.vis.clone(), ty: f.ty.clone() }).collect(),
                    syn::Fields::Unit => Vec::new(),
                    syn::Fields::Unnamed(_) => return Err(syn::Error::new_spanned(&s.fields, format!("name `{}`'s fields after the columns or parameters they stand for", s.ident))),
                };
                let partial = Partial { attrs: s.attrs.clone(), vis: s.vis.clone(), fields, span: s.ident.span() };
                if s.ident == "Row" {
                    found.row = Some(RowOverride::Partial(partial));
                } else {
                    found.params = Some(partial);
                }
                continue;
            }
            Item::Use(u) => {
                let mut names = Vec::new();
                use_names(&u.tree, &mut names);
                for name in names {
                    claim(&mut found, &name, &item)?;
                    found.used.insert(name);
                }
            }
            other => {
                if let Some(name) = item_name(other) {
                    claim(&mut found, &name, &item)?;
                }
            }
        }
        kept.push(item);
    }
    *own = kept;
    Ok(found)
}

/// `tokens` of the module's items, with each call of its own `query!`, `filter!` and `order_by!` by the name it is defined
/// by, since a glob import may bring another of theirs. Into `others` go the names of the module's own that they use
/// alone and mean another of: `reylo::query!`, which takes a string, any `filter!` or `order_by!` that takes none, and a
/// `List` with generics or a constructor.
fn resolved(tokens: TokenStream2, others: &mut BTreeSet<String>) -> TokenStream2 {
    use proc_macro2::{Delimiter, Group, TokenTree};
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let is = |at: Option<usize>, c: char| matches!(at.and_then(|at| tokens.get(at)), Some(TokenTree::Punct(p)) if p.as_char() == c);
    let given = |at: usize| match tokens.get(at) {
        Some(TokenTree::Group(given)) => Some(given),
        _ => None,
    };
    let resolved = tokens.iter().enumerate().map(|(i, token)| match token {
        TokenTree::Group(group) => {
            let mut inner = Group::new(group.delimiter(), resolved(group.stream(), others));
            inner.set_span(group.span());
            inner.into()
        }
        TokenTree::Ident(name) if is(i.checked_sub(1), ':') && is(i.checked_sub(2), ':') => name.clone().into(),
        TokenTree::Ident(name) if (name == "query" || name == "filter" || name == "order_by") && is(Some(i + 1), '!') && given(i + 2).is_some() => {
            let given: Vec<TokenTree> = given(i + 2).into_iter().flat_map(Group::stream).collect();
            let text = |at: usize| matches!(given.get(at), Some(TokenTree::Literal(text)) if syn::parse_str::<LitStr>(&text.to_string()).is_ok());
            let on = given.iter().position(|token| matches!(token, TokenTree::Punct(p) if p.as_char() == ','));
            let other = if name == "query" { text(0) } else { !text(0) && !on.is_some_and(|comma| text(comma + 1)) };
            if other {
                others.insert(name.to_string());
                return name.clone().into();
            }
            syn::Ident::new(&format!("__reylo_{name}"), name.span()).into()
        }
        TokenTree::Ident(name) if name == "List" => {
            if is(Some(i + 1), '<') || is(Some(i + 1), ':') && is(Some(i + 2), ':') || given(i + 1).is_some_and(|given| given.delimiter() == Delimiter::Parenthesis) {
                others.insert(name.to_string());
            }
            name.clone().into()
        }
        other => other.clone(),
    });
    resolved.collect()
}

/// Records that the module's own item `item` takes `name`: `Row` makes the crate's struct the row.
fn claim(found: &mut Overrides, name: &str, item: &Item) -> syn::Result<()> {
    match name {
        "Row" => match item {
            Item::Use(_) | Item::Type(_) => found.row = Some(RowOverride::Whole),
            _ => return Err(syn::Error::new_spanned(item, "a `Row` of the crate's own is a struct with some of the row's fields, `pub struct Row { … }`, or one named elsewhere, `pub use crate::jobs::QueryJob as Row;`")),
        },
        "Params" | "Query" => return Err(syn::Error::new_spanned(item, format!("`{name}` is the query's own: give some of its fields the crate's types with `pub struct Params {{ … }}`, holding just those fields"))),
        _ => {
            found.taken.insert(name.to_string());
        }
    }
    Ok(())
}

/// The names a `use` brings into the module; none for a glob.
fn use_names(tree: &UseTree, out: &mut Vec<String>) {
    match tree {
        UseTree::Path(p) => use_names(&p.tree, out),
        UseTree::Name(n) => out.push(n.ident.unraw().to_string()),
        UseTree::Rename(r) => out.push(r.rename.unraw().to_string()),
        UseTree::Group(g) => g.items.iter().for_each(|t| use_names(t, out)),
        UseTree::Glob(_) => {}
    }
}

/// The name an item declares in the module.
fn item_name(item: &Item) -> Option<String> {
    let ident = match item {
        Item::Struct(i) => &i.ident,
        Item::Enum(i) => &i.ident,
        Item::Type(i) => &i.ident,
        Item::Union(i) => &i.ident,
        Item::Trait(i) => &i.ident,
        Item::Mod(i) => &i.ident,
        Item::Fn(i) => &i.sig.ident,
        Item::Const(i) => &i.ident,
        Item::Static(i) => &i.ident,
        _ => return None,
    };
    Some(ident.unraw().to_string())
}

/// The module's items, and whether its statement holds a duration.
fn items(project: &Arc<Found>, sql: &LitStr, overrides: &Overrides, driver: Option<Driver>) -> syn::Result<(TokenStream2, bool)> {
    let span = sql.span();
    let (dialect, analysis) = analyze(project, sql)?;
    let duration = reylo_build::holds_duration(&analysis);
    let driver = runs_on(driver, dialect, span)?;
    Ok((features(driver, &project.config, duration, span).module(dialect, &analysis, span, overrides, false)?.tokens, duration))
}

/// The driver a statement of `dialect` runs on: the one the macro's path names, else the one that runs the
/// database, and of Postgres's two, the one this crate depends on.
fn runs_on(named: Option<Driver>, dialect: Dialect, span: proc_macro2::Span) -> syn::Result<Driver> {
    if let Some(driver) = named {
        return Ok(driver);
    }
    let on = |on: bool, driver: Driver, needs: &str| if on { Ok(driver) } else { Err(syn::Error::new(span, format!("{}'s queries run on {needs}", dialect.title()))) };
    let (sqlx, tokio_postgres) = (cfg!(feature = "sqlx"), cfg!(feature = "tokio_postgres"));
    match dialect {
        Dialect::Sqlserver => return on(cfg!(feature = "tiberius"), Driver::Tiberius, "tiberius: turn on reylo's tiberius_0_13 feature"),
        Dialect::Clickhouse => return on(cfg!(feature = "clickhouse"), Driver::Clickhouse, "the clickhouse crate: turn on reylo's clickhouse_0_15 feature"),
        Dialect::Postgres if sqlx && tokio_postgres => {}
        Dialect::Postgres if tokio_postgres => return Ok(Driver::TokioPostgres),
        _ => return on(sqlx, Driver::Sqlx, "sqlx: turn on reylo's sqlx_0_9 feature"),
    }
    let krate = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default();
    let krate = std::path::Path::new(&krate);
    let own = reylo_build::packages::own(krate);
    match own.driver(krate, span.unwrap().local_file().as_deref(), &[manifest::Driver::Sqlx, manifest::Driver::TokioPostgres]) {
        Some(manifest::Driver::Sqlx) => Ok(Driver::Sqlx),
        Some(manifest::Driver::TokioPostgres) => Ok(Driver::TokioPostgres),
        _ => {
            let manifest = if own.is_read() { "this crate's Cargo.toml doesn't say".to_string() } else { format!("reylo can't read {}, which says", manifest::compiled(krate).display()) };
            Err(syn::Error::new(span, format!("{manifest} whether this query runs on sqlx or tokio-postgres: name the one it does, reylo::sqlx::query! or reylo::tokio_postgres::query!, or #[reylo::sqlx::sql] or #[reylo::tokio_postgres::sql]")))
        }
    }
}

/// The analysis of the statement `sql`: the engine's diagnostics as errors at the literal, each placed
/// inside it.
fn analyze(project: &Arc<Found>, sql: &LitStr) -> syn::Result<(Dialect, serde_json::Value)> {
    let (dialect, analysis) = reylo_build::analysis::analyze_in(project, &sql.value(), None).map_err(|message| syn::Error::new(sql.span(), message))?;
    if let Some(diagnostics) = analysis["diagnostics"].as_array().filter(|d| !d.is_empty()) {
        let each = diagnostics.iter().map(|d| (d["message"].as_str().unwrap_or("the statement cannot be analyzed"), d["start"].as_u64().map_or(0, |s| s as usize)));
        return Err(refused(sql, each));
    }
    // The compiler names no file for some of the literals another macro makes.
    let analysis = match (sql.span().unwrap().local_file(), std::env::var_os("CARGO_MANIFEST_DIR")) {
        (Some(file), Some(krate)) => reylo_build::analysis::sourced(project, analysis, &file, krate.as_ref()),
        _ => analysis,
    };
    Ok((dialect, analysis))
}

/// An error at the statement for each of the engine's diagnostics. A compiler error cannot point
/// inside a string on stable Rust, so one the engine places past the statement's first byte also
/// names its file, line and column, as `at src/main.rs:3:16` under the message. Where the macro's
/// host cannot say where the string is (rust-analyzer's macro server, without a file to read, names
/// none), the error stands at the string alone.
pub(crate) fn refused<'a>(sql: &LitStr, diagnostics: impl Iterator<Item = (&'a str, usize)>) -> syn::Error {
    let start = sql.span().unwrap();
    let file = start.file();
    let literal = sql.token().to_string();
    let mut errors = diagnostics.map(|(message, offset)| {
        if offset == 0 || file.is_empty() {
            return syn::Error::new(sql.span(), message);
        }
        let (line, column) = reylo_build::place::in_literal(&literal, start.line(), start.column(), offset);
        syn::Error::new(sql.span(), format!("{message}\nat {file}:{line}:{column}"))
    });
    let mut error = errors.next().expect("a diagnostic");
    for next in errors {
        error.combine(next);
    }
    error
}

/// The crates `reylo`'s features turn on, which are those of every crate in the build.
fn enabled() -> Enabled {
    macro_rules! on {
        ($($name:literal),*) => { [$((cfg!(feature = $name), $name)),*] };
    }
    let all = on!["jiff", "chrono", "time", "uuid", "rust_decimal", "bigdecimal", "pgvector", "ipnetwork", "ipnet", "mac_address", "bit-vec", "sqlx_0_8"];
    Enabled::named(&all.into_iter().filter(|(on, _)| *on).map(|(_, name)| name).collect::<Vec<_>>())
}

/// What this crate's own manifest turns on, where the build has two crates on for one kind of value, or both
/// of Postgres's drivers.
fn own(duration: bool) -> Option<Own> {
    let krate = std::env::var_os("CARGO_MANIFEST_DIR")?;
    let drivers = cfg!(feature = "sqlx") && cfg!(feature = "tokio_postgres");
    (drivers || enabled().needs_own(duration)).then(|| reylo_build::packages::own(std::path::Path::new(&krate)))
}

/// The crates the expansion at `span` uses: those the project's `rust.codecs` names, else this crate's
/// own, where the build has two for one kind of value, or jiff for a `duration`.
pub(crate) fn features(driver: Driver, project: &Project, duration: bool, span: proc_macro2::Span) -> Features {
    features_of(project, duration, span).on(driver)
}

fn features_of(project: &Project, duration: bool, span: proc_macro2::Span) -> Features {
    let on = enabled();
    let Some(own) = own(duration) else { return on.features(on, project) };
    let (krate, file) = (std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default(), span.unwrap().local_file());
    let (krate, file) = (std::path::Path::new(&krate), file.as_deref());
    Features { sqlx_durations: project.rust.codecs.dates.is_none() && !own.dates(krate, file), ..on.features(own.features(krate, file, on), project) }
}

pub(crate) fn reflect(attr: TokenStream, item: TokenStream) -> TokenStream {
    // The item stays beside an error, so that its uses do not fail too.
    let name = match syn::parse::<LitStr>(attr) {
        Ok(name) => name,
        Err(e) => {
            let error = syn::Error::new(e.span(), "name the database enum, as `#[reylo::reflect(\"public.job_kind\")]`, or a column whose values a CHECK or an ENUM lists, as `#[reylo::reflect(\"events.kind\")]`").to_compile_error();
            let item = TokenStream2::from(item);
            return quote!(#item #error).into();
        }
    };
    let item = syn::parse_macro_input!(item as Item);
    let Item::Enum(item) = item else {
        let error = syn::Error::new_spanned(&item, "`#[reylo::reflect]` goes on an enum, whose variants are the database enum's values").to_compile_error();
        return quote!(#item #error).into();
    };
    let project = project(name.span());
    match project.clone().and_then(|project| expand_enum(&project, &name, item.clone())) {
        Ok(tokens) => {
            let inputs = query_inputs(project.as_ref().ok(), false);
            quote!(#tokens #inputs).into()
        }
        Err(e) => {
            let error = e.to_compile_error();
            quote!(#item #error).into()
        }
    }
}

/// Items that read `REYLO_ANALYSIS_KEY`, which `reylo migrate deploy --dry-run -- <command>` sets
/// anew for each run's shadow, and the variables that require a live or an offline build, so rustc
/// compiles the crate again, and the macro reads the database or the cache again, when a build moves
/// onto a shadow, off one, or onto another, or offline or back. Cargo tracks no variable a macro
/// reads itself; it tracks one the expanded code names. None holds a URL, so no credential reaches
/// Cargo's records.
fn analysis_key() -> TokenStream2 {
    let names = reylo_build::analysis::BUILD_ENV;
    quote! { #(const _: ::core::option::Option<&str> = ::core::option_env!(#names);)* }
}

/// What the database says of a statement written to read what a `reflect` names.
enum Lookup {
    /// A list of values.
    Found(Dialect, serde_json::Value),
    /// A value of another type, which the label names.
    Other(String),
    /// The database's errors, as for a type that does not exist.
    Refused(Vec<String>),
}

fn lookup(project: &Arc<Found>, at: &LitStr, sql: &str) -> syn::Result<Lookup> {
    let (dialect, analysis) = reylo_build::analysis::analyze_in(project, sql, None).map_err(|message| syn::Error::new(at.span(), message))?;
    if let Some(diagnostics) = analysis["diagnostics"].as_array().filter(|d| !d.is_empty()) {
        return Ok(Lookup::Refused(diagnostics.iter().map(|d| d["message"].as_str().unwrap_or("the statement cannot be analyzed").to_string()).collect()));
    }
    let ty = &analysis["columns"][0]["type"];
    if ty["kind"].as_str() == Some("enum") {
        return Ok(Lookup::Found(dialect, analysis));
    }
    Ok(Lookup::Other(ty["label"].as_str().or(ty["kind"].as_str()).unwrap_or_default().to_string()))
}

fn expand_enum(project: &Arc<Found>, at: &LitStr, mut item: ItemEnum) -> syn::Result<TokenStream2> {
    if !item.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(&item.generics, "a database enum's Rust enum takes no generics"));
    }
    // The name as a type, then as a column; a type wins where the name is both.
    let path = at.value();
    let as_type = lookup(project, at, &format!("select cast(null as {path}) as value"));
    let as_column = path.rsplit_once('.').map(|(table, column)| lookup(project, at, &format!("select {column} as value from {table}")));
    let (dialect, analysis) = match (as_type, as_column) {
        (Ok(Lookup::Found(dialect, analysis)), _) | (_, Some(Ok(Lookup::Found(dialect, analysis)))) => (dialect, analysis),
        (Err(e), _) | (_, Some(Err(e))) => return Err(e),
        (Ok(as_type), as_column) => {
            // Neither is a list: what the database said of each, since either may be what was meant.
            let said = |what: &str, found: Lookup| match found {
                Lookup::Refused(messages) => format!("\nas {what}: {}", messages.join("; ")),
                Lookup::Other(label) if label.is_empty() => format!("\nas {what}: it lists no values"),
                Lookup::Other(label) => format!("\nas {what}: `{label}`, which lists no values"),
                Lookup::Found(..) => unreachable!(),
            };
            let mut message = format!("{path} is no list of values: name a Postgres enum type, or a column a CHECK (… in (…)) or a MySQL ENUM lists values for, with its table, as `events.kind`");
            message += &said("a type", as_type);
            if let Some(Ok(as_column)) = as_column {
                message += &said("a column", as_column);
            }
            return Err(syn::Error::new_spanned(at, message));
        }
    };
    let ty = &analysis["columns"][0]["type"];
    let values: Vec<String> = ty["values"].as_array().into_iter().flatten().filter_map(|v| v["value"].as_str().map(String::from)).collect();
    let label = ty["label"].as_str().unwrap_or_default();
    let domains = analysis.get("domains").and_then(|d| d.as_object());
    let is_type = dialect == Dialect::Postgres && label.contains('.') && !domains.is_some_and(|d| d.contains_key(label));
    let type_name = if is_type { label.to_string() } else { String::new() };

    // The variants: the values' names, the crate's own checked against them.
    let wanted = reylo_build::variants(&values);
    if let Some(v) = item.variants.iter().find(|v| !matches!(v.fields, syn::Fields::Unit)) {
        return Err(syn::Error::new_spanned(&v.fields, "a database enum's variants hold no fields"));
    }
    if item.variants.is_empty() {
        item.variants = wanted.iter().map(|w| -> syn::Variant { let ident = format_ident!("{}", w); syn::parse_quote!(#ident) }).collect();
    } else {
        let have: Vec<String> = item.variants.iter().map(|v| v.ident.to_string()).collect();
        let missing: Vec<&String> = wanted.iter().filter(|w| !have.contains(w)).collect();
        let extra: Vec<&syn::Variant> = item.variants.iter().filter(|v| !wanted.contains(&v.ident.to_string())).collect();
        if !missing.is_empty() || !extra.is_empty() {
            let pairs: Vec<String> = values.iter().zip(&wanted).map(|(v, w)| format!("{w} ({v:?})")).collect();
            let mut message = format!("{} has the values {}", at.value(), pairs.join(", "));
            if !missing.is_empty() {
                message.push_str(&format!("; add {}", missing.iter().map(|m| m.as_str()).collect::<Vec<_>>().join(", ")));
            }
            let mut error = syn::Error::new_spanned(&item.ident, message);
            for v in extra {
                error.combine(syn::Error::new_spanned(&v.ident, format!("`{}` is none of {}'s values", v.ident, at.value())));
            }
            return Err(error);
        }
    }
    // `reylo::Enum` is `Copy`, which a fieldless enum always can be.
    let derived: Vec<String> = item.attrs.iter().filter(|a| a.path().is_ident("derive")).flat_map(|a| a.parse_args_with(syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated).map(|p| p.into_iter().filter_map(|p| p.segments.last().map(|s| s.ident.to_string())).collect::<Vec<_>>()).unwrap_or_default()).collect();
    if !derived.iter().any(|d| d == "Clone") {
        item.attrs.push(syn::parse_quote!(#[derive(::core::clone::Clone)]));
    }
    if !derived.iter().any(|d| d == "Copy") {
        item.attrs.push(syn::parse_quote!(#[derive(::core::marker::Copy)]));
    }
    item.attrs.push(syn::parse_quote!(#[allow(non_camel_case_types)]));

    let ident = &item.ident;
    let trait_impl = reylo_build::enum_impl(ident, &type_name, &values);
    // A query on tokio-postgres or tiberius reads and binds any `reylo::Enum`. Whether this crate's `reylo` has sqlx is
    // for its own macro to say: this crate's features are those of a build script's `reylo` too.
    let sqlx = match dialect {
        _ if is_type => reylo_build::postgres_impls(ident, &type_name),
        Dialect::Postgres => reylo_build::text_impls(ident, &quote!(Postgres)),
        Dialect::Mysql => reylo_build::text_impls(ident, &quote!(MySql)),
        Dialect::Sqlite => reylo_build::text_impls(ident, &quote!(Sqlite)),
        Dialect::Sqlserver | Dialect::Clickhouse => quote!(),
    };
    Ok(quote!(#item #trait_impl ::reylo::__private::if_sqlx! { #sqlx }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_leaves_a_name_to_a_macro_of_another() {
        let left = |items: TokenStream2| {
            let mut out = BTreeSet::new();
            let named = resolved(items, &mut out).to_string().matches("__reylo_").count();
            (out.into_iter().collect::<Vec<_>>().join(" "), named)
        };
        assert_eq!(left(quote!(fn a(id: i32) { Row { user: query!("select 1 as n", id) } })), ("query".into(), 0));
        assert_eq!(left(quote!(fn a() { filter!(self.title); order_by!() })), ("filter order_by".into(), 0));
        assert_eq!(left(quote!(fn a(rows: Vec<Row>) -> List<Row> { List(rows) })), ("List".into(), 0));
        // The module's own, by the names it defines them by, and one with a path.
        assert_eq!(left(quote!(fn a(posts: &List) -> Option<List> { filter!(posts, r#"id > 1"#); order_by!("id"); query!(id = 1); query!() })), (String::new(), 4));
        assert_eq!(left(quote!(fn a(filter: i32) { reylo::query!("select 1 as n"); if filter != (1) { super::filter!(1) } })), (String::new(), 0));
    }
}
