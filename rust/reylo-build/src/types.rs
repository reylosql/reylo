//! A type descriptor's Rust type (`spec/type-descriptor.ts`, `engine/core/src/types.rs`).
//!
//! The kind and the fields it requires pick the Rust type, the database's name decides where a
//! client's convention does (a SQLite column declared BOOLEAN is a `bool`, as `columnKind` in
//! `src/values.ts` reads it), and the widening fields say which values the Rust type must hold.
//! Where the usual Rust type holds most of them and not all (a Postgres `date` may hold infinity,
//! and years chrono cannot write), the column is decoded through `reylo::Exact`, which refuses
//! what the type cannot hold when it is read; no value is ever changed. Where no Rust type holds
//! the values at all, the expansion fails at the statement and says how to cast it.
//!
//! A database enum is a Rust enum, which implements `reylo::Enum`: a Postgres enum type, decoded
//! and bound by the enum's own sqlx impls, and a list of values (a `CHECK` constraint's, a MySQL
//! `ENUM`'s, or one the statement names), read as text and bound as its value. Each enum and each
//! struct the module holds is named once every one is known, so that two of them, or one and
//! `Row`, `Params`, `Query` or an item of the crate's own, never take the same name
//! ([`Types::finish`]).

use crate::names;
use crate::{Dates, Decimals, Dialect, Driver, Features, Networks, Options};
use proc_macro2::{Ident, Span, TokenStream as TokenStream2, TokenTree};
use quote::{format_ident, quote};
use reylo_engine_core::config::{RustCodecs, RustDates, RustDecimal};
use reylo_engine_core::types::{Bounds, BytesType, IntegerType, Kind, Slot, StringType, StructType, Type};
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod clickhouse;
mod documents;

/// How a value at the bottom of a column's or a parameter's type is read and written.
#[derive(Clone)]
pub enum Leaf {
    /// As sqlx decodes and encodes its type.
    Plain,
    /// Like Plain, but constructing a Postgres composite requires the generated struct.
    Composite,
    /// Decoded through `reylo::Exact`, which refuses what the type cannot hold.
    Exact,
    /// One of a list of values: decoded as text and read as the enum's variant, bound as its value.
    Label,
    /// Decoded and bound through a wrapper of reylo's of the vector's values
    /// (`reylo::__private::PgVector` of a `Vec<f32>`, `PgHalfVector` of a `Vec<half::f16>`): the
    /// field's type is made from them with `From` and gives them back with `.to_vec()`, which every
    /// release of the `pgvector` crate has, and a `Vec<f32>` too.
    Via(Codec),
    /// A JSON value: `Some(inner)` for `sqlx::types::Json<inner>` (`inner` itself on tokio-postgres), or
    /// `None` for `serde_json::Value`. A field the crate declares for a parameter of one takes any value
    /// serde writes.
    Json(Option<TokenStream2>),
    /// JSON the statement builds, `sqlx::types::Json` of what it holds, read through this type
    /// (`reylo::__private::document::Document`).
    Document(TokenStream2),
    /// A value inside such JSON.
    Inside(documents::Reader),
    /// A parameter bound through a wrapper of reylo's around the field's value: `reylo::__private::PgCidr`
    /// declares the parameter's own type, where sqlx would declare another that the server converts into it
    /// with a cast that changes the value, and `MySqlYears` refuses a date MySQL has none of.
    Declared(TokenStream2),
    /// A structured parameter (`::row(…)` or `::rows(…)`): serialized to UTF-8 JSON text and bound
    /// as one parameter via `reylo::__private::json_text`.
    Structured { many: bool },
    /// Decoded and bound through a tuple-struct codec wrapper `W(T)` (`W.0` is `T`): used for
    /// Postgres ranges, multiranges, `"char"`, `xml`, `refcursor`, `jsonpath`, `macaddr8`,
    /// `pg_lsn`, `tid`, `xid`, `cid`, `xid8`, `reg*`, `pg_snapshot`/`txid_snapshot`, `int2vector`,
    /// `oidvector`, `tsvector`, `tsquery`, `ltxtquery`, `geometry`/`geography`, `sparsevec`, and
    /// MySQL `GEOMETRY` and `VECTOR`.
    Codec { ty: TokenStream2, ctor: TokenStream2 },
}

/// Which of pgvector's types a `Leaf::Via` is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    Vector,
    HalfVector,
}

impl Codec {
    /// The wrapper of reylo's the values are decoded and bound through.
    pub fn wrapper(self) -> TokenStream2 {
        match self {
            Codec::Vector => quote!(::reylo::__private::PgVector),
            Codec::HalfVector => quote!(::reylo::__private::PgHalfVector),
        }
    }
}

/// jiff's type `ty`, read and bound through `reylo::__private::Jiff` as the `time` value it converts to.
fn via_jiff(ty: TokenStream2) -> (TokenStream2, Leaf) {
    let codec = quote!(::reylo::__private::Jiff<#ty>);
    (ty, Leaf::Codec { ty: codec, ctor: quote!(::reylo::__private::Jiff) })
}

/// A value as its text, of the kind `of` (`reylo::__private::text`).
fn in_text(of: TokenStream2) -> Leaf {
    let text = quote!(::reylo::__private::text::InText);
    Leaf::Codec { ty: quote!(#text<#of>), ctor: quote!(#text::<#of>::new) }
}

/// Whether `codec` is [`in_text`]'s.
fn is_in_text(codec: &TokenStream2) -> bool {
    codec.to_string().replace(' ', "").starts_with("::reylo::__private::text::InText")
}

/// An enum the module holds, as a column's or a parameter's value: its name in the module (a
/// stand-in until [`Types::finish`] names it), and its values in the database's order.
#[derive(Clone)]
pub struct EnumRef {
    pub ident: Ident,
    pub labels: Vec<String>,
}

/// A column's or a parameter's Rust type: an `Option` where it may be null, a `Vec` for an array.
#[derive(Clone)]
pub enum Shape {
    Leaf { ty: TokenStream2, leaf: Leaf, enumeration: Option<EnumRef> },
    Option(Box<Shape>),
    Vec(Box<Shape>),
    /// An array of any number of dimensions, of what it holds at the innermost: a `Vec` of `reylo::Nested`.
    Nested(Box<Shape>),
    /// A MySQL SET: a `Vec` of its labels, which MySQL sends and takes as one text, joined by commas.
    Set(Box<Shape>),
}

impl Shape {
    /// Whether a column of type `t` and this shape, one value or one that may be null, is bytes or
    /// text that may be a UUID. Not a type Reylo only reads into bytes or text, as a geometry, and not
    /// an array.
    pub fn holds_uuid(&self, t: &Type) -> bool {
        let one = match self {
            Shape::Option(s) => s,
            one => one,
        };
        let Shape::Leaf { ty, enumeration: None, .. } = one else { return false };
        matches!(t.base().kind, Kind::Bytes(_) | Kind::String(_) | Kind::Union(_)) && matches!(ty.to_string().replace(' ', "").as_str(), "::std::vec::Vec<u8>" | "::std::string::String")
    }

    /// The field's type.
    pub fn ty(&self) -> TokenStream2 {
        match self {
            Shape::Leaf { ty, .. } => ty.clone(),
            Shape::Option(s) => {
                let t = s.ty();
                quote!(::core::option::Option<#t>)
            }
            Shape::Vec(s) | Shape::Set(s) => {
                let t = s.ty();
                quote!(::std::vec::Vec<#t>)
            }
            Shape::Nested(s) => {
                let t = s.ty();
                quote!(::std::vec::Vec<::reylo::Nested<#t>>)
            }
        }
    }

    /// The type sqlx decodes the column into.
    pub fn decode_ty(&self) -> TokenStream2 {
        match self {
            Shape::Leaf { ty, leaf: Leaf::Exact, .. } => quote!(::reylo::Exact<#ty>),
            Shape::Leaf { leaf: Leaf::Label, .. } => quote!(::std::string::String),
            Shape::Leaf { leaf: Leaf::Via(codec), .. } => codec.wrapper(),
            Shape::Leaf { leaf: Leaf::Codec { ty, .. } | Leaf::Document(ty), .. } => ty.clone(),
            Shape::Leaf { ty, .. } => ty.clone(),
            Shape::Option(s) => {
                let t = s.decode_ty();
                quote!(::core::option::Option<#t>)
            }
            Shape::Vec(s) => {
                let t = s.decode_ty();
                quote!(::std::vec::Vec<#t>)
            }
            Shape::Nested(_) => self.pg_binary(quote!(v)).0,
            // Whatever the column's collation, as sqlx 0.8 does not read it.
            Shape::Set(_) => quote!(::reylo::Exact<::std::string::String>),
        }
    }

    /// What one value that may be null is decoded into, where the project file asks for its text.
    pub fn nullable_text(&self) -> Option<&TokenStream2> {
        let Shape::Option(one) = self else { return None };
        match &**one {
            Shape::Leaf { leaf: Leaf::Codec { ty, .. }, .. } if is_in_text(ty) => Some(ty),
            _ => None,
        }
    }

    /// The type at the bottom of the shape, inside its `Option`s and `Vec`s, and how it is read and bound.
    pub fn innermost(&self) -> (&TokenStream2, &Leaf) {
        match self {
            Shape::Leaf { ty, leaf, .. } => (ty, leaf),
            Shape::Option(s) | Shape::Vec(s) | Shape::Nested(s) | Shape::Set(s) => s.innermost(),
        }
    }

    /// The decode type of an array's elements, the value's own or inside its `Option`; none for
    /// a value that is no array.
    pub fn element_decode_ty(&self) -> Option<TokenStream2> {
        match self {
            Shape::Vec(element) => Some(element.decode_ty()),
            Shape::Option(s) => s.element_decode_ty(),
            // Its decode type checks its element itself.
            Shape::Leaf { .. } | Shape::Nested(_) | Shape::Set(_) => None,
        }
    }

    /// Whether the value is, or may be, an array of any number of dimensions.
    pub fn nests(&self) -> bool {
        match self {
            Shape::Leaf { .. } | Shape::Set(_) => false,
            Shape::Option(s) | Shape::Vec(s) => s.nests(),
            Shape::Nested(_) => true,
        }
    }

    /// The enum at the bottom of the type, if there is one.
    pub fn enumeration(&self) -> Option<&EnumRef> {
        match self {
            Shape::Leaf { enumeration, .. } => enumeration.as_ref(),
            Shape::Option(s) | Shape::Vec(s) | Shape::Nested(s) | Shape::Set(s) => s.enumeration(),
        }
    }

    /// The codec a vector is bound through, whatever type the crate writes for it.
    pub fn bound_via(&self) -> Option<Codec> {
        match self {
            Shape::Leaf { leaf: Leaf::Via(codec), .. } => Some(*codec),
            Shape::Leaf { .. } => None,
            Shape::Option(s) | Shape::Vec(s) | Shape::Nested(s) | Shape::Set(s) => s.bound_via(),
        }
    }

    /// A text parameter's, borrowed as a `&str`, as the `String` a clause keeps.
    pub fn owned_text(&self) -> Shape {
        match self {
            Shape::Option(s) => Shape::Option(Box::new(s.owned_text())),
            _ => Shape::Leaf { ty: quote!(::std::string::String), leaf: self.innermost().1.clone(), enumeration: None },
        }
    }

    /// Whether the value is one text, or one that may be null.
    pub fn is_text(&self) -> bool {
        match self {
            Shape::Leaf { leaf: Leaf::Codec { ty, .. }, .. } => is_in_text(ty),
            Shape::Leaf { ty, leaf: Leaf::Plain, enumeration: None } => ty.to_string().replace(' ', "") == "::std::string::String",
            Shape::Option(s) => s.is_text(),
            _ => false,
        }
    }

    /// Whether the value is bound inside a wrapper that declares the parameter's own type.
    pub fn declared(&self) -> bool {
        match self {
            Shape::Leaf { leaf, .. } => matches!(leaf, Leaf::Declared(_)),
            Shape::Option(s) | Shape::Vec(s) | Shape::Nested(s) | Shape::Set(s) => s.declared(),
        }
    }

    /// Whether a value of the decode type is already the field's value.
    pub fn decoded_as_is(&self) -> bool {
        match self {
            Shape::Leaf { leaf, .. } => matches!(leaf, Leaf::Plain | Leaf::Composite | Leaf::Json(_) | Leaf::Declared(_)),
            Shape::Option(s) | Shape::Vec(s) => s.decoded_as_is(),
            Shape::Nested(_) | Shape::Set(_) => false,
        }
    }

    /// `v`, of the decode type, as the field's value, inside a function that returns sqlx's
    /// `Result`: a value that is none of a list's values is an error naming the column.
    pub fn decode(&self, v: TokenStream2, column: &str) -> TokenStream2 {
        if self.decoded_as_is() {
            return v;
        }
        match self {
            Shape::Leaf { leaf: Leaf::Exact, .. } => quote!(#v.0),
            Shape::Leaf { leaf: Leaf::Via(_), .. } => quote!(::core::convert::From::from(#v.0)),
            Shape::Leaf { leaf: Leaf::Codec { .. }, .. } => quote!(#v.0),
            Shape::Leaf { ty, leaf: Leaf::Document(_), .. } => in_json(ty, quote!(#v.0)),
            Shape::Leaf { ty, leaf: Leaf::Label, .. } => quote!(::reylo::__private::from_label::<#ty>(&#v, #column)?),
            Shape::Leaf { .. } => v,
            Shape::Option(s) => {
                let inner = s.decode(quote!(v), column);
                quote!(match #v { ::core::option::Option::Some(v) => ::core::option::Option::Some(#inner), ::core::option::Option::None => ::core::option::Option::None })
            }
            Shape::Vec(s) => {
                let inner = s.decode(quote!(v), column);
                quote!({ let mut out = ::std::vec::Vec::new(); for v in #v { out.push(#inner); } out })
            }
            Shape::Nested(_) => self.pg_binary(v).1,
            Shape::Set(s) => {
                let inner = if s.decoded_as_is() { quote!(::std::string::String::from(v)) } else { s.decode(quote!(v), column) };
                quote!({ let mut out = ::std::vec::Vec::new(); for v in ::reylo::__private::set_labels(&#v.0) { out.push(#inner); } out })
            }
        }
    }

    /// The value sqlx binds for `v`, a reference to the field's value: a list's value is bound as
    /// the text it is.
    pub fn encode(&self, v: TokenStream2) -> TokenStream2 {
        self.encode_leaves(v, &encode_leaf_default)
    }

    /// `v`, a reference to a value of this shape, with `f` given each value at the bottom by
    /// reference, as a value to bind.
    pub fn encode_leaves(&self, v: TokenStream2, f: &dyn Fn(&Leaf, &TokenStream2, TokenStream2) -> TokenStream2) -> TokenStream2 {
        match self {
            Shape::Leaf { ty, leaf, .. } => f(leaf, ty, v),
            Shape::Option(s) => {
                let inner = s.encode_leaves(quote!(v), f);
                quote!(match #v { ::core::option::Option::Some(v) => ::core::option::Option::Some(#inner), ::core::option::Option::None => ::core::option::Option::None })
            }
            Shape::Vec(s) => {
                let inner = s.encode_leaves(quote!(v), f);
                quote!((#v).iter().map(|v| #inner).collect::<::std::vec::Vec<_>>())
            }
            Shape::Nested(s) => {
                let inner = s.encode_leaves(quote!(v), f);
                quote!(::reylo::__private::BindNested(::reylo::__private::nest_ref(#v, &mut |v| #inner)))
            }
            Shape::Set(s) => {
                let inner = s.encode_leaves(quote!(v), f);
                quote!(::reylo::__private::set_text((#v).iter().map(|v| #inner)))
            }
        }
    }

    /// `v`, an owned value of this shape, with `f` applied to each value at the bottom.
    pub fn map_leaves(&self, v: TokenStream2, f: &dyn Fn(TokenStream2) -> TokenStream2) -> TokenStream2 {
        match self {
            Shape::Leaf { .. } => f(v),
            Shape::Option(s) => {
                let inner = s.map_leaves(quote!(v), f);
                quote!(match #v { ::core::option::Option::Some(v) => ::core::option::Option::Some(#inner), ::core::option::Option::None => ::core::option::Option::None })
            }
            Shape::Vec(s) | Shape::Set(s) => {
                let inner = s.map_leaves(quote!(v), f);
                quote!(#v.into_iter().map(|v| #inner).collect::<::std::vec::Vec<_>>())
            }
            Shape::Nested(s) => {
                let inner = s.map_leaves(quote!(v), f);
                quote!(::reylo::__private::nest(#v, &mut |v| #inner))
            }
        }
    }

    /// The type implementing `reylo::__private::PgBinary` used to decode a value of this shape
    /// inside a Postgres binary composite record or range, and an expression converting `v` from
    /// that type into `self.ty()`.
    pub fn pg_binary(&self, v: TokenStream2) -> (TokenStream2, TokenStream2) {
        match self {
            Shape::Leaf { ty, leaf, enumeration } => match leaf {
                Leaf::Codec { ty: w, .. } => (w.clone(), quote!(#v.0)),
                Leaf::Via(codec) => (codec.wrapper(), quote!(::core::convert::From::from(#v.0))),
                Leaf::Document(document) => (document.clone(), in_json(ty, quote!(#v.0))),
                Leaf::Json(Some(inner)) => (quote!(::reylo::__private::PgBinaryJson<#inner>), in_json(ty, quote!(#v.0))),
                _ if enumeration.is_some() => (quote!(::reylo::__private::PgBinaryEnum<#ty>), quote!(#v.0)),
                _ => (ty.clone(), v),
            },
            Shape::Vec(inner) => match inner.as_ref() {
                Shape::Option(el) => {
                    let (el_ty, el_unwrap) = el.pg_binary(quote!(e));
                    let mapped = if el_unwrap.to_string() == "e" {
                        quote!(#v.0)
                    } else {
                        quote!(#v.0.into_iter().map(|opt| opt.map(|e| #el_unwrap)).collect::<::std::vec::Vec<_>>())
                    };
                    (quote!(::reylo::__private::PgBinaryOptArray<#el_ty>), mapped)
                }
                _ => {
                    let (el_ty, el_unwrap) = inner.pg_binary(quote!(e));
                    let mapped = if el_unwrap.to_string() == "e" {
                        quote!(#v.0)
                    } else {
                        quote!(#v.0.into_iter().map(|e| #el_unwrap).collect::<::std::vec::Vec<_>>())
                    };
                    (quote!(::reylo::__private::PgBinaryArray<#el_ty>), mapped)
                }
            },
            Shape::Nested(inner) => {
                let (element, codec) = match inner.as_ref() {
                    Shape::Option(element) => (element.as_ref(), quote!(PgOptNested)),
                    element => (element, quote!(PgNested)),
                };
                let (ty, unwrapped) = element.pg_binary(quote!(e));
                let mapped = match (inner.as_ref(), unwrapped.to_string() == "e") {
                    (_, true) => quote!(#v.0),
                    (Shape::Option(_), false) => quote!(::reylo::__private::nest(#v.0, &mut |e: ::core::option::Option<#ty>| e.map(|e| #unwrapped))),
                    (_, false) => quote!(::reylo::__private::nest(#v.0, &mut |e: #ty| #unwrapped)),
                };
                let known = element.decode_ty();
                (quote!(::reylo::__private::#codec<#ty, #known>), mapped)
            }
            Shape::Set(_) => unreachable!("a SET is MySQL's"),
            Shape::Option(inner) => {
                let (inner_ty, inner_unwrap) = inner.pg_binary(quote!(o));
                let mapped = if inner_unwrap.to_string() == "o" {
                    v
                } else {
                    quote!(#v.map(|o| #inner_unwrap))
                };
                (inner_ty, mapped)
            }
        }
    }

    /// The type at the bottom of `written`, a type the crate wrote for a value of this shape: the
    /// `X` of `Option<X>` where this is an `Option`, and of `Vec<X>` where it is a `Vec`.
    pub fn leaf_of(&self, written: &syn::Type, name: &str) -> syn::Result<syn::Type> {
        match self {
            Shape::Leaf { .. } => Ok(written.clone()),
            Shape::Option(s) => s.leaf_of(&generic_arg(written, "Option", name, "may be null: write its type as `Option<…>`")?, name),
            Shape::Vec(s) => s.leaf_of(&generic_arg(written, "Vec", name, "is an array: write its type as `Vec<…>`")?, name),
            Shape::Nested(s) => {
                let hint = "is an array of any number of dimensions: write its type as `Vec<reylo::Nested<…>>`";
                s.leaf_of(&generic_arg(&generic_arg(written, "Vec", name, hint)?, "Nested", name, hint)?, name)
            }
            Shape::Set(s) => s.leaf_of(&generic_arg(written, "Vec", name, "is a SET: write its type as `Vec<…>`")?, name),
        }
    }
}

/// A field's JSON of the type `ty`, which is sqlx's `Json` around `value`, and on tokio-postgres the value itself.
fn in_json(ty: &TokenStream2, value: TokenStream2) -> TokenStream2 {
    let sqlx = quote!(::reylo::sqlx::types::Json).to_string();
    if ty.to_string().starts_with(&sqlx) { quote!(::reylo::sqlx::types::Json(#value)) } else { value }
}

/// The narrowest integer that holds every one of `integers`, each its bits and whether it is unsigned: one of 64
/// bits at most.
fn holding(integers: impl Iterator<Item = (u32, bool)> + Clone) -> Option<IntegerType> {
    let unsigned = integers.clone().all(|(_, unsigned)| unsigned);
    // An unsigned one beside a signed one needs a bit for the sign.
    let bits = integers.map(|(bits, un)| if un && !unsigned { bits + 1 } else { bits }).max()?;
    let bits = [8, 16, 32, 64].into_iter().find(|width| bits <= *width)?;
    Some(IntegerType { bits: Some(bits), unsigned, ..IntegerType::default() })
}

/// Whether MySQL cuts a value of `t` to what the cast `written` holds: a text or bytes only where it writes a
/// length, since one of a `text` is a `char` of any.
pub(crate) fn cuts(t: &Type, written: &str) -> bool {
    !matches!(t.kind, Kind::String(_) | Kind::Bytes(_)) || written.contains('(')
}

/// Whether `t` is a value of a MySQL `YEAR` column, which its bounds say, and not of a function such as `year(d)`,
/// whose year may be any.
pub(crate) fn is_year_column(t: &Type) -> bool {
    matches!(&t.kind, Kind::Integer(i) if i.bounds != Bounds::default()) && t.label.as_deref() == Some("year")
}

/// Default encoding for a leaf value `v` (a reference to the field's value).
fn encode_leaf_default(leaf: &Leaf, ty: &TokenStream2, v: TokenStream2) -> TokenStream2 {
    match leaf {
        Leaf::Label => quote!(<#ty as ::reylo::Enum>::label(*#v)),
        Leaf::Via(codec) => {
            let wrapper = codec.wrapper();
            quote!(#wrapper((#v).to_vec()))
        }
        Leaf::Declared(wrapper) => quote!(#wrapper(::core::clone::Clone::clone(#v))),
        Leaf::Codec { ctor, .. } => quote!(#ctor(::core::clone::Clone::clone(#v))),
        Leaf::Structured { .. } => quote!(::reylo::__private::json_text(#v)),
        _ => quote!(::core::clone::Clone::clone(#v)),
    }
}

/// How a parameter's JSON is checked as it is written, where its type doesn't hold what the statement says of it.
pub(crate) struct JsonCheck {
    name: String,
    of: Checks,
}

enum Checks {
    /// Against the parameter's own JSON Schema, by the item that holds it.
    Schema(Ident),
    /// Each member by its `reylo::__private::Rule`, and the row by its `reylo::__private::Form`, of one row or
    /// `many`.
    Members { many: bool, form: TokenStream2, rules: Vec<TokenStream2> },
}

impl JsonCheck {
    /// What is bound for `v`, a reference to the parameter's value, a document as `json` around it.
    pub fn value(&self, v: TokenStream2, json: &TokenStream2) -> TokenStream2 {
        let name = &self.name;
        match &self.of {
            Checks::Schema(schema) => quote!(#json(::reylo::__private::checked(#name, &#schema, #v))),
            Checks::Members { many, form, rules } => quote!(::reylo::__private::held_rows(#name, #many, &#form, &[#(#rules),*], #v)),
        }
    }
}

/// Whether the Rust type generated for a value of `schema` holds each of its rules by itself.
fn holds(schema: &serde_json::Value) -> bool {
    let serde_json::Value::Object(m) = schema else { return *schema == serde_json::Value::Bool(true) };
    let kinds = match m.get("type") {
        Some(serde_json::Value::Array(kinds)) => kinds.iter().filter_map(|k| k.as_str()).collect(),
        kind => kind.and_then(|k| k.as_str()).into_iter().collect::<Vec<_>>(),
    };
    // No Rust type holds a null alone.
    let kinds: Vec<&str> = kinds.into_iter().filter(|k| *k != "null").collect();
    let named = m.get("properties").and_then(|p| p.as_object()).filter(|p| !p.is_empty());
    m.iter().all(|(key, rule)| match key.as_str() {
        "$schema" | "$comment" | "title" | "description" | "examples" | "deprecated" | "readOnly" | "writeOnly" => true,
        "type" => kinds.len() == 1,
        "format" => kinds == ["integer"] && matches!(rule.as_str(), Some("int8" | "uint8" | "int16" | "uint16" | "int32" | "uint32" | "int64" | "uint64")),
        // A key that is no Rust name, or two that read as one, leave the object any JSON.
        "properties" if kinds == ["object"] => {
            let mut idents = BTreeSet::new();
            named.into_iter().flatten().all(|(key, of)| holds(of) && json_key_ident(key).is_some_and(|ident| idents.insert(ident.to_string())))
        }
        "required" => named.is_some() && kinds == ["object"],
        "items" => kinds == ["array"] && holds(rule),
        "additionalProperties" if kinds == ["object"] => match rule {
            serde_json::Value::Bool(allowed) => *allowed || named.is_some(),
            of => named.is_none() && holds(of),
        },
        _ => false,
    })
}

/// `X` in `written` as `Outer<X>`, or the error that says how to write it.
fn generic_arg(written: &syn::Type, outer: &str, name: &str, hint: &str) -> syn::Result<syn::Type> {
    if let syn::Type::Path(p) = written {
        if let Some(last) = p.path.segments.last().filter(|s| s.ident == outer) {
            if let syn::PathArguments::AngleBracketed(args) = &last.arguments {
                if let [syn::GenericArgument::Type(inner)] = args.args.iter().collect::<Vec<_>>()[..] {
                    return Ok(inner.clone());
                }
            }
        }
    }
    Err(syn::Error::new_spanned(written, format!("{name} {hint}")))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    Column,
    Param,
    /// A field inside a generated `::row(…)` or `::rows(…)` struct: owned values serialized as JSON.
    StructField,
    /// A value inside JSON the statement builds.
    Inside,
}

/// Where a type stands: `path`, which an error names and the types written for it are named after
/// (`posts_item`), and `name`, the same with each list's elements in the singular (`post`), which is
/// their name where no other item has it.
struct Place {
    name: String,
    path: String,
    /// Whether `name` is singular already, as in a list of lists, whose name is made so once.
    one: bool,
}

impl Place {
    fn new(label: &str) -> Place {
        Place { name: label.into(), path: label.into(), one: false }
    }

    /// One element of the list that stands here.
    fn element(&self) -> Place {
        Place { name: if self.one { self.name.clone() } else { names::singular(&self.name) }, path: self.path.clone(), one: true }
    }

    /// One element of the JSON list that stands here.
    fn item(&self) -> Place {
        Place { path: format!("{}_item", self.path), ..self.element() }
    }

    /// A field of a composite type or a table's row, named after the field, and after its type too where
    /// another item has that name.
    fn field(of: &Type, name: &str) -> Place {
        let of = of.label.as_deref().filter(|of| *of != "record").map(|of| unquoted(qualified(of).1));
        Place { name: name.into(), path: of.map_or_else(|| name.into(), |of| format!("{of}_{name}")), one: false }
    }

    /// The value of `key` in the object that stands here.
    fn inside(&self, key: &str) -> Place {
        Place { name: format!("{}_{key}", self.name), path: format!("{}_{key}", self.path), one: false }
    }
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.path)
    }
}

/// An item the module holds, waiting for its name: its stand-in, the name it takes where no other
/// item wants it, the one it takes where another does, and for one element of a list, the singular
/// it takes instead where no other item has that name.
#[derive(Clone)]
struct Named {
    stand_in: Ident,
    base: String,
    fallback: String,
    singular: Option<String>,
}

#[derive(Clone)]
struct Composite {
    ident: Ident,
    serialize: bool,
    compares: bool,
    /// Its fields: the key, the Rust name and the type of each.
    fields: Vec<(String, Ident, TokenStream2)>,
    /// Whether a structured parameter has needed its wire serializer, and a document its reader.
    wired: bool,
    read: bool,
}

/// A Postgres enum type a generated file declares once, in its schema's module, for every query
/// of the file that reads or binds it.
#[derive(Clone)]
pub struct SharedEnum {
    /// The type, as `public.mood`.
    pub qualified: String,
    /// The schema's module and the enum's name in it.
    pub schema: String,
    pub name: String,
    /// The enum and its impls, under its name.
    pub tokens: TokenStream2,
}

/// The items a statement's types need, named.
pub struct Finished {
    pub items: Vec<TokenStream2>,
    pub shared: Vec<SharedEnum>,
    /// Whether any generated `::row`/`::rows` struct holds a pgvector `vector` or `halfvec`.
    pub vector_wire: bool,
    pub halfvec_wire: bool,
    names: HashMap<String, Ident>,
}

impl Finished {
    /// Whether an item has the name.
    pub fn has(&self, name: &str) -> bool {
        self.names.values().any(|ident| ident == name)
    }

    /// `tokens` with every stand-in for an item's name replaced by its name.
    pub fn named(&self, tokens: TokenStream2) -> TokenStream2 {
        tokens
            .into_iter()
            .map(|tree| match tree {
                TokenTree::Ident(ident) => match self.names.get(&ident.to_string()) {
                    Some(name) => TokenTree::Ident(Ident::new(&name.to_string(), ident.span())),
                    None => TokenTree::Ident(ident),
                },
                TokenTree::Group(group) => {
                    let mut inner = proc_macro2::Group::new(group.delimiter(), self.named(group.stream()));
                    inner.set_span(group.span());
                    TokenTree::Group(inner)
                }
                other => other,
            })
            .collect()
    }
}

/// The Rust types of one statement, and the items they need: an enum per database enum, a struct
/// per JSON object the statement builds.
#[derive(Clone)]
pub struct Types {
    dialect: Dialect,
    options: Options,
    jiff: bool,
    /// Whether a duration is jiff's too ([`Features::sqlx_durations`]).
    jiff_durations: bool,
    /// The crates the project file asks for, for the error where one's feature is off.
    codecs: RustCodecs,
    /// Whether a Postgres array is typed with any number of dimensions.
    nested_arrays: bool,
    span: Span,
    /// Whether a Postgres enum type is declared once for a whole generated file, rather than here.
    shared: bool,
    items: Vec<TokenStream2>,
    shared_enums: Vec<SharedEnum>,
    /// Each enum already written, by its type (`type:public.mood`) or its values (`list:…`).
    enums: HashMap<String, EnumRef>,
    /// Each Postgres composite already written, keyed by its label and fields.
    composites: HashMap<String, Composite>,
    /// Each object of a JSON Schema already written, by where it stands and its schema.
    objects: HashMap<String, Ident>,
    /// The composites a document holds as a struct of its own.
    apart: BTreeSet<String>,
    /// Each generated hidden Postgres codec wrapper already written, by key → wrapper ident.
    codec_wrappers: HashMap<String, Ident>,
    named: Vec<Named>,
    /// Whether every type written so far has a serde form, so the row can derive `Serialize`.
    pub serialize: bool,
    /// Whether every type written so far has `==`, so the row can derive `PartialEq`.
    pub compares: bool,
    vector_wire: bool,
    halfvec_wire: bool,
}

impl Types {
    pub fn new(dialect: Dialect, options: Options, span: Span, shared: bool) -> Types {
        Self::with_features(dialect, options.into(), span, shared)
    }

    pub(crate) fn with_features(dialect: Dialect, features: Features, span: Span, shared: bool) -> Types {
        let Features { options, jiff, sqlx_durations, codecs, nested_arrays } = features;
        let nested_arrays = nested_arrays && dialect == Dialect::Postgres;
        Types { dialect, options, jiff, jiff_durations: jiff && !sqlx_durations, codecs, nested_arrays, span, shared, items: Vec::new(), shared_enums: Vec::new(), enums: HashMap::new(), composites: HashMap::new(), objects: HashMap::new(), apart: BTreeSet::new(), codec_wrappers: HashMap::new(), named: Vec::new(), serialize: true, compares: true, vector_wire: false, halfvec_wire: false }
    }

    /// The items, each named: a name another item, `Row`, `Params`, `Query` or one of `taken` (the
    /// names the crate's own items in the module have) would also take is the item's fallback
    /// (`PublicMood`, `KindValues`, `AuthorObject`), and two fallbacks that meet are an error. Then
    /// one element of a list takes its singular (`Post` for `PostsItem`) where no item has that name
    /// or wants it too, and it hides none of the prelude's, so a singular never renames another item.
    pub fn finish(self, taken: &BTreeSet<String>) -> syn::Result<Finished> {
        let mut reserved: BTreeSet<String> = taken.clone();
        reserved.extend(["Row", "Params", "Query"].map(String::from));
        let mut wanted: HashMap<&str, usize> = HashMap::new();
        for n in &self.named {
            *wanted.entry(n.base.as_str()).or_default() += 1;
        }
        let mut given: BTreeMap<&str, &Named> = BTreeMap::new();
        for n in &self.named {
            let name = if wanted[n.base.as_str()] == 1 && !reserved.contains(&n.base) { &n.base } else { &n.fallback };
            if reserved.contains(name) || given.contains_key(name.as_str()) {
                return Err(syn::Error::new(self.span, format!("two of the types this statement needs would both be named {name}: give one of its columns or parameters another name with `as`")));
            }
            given.insert(name, n);
        }
        let mut singulars: HashMap<&str, usize> = HashMap::new();
        for s in self.named.iter().filter_map(|n| n.singular.as_deref()) {
            *singulars.entry(s).or_default() += 1;
        }
        let names = given
            .iter()
            .map(|(&name, n)| {
                let free = |s: &&str| singulars[s] == 1 && !reserved.contains(*s) && !given.contains_key(s) && !names::in_prelude(s);
                (n.stand_in.to_string(), format_ident!("{}", n.singular.as_deref().filter(free).unwrap_or(name)))
            })
            .collect();
        let finished = Finished { items: Vec::new(), shared: Vec::new(), vector_wire: self.vector_wire, halfvec_wire: self.halfvec_wire, names };
        let items = self.items.into_iter().map(|t| finished.named(t)).collect();
        Ok(Finished { items, shared: self.shared_enums, ..finished })
    }

    /// A column's Rust type, `Option` where it may be null.
    pub fn column(&mut self, t: &Type, nullable: bool, label: &str) -> syn::Result<Shape> {
        let shape = self.value(t, &Place::new(label), Use::Column)?;
        Ok(if nullable { Shape::Option(Box::new(shape)) } else { shape })
    }

    /// A parameter's Rust type, `Option` where it may be null; text is borrowed, a `&'a str`.
    pub fn param(&mut self, t: &Type, nullable: bool, label: &str) -> syn::Result<(Shape, bool)> {
        // Whether the row derives `Serialize` turns on its columns alone.
        let (serialize, compares) = (self.serialize, self.compares);
        let (shape, borrowed) = if self.is_string(t) {
            (Shape::Leaf { ty: quote!(&'a str), leaf: Leaf::Plain, enumeration: None }, true)
        } else {
            match self.param_value(t, label)? {
                Shape::Leaf { leaf, enumeration: None, .. } if self.text_kind(t).is_some() => (Shape::Leaf { ty: quote!(&'a str), leaf, enumeration: None }, true),
                shape => (shape, false),
            }
        };
        (self.serialize, self.compares) = (serialize, compares);
        Ok((if nullable { Shape::Option(Box::new(shape)) } else { shape }, borrowed))
    }

    fn param_value(&mut self, t: &Type, label: &str) -> syn::Result<Shape> {
        // A structured parameter (`::row(…)` or `::rows(…)`): an unlabeled `Kind::Struct`, or an
        // unlabeled array of one, serialized to JSON text and bound as one parameter.
        if t.label.is_none() && self.dialect != Dialect::Clickhouse {
            match &t.kind {
                Kind::Struct(s) => {
                    let ident = self.row_struct(s, label)?;
                    return Ok(Shape::Leaf { ty: quote!(#ident), leaf: Leaf::Structured { many: false }, enumeration: None });
                }
                Kind::Array(a) if a.element.ty.label.is_none() => {
                    if let Kind::Struct(s) = &a.element.ty.kind {
                        let ident = self.row_struct(s, &names::singular(label))?;
                        return Ok(Shape::Leaf { ty: quote!(::std::vec::Vec<#ident>), leaf: Leaf::Structured { many: true }, enumeration: None });
                    }
                }
                _ => {}
            }
        }
        self.value(t, &Place::new(label), Use::Param)
    }

    /// Whether a parameter of `t` is text, or a plain array of it, whose field the crate declares may
    /// hold a Reylo enum, bound as its label: each is bound as a `String`.
    pub(crate) fn takes_label(&self, t: &Type) -> bool {
        if self.is_string(t) {
            return true;
        }
        match &t.kind {
            Kind::Array(a) => self.plain_array(t) && self.is_string(&a.element.ty),
            _ => false,
        }
    }

    /// Whether the type's values are text, so that a parameter of it takes a `&str`.
    fn is_string(&self, t: &Type) -> bool {
        match (&t.kind, self.dialect) {
            // Postgres's single-byte internal `"char"` (OID 18) and `citext` bind through their
            // own codecs (`PgChar`, `PgCiText`), not `TEXT`, so `"char"` keeps OID 18 and `citext`
            // keeps case-insensitive operator resolution (`citext_eq` rather than `texteq`).
            (_, Dialect::Clickhouse) => t.label.as_deref() == Some("String") && matches!(t.kind, Kind::String(_)),
            (Kind::String(_), Dialect::Postgres) if t.label.as_deref() == Some("char") || t.label.as_deref().map(bare) == Some("citext") => false,
            (Kind::String(_), _) => true,
            // A list of one text value stays text; a list of more is an enum, a Postgres enum type too.
            (Kind::Enum(e) | Kind::Literal(e), _) => e.values.len() < 2 && !self.is_postgres_enum(t) && self.is_string(&e.ty),
            (Kind::Union(_), Dialect::Sqlite) => t.label.as_deref().is_some_and(|n| !is_bool(n) && affinity(n) == Affinity::Text),
            _ => false,
        }
    }

    fn value(&mut self, t: &Type, label: &Place, at: Use) -> syn::Result<Shape> {
        // A level the statement builds over an array (`array_agg(tags)`) is another dimension of it.
        if let Kind::Array(a) = &t.kind {
            let holds = &a.element.ty;
            if self.nests(t) && holds.label == t.label && matches!(holds.kind, Kind::Array(_)) {
                return self.value(holds, label, at);
            }
        }
        if self.dialect == Dialect::Clickhouse {
            return self.clickhouse(t, label, at);
        }
        if at == Use::Inside {
            return self.inside(t, label);
        }
        if let Kind::JsonEncoded(document) = &t.kind {
            return self.document(document, label);
        }
        if at == Use::StructField && t.label.is_none() {
            if let Kind::Struct(s) = &t.kind {
                let ident = self.row_struct(s, &label.path)?;
                return Ok(Shape::Leaf { ty: quote!(#ident), leaf: Leaf::Plain, enumeration: None });
            }
        }
        // Postgres composites, table rows, and anonymous `ROW(…)` records (everything `Kind::Struct`
        // except pg_catalog's geometric types and unlabeled `::row(…)` structured parameters above).
        if self.dialect == Dialect::Postgres && !matches!(t.label.as_deref(), Some("point" | "line" | "lseg" | "box" | "path" | "polygon" | "circle")) {
            match &t.kind {
                Kind::Struct(s) => {
                    let ident = self.pg_composite(t, s, label)?;
                    return Ok(Shape::Leaf { ty: quote!(#ident), leaf: Leaf::Composite, enumeration: None });
                }
                Kind::Range(r) => return self.pg_range(t, &r.subtype, label),
                Kind::Multirange(r) => return self.pg_multirange(t, &r.subtype, label, at),
                _ => {}
            }
        }
        if let Kind::Array(a) = &t.kind {
            if self.plain_array(t) {
                if (at != Use::Column || !self.nested_arrays && !self.on_tokio()) && self.of_whole_arrays(t) {
                    // The array type's own name, in quotes where it needs them.
                    let array = t.label.as_deref().unwrap_or_default();
                    if at == Use::Column {
                        return Err(syn::Error::new(self.span, format!("{label} is {array}, an array of a domain over an array, which is an array of arrays: set `allow_nested_arrays: true` in .reylo.yaml to read it, or cast it to `text` where it's selected")));
                    }
                    let instead = if at == Use::Param { format!("pass it as text, `:{label}::text::{array}`") } else { format!("declare it `text`, and cast it where the statement reads it, `{label}::{array}`") };
                    return Err(syn::Error::new(self.span, format!("{label} is {array}, an array of a domain over an array, which can't be sent as it is: {instead}")));
                }
                let element = self.value(&a.element.ty, &label.element(), at)?;
                // A standalone array parameter's elements are never NULL, as TypeScript's are not:
                // a NULL element in `<> all(…)` or `not in (…)` matches no row. Inside a
                // `::row`/`::rows` struct (`Use::StructField`), the member models a column value
                // whose array may hold NULL elements.
                let nullable = a.element.nullable && at != Use::Param;
                let element = Box::new(if nullable { Shape::Option(Box::new(element)) } else { element });
                return Ok(if self.nests(t) { Shape::Nested(element) } else { Shape::Vec(element) });
            }
        }
        if self.is_set(t) {
            return Ok(Shape::Set(Box::new(match self.set_labels(t) {
                Some(labels) => {
                    let reference = self.list_enum(&labels, &label.element());
                    Shape::Leaf { ty: { let i = &reference.ident; quote!(#i) }, leaf: Leaf::Label, enumeration: Some(reference) }
                }
                // One whose labels the statement or the catalog hides.
                None => Shape::Leaf { ty: quote!(::std::string::String), leaf: Leaf::Plain, enumeration: None },
            })));
        }
        // Inside a `::row`/`::rows` struct, a JSON member is already serialized as JSON: its inner
        // schema type (or `serde_json::Value`) directly, with no `sqlx::types::Json` wrapper.
        if at == Use::StructField {
            if let Kind::Json(j) = &t.kind {
                let shape = match j.schema.as_ref().and_then(|s| self.schema_parts(s, label).transpose()).transpose()? {
                    Some((ty, true)) => Shape::Option(Box::new(Shape::Leaf { ty, leaf: Leaf::Json(None), enumeration: None })),
                    Some((ty, false)) => Shape::Leaf { ty, leaf: Leaf::Json(None), enumeration: None },
                    None => Shape::Leaf { ty: quote!(::reylo::serde_json::Value), leaf: Leaf::Json(None), enumeration: None },
                };
                return Ok(shape);
            }
        }
        // pgvector's `vector`, `halfvec` and `sparsevec`, in whatever schema the extension was
        // created in, read and bound through reylo's own codecs.
        if self.dialect == Dialect::Postgres && matches!(t.kind, Kind::Array(_)) {
            match t.label.as_deref().map(bare) {
                Some("vector") => {
                    self.serialize = false;
                    return Ok(Shape::Leaf { ty: self.pgvector(Codec::Vector, &label.path)?, leaf: Leaf::Via(Codec::Vector), enumeration: None });
                }
                Some("halfvec") => {
                    self.serialize = false;
                    return Ok(Shape::Leaf { ty: self.pgvector(Codec::HalfVector, &label.path)?, leaf: Leaf::Via(Codec::HalfVector), enumeration: None });
                }
                Some("sparsevec") => {
                    return Ok(Shape::Leaf {
                        ty: quote!(::std::string::String),
                        leaf: Leaf::Codec { ty: quote!(::reylo::__private::PgSparseVec), ctor: quote!(::reylo::__private::PgSparseVec) },
                        enumeration: None,
                    });
                }
                _ => {}
            }
        }
        if let Some(e) = t.list() {
            if self.is_postgres_enum(t) {
                let reference = self.postgres_enum(t)?;
                return Ok(Shape::Leaf { ty: { let i = &reference.ident; quote!(#i) }, leaf: Leaf::Plain, enumeration: Some(reference) });
            }
            // A list of text values a CHECK, a MySQL ENUM or the statement names (`case … then 'a'
            // else 'b' end`): an enum read from its text. A single value, as a literal column, is text.
            if self.is_text_list(&e.ty) && e.values.len() >= 2 {
                let values: Vec<String> = e.texts().map(String::from).collect();
                let reference = self.list_enum(&values, label);
                return Ok(Shape::Leaf { ty: { let i = &reference.ident; quote!(#i) }, leaf: Leaf::Label, enumeration: Some(reference) });
            }
        }
        if let Some(of) = self.text_kind(t) {
            return Ok(Shape::Leaf { ty: quote!(::std::string::String), leaf: in_text(of), enumeration: None });
        }
        let (ty, leaf) = match self.dialect {
            Dialect::Postgres => self.postgres(t, label)?,
            Dialect::Sqlite => self.sqlite(t, label, at)?,
            Dialect::Mysql => self.mysql(t, label)?,
            // The pages of SQL Server's oldest collations, whose text the driver reads as none it knows.
            Dialect::Sqlserver if at == Use::Column && matches!(&t.kind, Kind::String(text) if text.encoding.as_deref().is_some_and(|page| page.starts_with("IBM"))) => {
                return Err(self.unsupported(&label.path, t, "tiberius reads no text of its code page: select it as `cast(x as nvarchar(max))`"));
            }
            Dialect::Sqlserver => self.sqlserver(t, label)?,
            Dialect::Clickhouse => unreachable!("its types are read above"),
        };
        let leaf = match (at, leaf) {
            (Use::Param, Leaf::Plain) if self.dialect == Dialect::Postgres && !self.on_tokio() && t.label.as_deref() == Some("cidr") => Leaf::Declared(quote!(::reylo::__private::PgCidr)),
            // MySQL takes a date of a year past its own for another value, with no error.
            (Use::Param, Leaf::Plain) if self.dialect == Dialect::Mysql && matches!(t.kind, Kind::Date(_) | Kind::DateTime(_) | Kind::Instant(_)) => Leaf::Declared(quote!(::reylo::__private::MySqlYears)),
            (Use::Param | Use::StructField, Leaf::Exact) => Leaf::Plain,
            // Which holds sqlx's own decoders to the value. Reylo reads every value itself on tokio-postgres.
            (_, Leaf::Exact) if self.on_tokio() => Leaf::Plain,
            (_, other) => other,
        };
        Ok(Shape::Leaf { ty, leaf, enumeration: None })
    }

    /// The kind of text a value of `t` is (`reylo::__private::text`), where the project file asks for a `String` of
    /// it: with the digits of a second the text always has, as TypeScript's, or 255 for those it needs.
    fn text_kind(&self, t: &Type) -> Option<TokenStream2> {
        let codecs = &self.codecs;
        let (asked, name) = match &t.kind {
            Kind::Enum(e) | Kind::Literal(e) => return self.text_kind(&e.ty),
            Kind::Decimal(_) => (codecs.decimal == Some(RustDecimal::String), "Decimal"),
            Kind::Date(_) => (codecs.date.is_some(), "Date"),
            Kind::Time(time) => (codecs.time.is_some(), if time.offset { "TimeTz" } else { "Time" }),
            Kind::DateTime(_) => (codecs.datetime.is_some(), "DateTime"),
            Kind::Instant(_) => (codecs.instant.is_some(), "Instant"),
            Kind::ZonedDateTime(_) => (codecs.zoned_datetime.is_some(), "Zoned"),
            Kind::Duration(_) => (codecs.duration.is_some(), if self.dialect == Dialect::Mysql { "Span" } else { "Interval" }),
            _ => return None,
        };
        let digits = match (name, self.dialect) {
            ("Decimal" | "Date" | "TimeTz" | "Interval", _) => None,
            ("Time", Dialect::Postgres) => Some(255),
            // Six, so that two of them sort as their texts do.
            (_, Dialect::Postgres) => Some(6),
            _ => Some(t.second_digits().map_or(255, |digits| digits as u8)),
        };
        let (of, digits) = (format_ident!("{name}"), digits.map(proc_macro2::Literal::u8_unsuffixed));
        let digits = digits.map(|digits| quote!(<#digits>));
        asked.then(|| quote!(::reylo::__private::text::#of #digits))
    }

    fn is_set(&self, t: &Type) -> bool {
        self.dialect == Dialect::Mysql && t.label.as_deref() == Some("set") && matches!(t.kind, Kind::Array(_))
    }

    /// Whether a list's values are text, which a Rust enum can stand for.
    fn is_text_list(&self, base: &Type) -> bool {
        match &base.kind {
            Kind::String(_) => true,
            Kind::Enum(e) | Kind::Literal(e) => self.is_text_list(&e.ty),
            Kind::Union(_) => self.dialect == Dialect::Sqlite && self.is_string(base),
            _ => false,
        }
    }

    /// Whether each element of an array is a whole array of its own, as of a domain over an array type: a level a
    /// statement builds over an array bears that array's own name.
    fn of_whole_arrays(&self, t: &Type) -> bool {
        let Kind::Array(a) = &t.kind else { return false };
        let element = &a.element.ty;
        t.label.is_some() && self.plain_array(t) && element.label.is_some() && matches!(element.kind, Kind::Array(_)) && self.plain_array(element) && element.label != t.label
    }

    /// Whether a plain array has any number of dimensions. One of JSON has one, whatever the project says: a
    /// document that is an array can't be told from another.
    fn nests(&self, t: &Type) -> bool {
        let Kind::Array(a) = &t.kind else { return false };
        self.nested_arrays && t.label.is_some() && self.plain_array(t) && !matches!(a.element.ty.kind, Kind::Json(_) | Kind::JsonEncoded(_))
    }

    /// An array sqlx decodes as a `Vec` of its elements: one the statement builds, or a Postgres
    /// array type (`_int4`); not a type that is an array only in its values, as pgvector's `vector`.
    pub(crate) fn plain_array(&self, t: &Type) -> bool {
        match t.label.as_deref() {
            None => true,
            // `_int4`, and `public."_ResourceKind"` for a type whose name is quoted.
            Some(name) => self.dialect == Dialect::Postgres && unquoted(qualified(name).1).starts_with('_'),
        }
    }

    /// A Postgres type's Rust type, and how it is decoded and bound.
    fn postgres(&mut self, t: &Type, place: &Place) -> syn::Result<(TokenStream2, Leaf)> {
        let label = place.path.as_str();
        let name = t.label.as_deref().map(bare).unwrap_or_default();
        let (crates, pg) = (self.crates(), self.pg_types());
        if let Some(plain) = self.on_tokio().then(|| tokio_plain(t, name)).flatten() {
            self.serialize &= name != "cube";
            return Ok(plain);
        }
        let codec = |ty: TokenStream2, ctor: TokenStream2| Leaf::Codec { ty, ctor };
        let simple_codec = |path: TokenStream2| Leaf::Codec { ty: path.clone(), ctor: path };
        // A geometric type of `pg_catalog`, which the format labels bare, as sqlx's type for it: its
        // binary form is float8 values, read exactly. A type of the same name in another schema is
        // labelled with its schema, and is not one of these.
        let geometric = match t.label.as_deref() {
            Some("point") => Some(quote!(PgPoint)),
            Some("line") => Some(quote!(PgLine)),
            Some("lseg") => Some(quote!(PgLSeg)),
            Some("box") => Some(quote!(PgBox)),
            Some("path") => Some(quote!(PgPath)),
            Some("polygon") => Some(quote!(PgPolygon)),
            Some("circle") => Some(quote!(PgCircle)),
            _ => None,
        };
        if let Some(ty) = geometric {
            self.serialize = false;
            return Ok((quote!(#pg::#ty), Leaf::Plain));
        }
        // The network addresses, MAC addresses and bit strings of `pg_catalog`, labelled bare too.
        match t.label.as_deref() {
            Some("inet" | "cidr") => return Ok((self.network(label)?, Leaf::Plain)),
            Some("macaddr") => return Ok((self.mac_address(label)?, Leaf::Plain)),
            Some("macaddr8") => return Ok((quote!(::std::string::String), simple_codec(quote!(::reylo::__private::PgMacAddr8)))),
            Some("bit" | "varbit") => return Ok((self.bit_vec(label)?, Leaf::Plain)),
            _ => {}
        }
        Ok(match &t.kind {
            Kind::Boolean(_) => (quote!(bool), Leaf::Plain),
            Kind::Integer(i) => match (i.bits, i.unsigned) {
                (Some(8), false) => (quote!(i8), Leaf::Plain),
                (Some(16), false) => (quote!(i16), Leaf::Plain),
                (Some(32), false) => (quote!(i32), Leaf::Plain),
                (Some(64), false) => (quote!(i64), Leaf::Plain),
                (Some(32), true) if name == "oid" => {
                    self.serialize = false;
                    (quote!(#pg::Oid), Leaf::Plain)
                }
                _ => return Err(self.unsupported(label, t, "")),
            },
            Kind::Float(f) => (float(f.exponent_bits, f.mantissa_bits), Leaf::Plain),
            // Read through `reylo::Exact`: a numeric past a Decimal's range is an error, where sqlx
            // 0.8's own decoder panics.
            Kind::Decimal(_) => (self.decimal(label)?, Leaf::Exact),
            // A list of values of another type than text: its base type's values.
            Kind::Enum(e) | Kind::Literal(e) => self.postgres(&e.ty, place)?,
            Kind::String(_) if t.label.as_deref() == Some("char") => (quote!(::std::string::String), simple_codec(quote!(::reylo::__private::PgChar))),
            Kind::String(_) if name == "citext" => {
                let sql_name = t.label.as_deref().unwrap_or("citext");
                let wrapper = self.pg_citext_wrapper(sql_name);
                (quote!(::std::string::String), simple_codec(quote!(#wrapper)))
            }
            Kind::String(_) => (quote!(::std::string::String), Leaf::Plain),
            Kind::Bytes(_) if name.is_empty() || name == "bytea" => (quote!(::std::vec::Vec<u8>), Leaf::Plain),
            Kind::Uuid(_) => (self.uuid(label)?, Leaf::Plain),
            Kind::Json(j) => self.json_column(j, place)?,
            Kind::Xml(_) => (quote!(::std::string::String), simple_codec(quote!(::reylo::__private::PgXml))),
            Kind::Date(_) => self.date_type(label, quote!(NaiveDate), quote!(Date), quote!(civil::Date), Leaf::Exact)?,
            Kind::Time(time) if !time.offset => self.date_type(label, quote!(NaiveTime), quote!(Time), quote!(civil::Time), Leaf::Exact)?,
            Kind::Time(_) => {
                self.serialize = false;
                match self.options.dates {
                    _ if self.jiff => via_jiff(quote!(#pg::PgTimeTz<::reylo::__private::jiff::civil::Time, ::reylo::__private::jiff::tz::Offset>)),
                    Some(Dates::Chrono) => (quote!(#pg::PgTimeTz<#crates::chrono::NaiveTime, #crates::chrono::FixedOffset>), Leaf::Exact),
                    Some(Dates::Time) => (quote!(#pg::PgTimeTz<#crates::time::Time, #crates::time::UtcOffset>), Leaf::Exact),
                    None => return Err(self.no_dates(label)),
                }
            }
            Kind::DateTime(_) => self.date_type(label, quote!(NaiveDateTime), quote!(PrimitiveDateTime), quote!(civil::DateTime), Leaf::Exact)?,
            Kind::Instant(_) => self.date_type(label, quote!(DateTime<#crates::chrono::Utc>), quote!(OffsetDateTime), quote!(Timestamp), Leaf::Exact)?,
            // Its months, days and microseconds, as the server sends them.
            Kind::Duration(_) if self.jiff_is_off() => return Err(self.no_dates(label)),
            Kind::Duration(_) if self.jiff_durations => {
                // Two spans can be one length, written in other units, so jiff compares none with `==`.
                self.compares = false;
                via_jiff(quote!(::reylo::__private::jiff::Span))
            }
            Kind::Duration(_) => {
                self.serialize = false;
                (quote!(#pg::PgInterval), Leaf::Plain)
            }
            // hstore, in whatever schema the extension was created in: text keys, each value text or NULL.
            Kind::Map(_) if name == "hstore" => {
                self.serialize = false;
                (quote!(#pg::PgHstore), Leaf::Plain)
            }
            // PostGIS geometry and geography as lossless EWKB bytes.
            Kind::Geometry(_) if name == "geography" => (quote!(::std::vec::Vec<u8>), simple_codec(quote!(::reylo::__private::PgGeography))),
            Kind::Geometry(_) => (quote!(::std::vec::Vec<u8>), simple_codec(quote!(::reylo::__private::PgGeometry))),
            Kind::Opaque => match t.label.as_deref() {
                Some("money") => {
                    self.serialize = false;
                    (quote!(#pg::PgMoney), Leaf::Plain)
                }
                // A function that returns nothing, as `pg_sleep`.
                Some("void") => (quote!(()), Leaf::Plain),
                Some("refcursor") => (quote!(::std::string::String), simple_codec(quote!(::reylo::__private::PgRefCursor))),
                Some("jsonpath") => (quote!(::std::string::String), simple_codec(quote!(::reylo::__private::PgJsonPath))),
                Some("pg_lsn") => (quote!(::std::string::String), simple_codec(quote!(::reylo::__private::PgLsn))),
                Some("tid") => (quote!(::std::string::String), simple_codec(quote!(::reylo::__private::PgTid))),
                Some("xid") => (quote!(u32), codec(quote!(::reylo::__private::PgU32<28, 1011>), quote!(::reylo::__private::PgU32::<28, 1011>))),
                Some("cid") => (quote!(u32), codec(quote!(::reylo::__private::PgU32<29, 1012>), quote!(::reylo::__private::PgU32::<29, 1012>))),
                Some("xid8") => (quote!(u64), simple_codec(quote!(::reylo::__private::PgXid8))),
                Some("pg_snapshot") => (quote!(::std::string::String), codec(quote!(::reylo::__private::PgSnapshot<5038, 5039>), quote!(::reylo::__private::PgSnapshot::<5038, 5039>))),
                Some("txid_snapshot") => (quote!(::std::string::String), codec(quote!(::reylo::__private::PgSnapshot<2970, 2949>), quote!(::reylo::__private::PgSnapshot::<2970, 2949>))),
                Some("int2vector") => (quote!(::std::vec::Vec<i16>), simple_codec(quote!(::reylo::__private::PgInt2Vector))),
                Some("oidvector") => {
                    self.serialize = false;
                    (quote!(::std::vec::Vec<#pg::Oid>), simple_codec(quote!(::reylo::__private::PgOidVector)))
                }
                Some("tsvector") => (quote!(::std::string::String), simple_codec(quote!(::reylo::__private::PgTsVector))),
                Some("tsquery") => (quote!(::std::string::String), simple_codec(quote!(::reylo::__private::PgTsQuery))),
                Some("regproc") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<24, 1008>), quote!(::reylo::__private::PgRegOid::<24, 1008>)))
                }
                Some("regprocedure") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<2202, 2207>), quote!(::reylo::__private::PgRegOid::<2202, 2207>)))
                }
                Some("regoper") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<2203, 2208>), quote!(::reylo::__private::PgRegOid::<2203, 2208>)))
                }
                Some("regoperator") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<2204, 2209>), quote!(::reylo::__private::PgRegOid::<2204, 2209>)))
                }
                Some("regclass") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<2205, 2210>), quote!(::reylo::__private::PgRegOid::<2205, 2210>)))
                }
                Some("regtype") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<2206, 2211>), quote!(::reylo::__private::PgRegOid::<2206, 2211>)))
                }
                Some("regconfig") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<3734, 3735>), quote!(::reylo::__private::PgRegOid::<3734, 3735>)))
                }
                Some("regdictionary") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<3769, 3770>), quote!(::reylo::__private::PgRegOid::<3769, 3770>)))
                }
                Some("regnamespace") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<4089, 4090>), quote!(::reylo::__private::PgRegOid::<4089, 4090>)))
                }
                Some("regrole") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<4096, 4097>), quote!(::reylo::__private::PgRegOid::<4096, 4097>)))
                }
                Some("regcollation") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), codec(quote!(::reylo::__private::PgRegOid<4191, 4192>), quote!(::reylo::__private::PgRegOid::<4191, 4192>)))
                }
                Some("regdatabase") => {
                    self.serialize = false;
                    (quote!(#pg::Oid), simple_codec(quote!(::reylo::__private::PgRegDatabase)))
                }
                _ => match name {
                    "ltree" => {
                        self.serialize = false;
                        (
                            quote!(#pg::PgLTree),
                            codec(quote!(::reylo::__private::PgDomainWrap<#pg::PgLTree>), quote!(::reylo::__private::PgDomainWrap)),
                        )
                    }
                    "lquery" => {
                        self.serialize = false;
                        (
                            quote!(#pg::PgLQuery),
                            codec(quote!(::reylo::__private::PgDomainWrap<#pg::PgLQuery>), quote!(::reylo::__private::PgDomainWrap)),
                        )
                    }
                    "ltxtquery" => (quote!(::std::string::String), simple_codec(quote!(::reylo::__private::PgLtxtQuery))),
                    "cube" => {
                        self.serialize = false;
                        (
                            quote!(#pg::PgCube),
                            codec(quote!(::reylo::__private::PgDomainWrap<#pg::PgCube>), quote!(::reylo::__private::PgDomainWrap)),
                        )
                    }
                    _ => return Err(self.unsupported(label, t, "cast it to text in the statement, as `x::text`")),
                },
            },
            Kind::Unknown => return Err(self.any_value(label)),
            _ => return Err(self.unsupported(label, t, "cast it to text in the statement, as `x::text`")),
        })
    }

    /// A SQLite type's Rust type. A column that is not STRICT holds what its declared type's
    /// affinity stores, a union the engine names by the declared type; the Rust type is the one
    /// that declaration means, and a value of another storage class is refused when read.
    fn sqlite(&mut self, t: &Type, place: &Place, at: Use) -> syn::Result<(TokenStream2, Leaf)> {
        let label = place.path.as_str();
        if let Some(uuid) = self.sqlite_uuid(t, at) {
            return Ok(uuid);
        }
        Ok(match &t.kind {
            Kind::Boolean(_) => (quote!(bool), Leaf::Plain),
            // Every SQLite integer is 64 bits wide.
            Kind::Integer(_) => (quote!(i64), Leaf::Plain),
            Kind::Float(_) => (quote!(f64), Leaf::Plain),
            // One declared a date, which a CHECK keeps to text, is a date still.
            Kind::String(_) => match t.label.as_deref().filter(|declared| at == Use::Column && sqlite_date_types(declared).is_some()) {
                Some(declared) => match self.sqlite_date(label, declared) {
                    Some(date) => date,
                    None if self.codecs.dates.is_some() => return Err(self.no_dates(label)),
                    None => (quote!(::std::string::String), Leaf::Plain),
                },
                None => (quote!(::std::string::String), Leaf::Plain),
            },
            Kind::Enum(e) | Kind::Literal(e) => self.sqlite(&e.ty, place, at)?,
            Kind::Bytes(_) => (quote!(::std::vec::Vec<u8>), Leaf::Plain),
            Kind::Json(j) => self.json_column(j, place)?,
            Kind::Union(_) => match t.label.as_deref() {
                Some(declared) if is_bool(declared) => (quote!(bool), Leaf::Exact),
                Some(declared) => match affinity(declared) {
                    Affinity::Integer => (quote!(i64), Leaf::Plain),
                    Affinity::Real => (quote!(f64), Leaf::Plain),
                    Affinity::Text => (quote!(::std::string::String), Leaf::Plain),
                    Affinity::Blob => (quote!(::std::vec::Vec<u8>), Leaf::Plain),
                    // A result alone: SQLite compares a parameter with what the column stores as text,
                    // where the same instant written another way is another value.
                    Affinity::Numeric => match self.sqlite_date(label, declared) {
                        Some(date) if at == Use::Column => date,
                        _ => return Err(self.undecided(label, declared, at)),
                    },
                },
                // A number SQLite computes from what may be either (`ceil(price)` of a NUMERIC).
                None => return Err(syn::Error::new(self.span, format!("{label} is an integer or a real, by the value: cast it in the statement to the one it holds, as `cast({label} as integer)` or `cast({label} as real)`"))),
            },
            Kind::Unknown => return Err(self.any_value(label)),
            _ => return Err(self.unsupported(label, t, "")),
        })
    }

    /// The type of a SQLite column declared `UUID`, where reylo's uuid feature is on, which stores its 16
    /// bytes or its text: a result is read through `reylo::Exact`, which takes either. A value in the
    /// other form equals none, so a parameter is a UUID only where a CHECK keeps the column to its bytes.
    fn sqlite_uuid(&self, t: &Type, at: Use) -> Option<(TokenStream2, Leaf)> {
        let declared = t.label.as_deref().is_some_and(|n| reylo_engine_core::structured::sqlite_name(n) == "uuid");
        let leaf = match (&t.kind, at) {
            (Kind::Union(_) | Kind::Bytes(_) | Kind::String(_), Use::Column) => Leaf::Exact,
            (Kind::Bytes(_), Use::Param) => Leaf::Plain,
            _ => return None,
        };
        (declared && self.options.uuid).then(|| (quote!(::reylo::sqlx::types::Uuid), leaf))
    }

    /// The type of a SQLite column declared a date or a time, as Postgres's of that name is, where a
    /// feature picks the crate. SQLite holds no column to the name, so each value is read through
    /// `reylo::Exact`, which refuses a number.
    fn sqlite_date(&self, label: &str, declared: &str) -> Option<(TokenStream2, Leaf)> {
        let (chrono, time, jiff) = sqlite_date_types(declared)?;
        let text = match jiff.to_string().as_str() {
            "civil :: Date" => self.codecs.date.is_some(),
            "civil :: Time" => self.codecs.time.is_some(),
            "civil :: DateTime" => self.codecs.datetime.is_some(),
            _ => self.codecs.instant.is_some(),
        };
        if text {
            return Some((quote!(::std::string::String), Leaf::Plain));
        }
        self.date_type(label, chrono, time, jiff, Leaf::Exact).ok()
    }

    /// A MySQL type's Rust type, as sqlx's MySQL driver decodes it on the session it opens, whose
    /// time zone is UTC, so a TIMESTAMP is an instant read exactly.
    fn mysql(&mut self, t: &Type, place: &Place) -> syn::Result<(TokenStream2, Leaf)> {
        let label = place.path.as_str();
        let name = t.label.as_deref().unwrap_or_default();
        Ok(match &t.kind {
            Kind::Boolean(_) => (quote!(bool), Leaf::Plain),
            // MySQL's BOOLEAN is a TINYINT(1), which can hold 5: read as 0 or 1, or refused.
            Kind::Integer(_) if name == "tinyint(1)" => (quote!(bool), Leaf::Exact),
            // A YEAR is 0 or 1901 to 2155, which sqlx reads only into an unsigned integer.
            Kind::Integer(_) if name == "year" => (quote!(u16), Leaf::Plain),
            // sqlx reads an UNSIGNED column only into an unsigned integer, and a MEDIUMINT into 32 bits.
            Kind::Integer(i) => match (i.bits, i.unsigned) {
                (Some(8), false) => (quote!(i8), Leaf::Plain),
                (Some(16), false) => (quote!(i16), Leaf::Plain),
                (Some(24 | 32), false) => (quote!(i32), Leaf::Plain),
                (Some(64), false) => (quote!(i64), Leaf::Plain),
                (Some(8), true) => (quote!(u8), Leaf::Plain),
                (Some(16), true) => (quote!(u16), Leaf::Plain),
                (Some(24 | 32), true) => (quote!(u32), Leaf::Plain),
                (Some(64), true) => (quote!(u64), Leaf::Plain),
                _ => return Err(self.unsupported(label, t, "")),
            },
            Kind::Float(f) => (float(f.exponent_bits, f.mantissa_bits), Leaf::Plain),
            // Read through `reylo::Exact`: one of more digits than a Decimal holds is an error, where sqlx's own
            // decoder rounds it.
            Kind::Decimal(_) => (self.decimal(label)?, Leaf::Exact),
            // Read through `reylo::Exact`, which reads text whatever its collation, as sqlx 0.8 does not.
            Kind::String(_) => (quote!(::std::string::String), Leaf::Exact),
            Kind::Enum(e) | Kind::Literal(e) => self.mysql(&e.ty, place)?,
            Kind::Bytes(_) => (quote!(::std::vec::Vec<u8>), Leaf::Plain),
            // MySQL 9's VECTOR: packed little-endian f32 values. sqlx 0.8 rejects MySQL's 0xf2
            // column type before any decoder runs; sqlx 0.9.1+ supports it.
            Kind::Array(_) if name == "vector" => {
                if self.options.sqlx_0_8 {
                    return Err(syn::Error::new(
                        self.span,
                        format!("{label}: MySQL VECTOR requires sqlx 0.9 (sqlx 0.8 rejects MySQL's 0xf2 column type): upgrade to sqlx 0.9, or cast it in the statement (`cast({label} as binary)`)"),
                    ));
                }
                (
                    quote!(::std::vec::Vec<f32>),
                    Leaf::Codec { ty: quote!(::reylo::__private::MySqlVector), ctor: quote!(::reylo::__private::MySqlVector::new) },
                )
            }
            // A BIT(1) is a truth value, and a wider BIT its bits, as sqlx reads them.
            Kind::Array(a) if name == "bit" => match a.size.as_ref().and_then(|s| s.exact) {
                Some(1) => (quote!(bool), Leaf::Plain),
                _ => (quote!(u64), Leaf::Plain),
            },
            Kind::Geometry(_) => (quote!(::std::vec::Vec<u8>), Leaf::Codec { ty: quote!(::reylo::__private::MySqlGeometry), ctor: quote!(::reylo::__private::MySqlGeometry) }),
            Kind::Json(j) => self.json_column(j, place)?,
            Kind::Date(_) => self.date_type(label, quote!(NaiveDate), quote!(Date), quote!(civil::Date), Leaf::Plain)?,
            Kind::DateTime(_) => self.date_type(label, quote!(NaiveDateTime), quote!(PrimitiveDateTime), quote!(civil::DateTime), Leaf::Plain)?,
            Kind::Instant(_) => self.date_type(label, quote!(DateTime<::reylo::sqlx::types::chrono::Utc>), quote!(OffsetDateTime), quote!(Timestamp), Leaf::Plain)?,
            // A TIME is a signed duration up to 838 hours.
            Kind::Duration(_) if self.jiff_is_off() => return Err(self.no_dates(label)),
            Kind::Duration(_) if self.jiff_durations => via_jiff(quote!(::reylo::__private::jiff::SignedDuration)),
            Kind::Duration(_) => {
                self.serialize = false;
                (quote!(::reylo::sqlx::mysql::types::MySqlTime), Leaf::Plain)
            }
            // MySQL sends `max(id)` as an INT or a BIGINT, by how it ran the statement, and an unsigned one's BIGINT
            // may be signed.
            Kind::Union(u) if u.members.iter().all(|m| matches!(m.base().kind, Kind::Integer(_))) => {
                let integers = u.members.iter().filter_map(|m| if let Kind::Integer(i) = &m.base().kind { Some((i.bits.unwrap_or(64), i.unsigned)) } else { None });
                let Some(holds) = holding(integers) else { return Err(self.unsupported(label, t, "cast it in the statement, as `cast(x as signed)`")) };
                (self.mysql(&Kind::Integer(holds).into(), place)?.0, Leaf::Exact)
            }
            // Its `:n + 1` is a BIGINT, a DOUBLE or a DECIMAL by what is bound.
            Kind::Union(_) => return Err(syn::Error::new(self.span, format!("{label} is one of several types, by what is bound: cast the expression in the statement, as `cast(:n + 1 as signed)`"))),
            Kind::Unknown => return Err(self.any_value(label)),
            _ => return Err(self.unsupported(label, t, "")),
        })
    }

    /// A SQL Server type's Rust type, as `reylo::__private::tds` reads and writes one on tiberius.
    fn sqlserver(&mut self, t: &Type, place: &Place) -> syn::Result<(TokenStream2, Leaf)> {
        let label = place.path.as_str();
        Ok(match &t.kind {
            Kind::Boolean(_) => (quote!(bool), Leaf::Plain),
            Kind::Integer(i) => match (i.bits, i.unsigned) {
                (Some(8), true) => (quote!(u8), Leaf::Plain),
                (Some(16), false) => (quote!(i16), Leaf::Plain),
                (Some(32), false) => (quote!(i32), Leaf::Plain),
                (Some(64), false) => (quote!(i64), Leaf::Plain),
                _ => return Err(self.unsupported(label, t, "")),
            },
            Kind::Float(f) => (float(f.exponent_bits, f.mantissa_bits), Leaf::Plain),
            Kind::Decimal(_) => (self.decimal(label)?, Leaf::Plain),
            Kind::String(_) | Kind::Xml(_) => (quote!(::std::string::String), Leaf::Plain),
            Kind::Enum(e) | Kind::Literal(e) => self.sqlserver(&e.ty, place)?,
            Kind::Bytes(_) => (quote!(::std::vec::Vec<u8>), Leaf::Plain),
            Kind::Uuid(_) => (self.uuid(label)?, Leaf::Plain),
            Kind::Json(j) => self.json_column(j, place)?,
            Kind::Date(_) => self.date_type(label, quote!(NaiveDate), quote!(Date), quote!(civil::Date), Leaf::Plain)?,
            Kind::Time(_) => self.date_type(label, quote!(NaiveTime), quote!(Time), quote!(civil::Time), Leaf::Plain)?,
            Kind::DateTime(_) => self.date_type(label, quote!(NaiveDateTime), quote!(PrimitiveDateTime), quote!(civil::DateTime), Leaf::Plain)?,
            Kind::ZonedDateTime(_) => {
                let ty = self.zoned().ok_or_else(|| self.no_dates(label))?;
                (ty.clone(), Leaf::Codec { ty: quote!(::reylo::__private::tds::Zoned<#ty>), ctor: quote!(::reylo::__private::tds::Zoned) })
            }
            _ if crate::tiberius::clr(t) => {
                let name = t.label.as_deref().unwrap_or_default();
                return Err(syn::Error::new(self.span, format!("{label} is a {name}, a CLR type: read it as text, `{label}.ToString()`, and write it from text, as `{name}::Parse(…)`")));
            }
            _ => return Err(self.unsupported(label, t, "cast it in the statement, as `cast(x as nvarchar(max))`")),
        })
    }

    /// A Postgres enum type, as against text whose values a CHECK or a constant lists: an enum
    /// type is named by its schema, where a domain is named by its base.
    pub(crate) fn is_postgres_enum(&self, t: &Type) -> bool {
        matches!(&t.kind, Kind::Enum(_) | Kind::Literal(_)) && self.dialect == Dialect::Postgres && t.label.as_deref().is_some_and(|n| n.contains('.'))
    }

    /// Where the statement stands, for an error.
    pub(crate) fn span(&self) -> Span {
        self.span
    }

    pub(crate) fn on_tokio(&self) -> bool {
        self.options.driver == Driver::TokioPostgres
    }

    /// Whether sqlx runs the query, which has types of its own that a field is.
    pub(crate) fn on_sqlx(&self) -> bool {
        self.options.driver == Driver::Sqlx
    }

    /// The module that names the crates' types: sqlx's own, and on another driver reylo's for it.
    fn crates(&self) -> TokenStream2 {
        match self.options.driver {
            Driver::Sqlx => quote!(::reylo::sqlx::types),
            Driver::TokioPostgres => quote!(::reylo::tokio_postgres::types),
            Driver::Tiberius => quote!(::reylo::tiberius::types),
            Driver::Clickhouse => quote!(::reylo::clickhouse::types),
        }
    }

    /// The module of the types Postgres has and no crate does, as `PgInterval`.
    fn pg_types(&self) -> TokenStream2 {
        if self.on_tokio() { quote!(::reylo::tokio_postgres::types) } else { quote!(::reylo::sqlx::postgres::types) }
    }

    /// An item's stand-in name, until [`Types::finish`] names it.
    fn name(&mut self, base: String, fallback: String) -> Ident {
        self.name_or_singular(base, fallback, None)
    }

    /// The stand-in of an item named after where it stands, `kind` ending its fallback.
    fn name_at(&mut self, place: &Place, kind: &str) -> Ident {
        let base = names::type_name(&place.path);
        let fallback = self.untaken(format!("{base}{kind}"));
        self.name_or_singular(base, fallback, Some(place))
    }

    /// An item's fallback, numbered where another's is the same, as two tables of one name in two schemas give.
    fn untaken(&self, fallback: String) -> String {
        let taken = |name: &String| self.named.iter().any(|n| n.fallback == *name);
        if !taken(&fallback) {
            return fallback;
        }
        (2..).map(|n| format!("{fallback}{n}")).find(|name| !taken(name)).expect("a number no item has")
    }

    fn name_or_singular(&mut self, base: String, fallback: String, place: Option<&Place>) -> Ident {
        let stand_in = format_ident!("__reylo_item_{}", self.named.len());
        let singular = place.map(|p| names::type_name(&p.name)).filter(|s| *s != base);
        self.named.push(Named { stand_in: stand_in.clone(), base, fallback, singular });
        stand_in
    }

    /// A Postgres enum as a Rust enum, a variant per value, which sqlx decodes from the value's
    /// text and encodes to it; the type's name finds its oid at run time.
    fn postgres_enum(&mut self, t: &Type) -> syn::Result<EnumRef> {
        let name = t.label.clone().unwrap_or_default();
        if let Some(reference) = self.enums.get(&format!("type:{name}")) {
            return Ok(reference.clone());
        }
        let Some(e) = t.list() else { unreachable!("is_postgres_enum checked the kind") };
        let values: Vec<String> = e.texts().map(String::from).collect();
        if values.is_empty() {
            return Err(syn::Error::new(self.span, format!("the enum {name} has no values")));
        }
        let (schema, short) = qualified(&name);
        let (schema, short) = (unquoted(schema), unquoted(short));
        let base = names::type_name(&short);
        let ident = self.name(base.clone(), format!("{}{base}", names::type_name(&schema)));
        let schema_module = self.shared.then(|| module_name(&schema)).flatten();
        match schema_module {
            Some(module) => {
                let shared_name = format_ident!("{}", base);
                let module_ident = syn::parse_str::<Ident>(&module).map_err(|e| syn::Error::new(self.span, e.to_string()))?;
                self.items.push(quote!(pub use __reylo_shared_root::#module_ident::#shared_name as #ident;));
                if !self.shared_enums.iter().any(|s| s.qualified == name) {
                    self.shared_enums.push(SharedEnum { qualified: name.clone(), schema: module, name: base, tokens: if self.on_tokio() { enum_tokens(&shared_name, &name, &values, quote!()) } else { postgres_enum_tokens(&shared_name, &name, &values) } });
                }
            }
            None if self.on_tokio() => self.items.push(enum_tokens(&ident, &name, &values, quote!())),
            None => self.items.push(postgres_enum_tokens(&ident, &name, &values)),
        }
        let reference = EnumRef { ident, labels: values };
        self.enums.insert(format!("type:{name}"), reference.clone());
        Ok(reference)
    }

    /// A list of values as a Rust enum named after the column or parameter it first types, read
    /// from text and bound as text. Two that list the same values in the same order are one enum.
    fn list_enum(&mut self, values: &[String], label: &Place) -> EnumRef {
        let key = format!("list:{}", values.join("\u{0}"));
        if let Some(reference) = self.enums.get(&key) {
            return reference.clone();
        }
        let ident = self.name_at(label, "Values");
        self.items.push(enum_tokens(&ident, "", values, quote!()));
        let reference = EnumRef { ident, labels: values.to_vec() };
        self.enums.insert(key, reference.clone());
        reference
    }

    fn composite_key(t: &Type, s: &StructType) -> String {
        format!("{:?}\0{}", t.label, serde_json::to_string(s).unwrap_or_default())
    }

    /// A Postgres composite type, table row, or anonymous `ROW(…)` record as a generated Rust
    /// struct implementing sqlx's `Type`, `PgHasArrayType`, `Decode`, and `PgBinary`.
    fn pg_composite(&mut self, t: &Type, s: &StructType, label: &Place) -> syn::Result<Ident> {
        let key = Self::composite_key(t, s);
        if let Some(composite) = self.composites.get(&key) {
            self.serialize &= composite.serialize;
            self.compares &= composite.compares;
            return Ok(composite.ident.clone());
        }
        if let Some(p) = s.patterns.first() {
            return Err(syn::Error::new(self.span, format!("{label} has a pattern field {:?}, which no Rust struct field names", p.pattern)));
        }
        let (parent_serialize, parent_compares) = (self.serialize, self.compares);
        (self.serialize, self.compares) = (true, true);
        let mut seen: HashMap<String, String> = HashMap::new();
        let mut decl_fields = Vec::with_capacity(s.fields.len());
        let mut bin_reads = Vec::with_capacity(s.fields.len());
        let mut text_reads = Vec::with_capacity(s.fields.len());
        let mut order = Vec::with_capacity(s.fields.len());
        let mut init_fields = Vec::with_capacity(s.fields.len());
        for (idx, f) in s.fields.iter().enumerate() {
            let field = json_key_ident(&f.name).ok_or_else(|| syn::Error::new(self.span, format!("{label}'s field {:?} is no Rust field name: rename it", f.name)))?;
            if let Some(other) = seen.insert(field.to_string(), f.name.clone()) {
                return Err(syn::Error::new(self.span, format!("{label}'s fields {:?} and {:?} are both the Rust field {field}: rename one", other, f.name)));
            }
            let inner_shape = self.value(&f.ty, &Place::field(t, &f.name), Use::Column)?;
            let shape = if f.nullable { Shape::Option(Box::new(inner_shape)) } else { inner_shape };
            let field_ty = shape.ty();
            let raw_key = &f.name;
            decl_fields.push((raw_key.clone(), field.clone(), field_ty));

            // Binary decoding through PgBinaryRecord
            let local = format_ident!("__f_{idx}");
            if let Shape::Option(inner) = &shape {
                let (bin_ty, unwrap) = inner.pg_binary(quote!(v));
                if unwrap.to_string() == "v" {
                    bin_reads.push(quote!(let #local = rec.next_opt::<#bin_ty>()?;));
                } else {
                    bin_reads.push(quote!(let #local = rec.next_opt::<#bin_ty>()?.map(|v| #unwrap);));
                }
            } else {
                let (bin_ty, unwrap) = shape.pg_binary(quote!(v));
                if unwrap.to_string() == "v" {
                    bin_reads.push(quote!(let #local = rec.next::<#bin_ty>()?;));
                } else {
                    bin_reads.push(quote!(let #local = { let v = rec.next::<#bin_ty>()?; #unwrap };));
                }
            }

            // Text fallback decoding through sqlx's PgRecordDecoder
            let decode_ty = shape.decode_ty();
            if shape.decoded_as_is() {
                text_reads.push(quote!(let #local = dec.try_decode::<#decode_ty>()?;));
            } else {
                let decoded = shape.decode(quote!(raw), &f.name);
                text_reads.push(quote!(let #local = { let raw = dec.try_decode::<#decode_ty>()?; #decoded };));
            }

            init_fields.push(quote!(#field: #local));
            let (key, id) = (&f.name, proc_macro2::Literal::u32_unsuffixed(self.built_in(&f.ty)));
            order.push(match shape.innermost() {
                (inner, Leaf::Composite) => quote!((#key, #id, ::core::option::Option::Some(&<#inner>::__REYLO_FIELDS))),
                _ => quote!((#key, #id, ::core::option::Option::None)),
            });
        }
        let (comp_serialize, comp_compares) = (self.serialize, self.compares);
        (self.serialize, self.compares) = (parent_serialize && comp_serialize, parent_compares && comp_compares);

        // A subquery whole-row is labeled `"record"` (anonymous, OID 2249); named composites and
        // table rows carry their schema-qualified SQL name.
        let named_sql = t.label.as_deref().filter(|&n| n != "record");
        let (base, fallback) = match named_sql {
            Some(sql_name) => {
                let (schema, short) = qualified(sql_name);
                let (schema, short) = (unquoted(schema), unquoted(short));
                let base = names::type_name(&short);
                let fb = if schema.is_empty() { format!("{base}Record") } else { format!("{}{base}", names::type_name(&schema)) };
                (base, fb)
            }
            None => {
                let base = names::type_name(&label.path);
                (base.clone(), format!("{base}Record"))
            }
        };
        let fallback = self.untaken(fallback);
        let ident = self.name_or_singular(base, fallback, named_sql.is_none().then_some(label));
        let field_count = s.fields.len();
        let fields_tokens: Vec<TokenStream2> = decl_fields
            .iter()
            .zip(&s.fields)
            .map(|((key, field, ty), f)| {
                let docs = names::docs(f.comment.as_deref());
                if comp_serialize {
                    quote!(#docs #[serde(rename = #key)] pub #field: #ty)
                } else {
                    quote!(#docs pub #field: #ty)
                }
            })
            .collect();
        let compares_derive = comp_compares.then(|| quote!(#[derive(::core::cmp::PartialEq)]));
        let serialize_derive = comp_serialize.then(|| quote!(#[derive(::reylo::serde::Serialize)] #[serde(crate = "::reylo::serde")]));

        let type_impls = match named_sql {
            _ if self.on_tokio() => quote!(),
            Some(sql_name) => {
                let asked = quoted(sql_name);
                quote! {
                    impl ::reylo::sqlx::Type<::reylo::sqlx::Postgres> for #ident {
                        fn type_info() -> ::reylo::sqlx::postgres::PgTypeInfo {
                            ::reylo::sqlx::postgres::PgTypeInfo::with_name(#asked)
                        }
                        fn compatible(ty: &::reylo::sqlx::postgres::PgTypeInfo) -> bool {
                            ::reylo::__private::is_named(::reylo::__private::unwrap_domain(ty), #sql_name)
                        }
                    }
                    impl ::reylo::sqlx::postgres::PgHasArrayType for #ident {
                        fn array_type_info() -> ::reylo::sqlx::postgres::PgTypeInfo {
                            ::reylo::sqlx::postgres::PgTypeInfo::array_of(#asked)
                        }
                        fn array_compatible(ty: &::reylo::sqlx::postgres::PgTypeInfo) -> bool {
                            match ::reylo::__private::unwrap_domain(ty).kind() {
                                ::reylo::sqlx::postgres::PgTypeKind::Array(element) => <Self as ::reylo::sqlx::Type<::reylo::sqlx::Postgres>>::compatible(element),
                                _ => false,
                            }
                        }
                    }
                }
            }
            None => quote! {
                impl ::reylo::sqlx::Type<::reylo::sqlx::Postgres> for #ident {
                    fn type_info() -> ::reylo::sqlx::postgres::PgTypeInfo {
                        ::reylo::sqlx::postgres::PgTypeInfo::with_oid(::reylo::sqlx::postgres::types::Oid(2249))
                    }
                    fn compatible(ty: &::reylo::sqlx::postgres::PgTypeInfo) -> bool {
                        let ty = ::reylo::__private::unwrap_domain(ty);
                        ty.oid() == ::core::option::Option::Some(::reylo::sqlx::postgres::types::Oid(2249))
                            || ::core::matches!(ty.kind(), ::reylo::sqlx::postgres::PgTypeKind::Composite(_))
                    }
                }
                impl ::reylo::sqlx::postgres::PgHasArrayType for #ident {
                    fn array_type_info() -> ::reylo::sqlx::postgres::PgTypeInfo {
                        ::reylo::sqlx::postgres::PgTypeInfo::with_oid(::reylo::sqlx::postgres::types::Oid(2287))
                    }
                    fn array_compatible(ty: &::reylo::sqlx::postgres::PgTypeInfo) -> bool {
                        let ty = ::reylo::__private::unwrap_domain(ty);
                        ty.oid() == ::core::option::Option::Some(::reylo::sqlx::postgres::types::Oid(2287))
                            || ::core::matches!(ty.kind(), ::reylo::sqlx::postgres::PgTypeKind::Array(element) if <Self as ::reylo::sqlx::Type<::reylo::sqlx::Postgres>>::compatible(element))
                    }
                }
            },
        };

        let decode = (!self.on_tokio()).then(|| {
            quote! {
                impl<'r> ::reylo::sqlx::Decode<'r, ::reylo::sqlx::Postgres> for #ident {
                    #[allow(unused_mut, unused_variables)]
                    fn decode(value: ::reylo::sqlx::postgres::PgValueRef<'r>) -> ::core::result::Result<Self, ::reylo::sqlx::error::BoxDynError> {
                        match value.format() {
                            ::reylo::sqlx::postgres::PgValueFormat::Binary => {
                                ::reylo::__private::read_row(&::reylo::sqlx::ValueRef::type_info(&value), &Self::__REYLO_FIELDS, value.as_bytes()?)
                            }
                            // sqlx gives a value inside a text array or row no type to read the names of.
                            ::reylo::sqlx::postgres::PgValueFormat::Text => {
                                let mut dec = ::reylo::sqlx::postgres::types::PgRecordDecoder::new(value)?;
                                #(#text_reads)*
                                ::core::result::Result::Ok(#ident { #(#init_fields,)* })
                            }
                        }
                    }
                }
            }
        });
        self.items.push(quote! {
            #[derive(::core::fmt::Debug, ::core::clone::Clone)]
            #compares_derive
            #serialize_derive
            pub struct #ident { #(#fields_tokens,)* }
            impl #ident {
                const __REYLO_FIELDS: ::reylo::__private::PgFields = ::reylo::__private::PgFields(&[#(#order),*]);
            }
            #type_impls
            impl ::reylo::__private::PgBinary for #ident {
                const FIELDS: ::core::option::Option<&'static ::reylo::__private::PgFields> = ::core::option::Option::Some(&Self::__REYLO_FIELDS);
                #[allow(unused_mut, unused_variables)]
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> ::core::result::Result<Self, ::reylo::__private::BoxError> {
                    let mut rec = ::reylo::__private::PgBinaryRecord::new(bytes, #field_count)?;
                    #(#bin_reads)*
                    ::core::result::Result::Ok(#ident { #(#init_fields,)* })
                }
            }
            #decode
        });
        self.composites.insert(key, Composite { ident: ident.clone(), serialize: comp_serialize, compares: comp_compares, fields: decl_fields, wired: false, read: false });
        Ok(ident)
    }

    /// A Postgres range type (`int4range`, `daterange`, … or any user-defined `CREATE TYPE … AS RANGE`)
    /// as `sqlx::postgres::types::PgRange<T>`.
    fn pg_range(&mut self, t: &Type, subtype: &Type, label: &Place) -> syn::Result<Shape> {
        self.serialize = false;
        let sub = self.value(subtype, label, Use::Column)?;
        let (sub_ty, pg) = (sub.ty(), self.pg_types());
        let range_ty = quote!(#pg::PgRange<#sub_ty>);
        // Its bounds written and read as they are, a range needs no codec on tokio-postgres.
        if self.on_tokio() && sub.pg_binary(quote!(v)).1.to_string() == "v" {
            return Ok(Shape::Leaf { ty: range_ty, leaf: Leaf::Plain, enumeration: None });
        }
        let sql_name = t.label.as_deref().unwrap_or("range");
        let builtin = matches!(sql_name, "int4range" | "int8range" | "numrange" | "daterange" | "tsrange" | "tstzrange");
        // jiff's bounds and a text's need the same conversion inside a range as on their own.
        if builtin && !matches!(sub.innermost().1, Leaf::Codec { .. }) {
            return Ok(Shape::Leaf {
                ty: range_ty,
                leaf: Leaf::Codec {
                    ty: quote!(::reylo::__private::PgRangeCodec<#sub_ty>),
                    ctor: quote!(::reylo::__private::PgRangeCodec),
                },
                enumeration: None,
            });
        }
        let wrapper = self.pg_range_wrapper(sql_name, &sub);
        Ok(Shape::Leaf {
            ty: range_ty,
            leaf: Leaf::Codec { ty: quote!(#wrapper), ctor: quote!(#wrapper) },
            enumeration: None,
        })
    }

    /// A Postgres multirange (`int4multirange`, `datemultirange`, …).
    ///
    /// sqlx's Postgres type resolver rejects `pg_type.typtype = 'm'` (109) when preparing any
    /// statement whose result columns or bound parameters carry a multirange OID, so direct
    /// multirange columns and parameters are refused at compile time with the SQL workarounds.
    /// Inside a `::row(…)` / `::rows(…)` structured parameter, the bound parameter is JSON text
    /// (OID 25), so a multirange member works directly as `Vec<PgRange<T>>`.
    fn pg_multirange(&mut self, t: &Type, subtype: &Type, label: &Place, at: Use) -> syn::Result<Shape> {
        if self.on_tokio() && at != Use::StructField {
            return self.tokio_multirange(t, subtype, label);
        }
        if at != Use::StructField {
            return Err(syn::Error::new(
                self.span,
                format!(
                    "{label}: sqlx cannot prepare a statement with a Postgres multirange column or parameter (sqlx rejects pg_type.typtype = 'm'): cast it to text (as `{0}::text`) or unnest it into a range array (as `array(select unnest({0}))`)",
                    label.name
                ),
            ));
        }
        self.serialize = false;
        let sub = self.value(subtype, label, Use::Column)?;
        let (sub_ty, pg) = (sub.ty(), self.pg_types());
        Ok(Shape::Leaf {
            ty: quote!(::std::vec::Vec<#pg::PgRange<#sub_ty>>),
            leaf: Leaf::Plain,
            enumeration: None,
        })
    }

    /// A multirange on tokio-postgres, which prepares a statement that holds one: a list of ranges, each
    /// through its own codec where its bounds need one.
    fn tokio_multirange(&mut self, t: &Type, subtype: &Type, label: &Place) -> syn::Result<Shape> {
        let range = self.pg_range(t, subtype, label)?;
        let ty = range.ty();
        let (codec, leaf) = match range.innermost().1 {
            Leaf::Codec { ty, .. } => (ty.clone(), true),
            _ => (ty.clone(), false),
        };
        let list = quote!(::std::vec::Vec<#ty>);
        if !leaf {
            let codec = quote!(::reylo::__private::PgMultirange);
            return Ok(Shape::Leaf { ty: list, leaf: Leaf::Codec { ty: quote!(#codec<#ty>), ctor: codec }, enumeration: None });
        }
        let key = format!("multirange:{codec}");
        let wrapper = match self.codec_wrappers.get(&key) {
            Some(ident) => ident.clone(),
            None => {
                let ident = format_ident!("__ReyloMultirange{}", self.codec_wrappers.len());
                self.items.push(quote! {
                    #[doc(hidden)]
                    struct #ident(#list);
                    impl ::reylo::__private::PgBinary for #ident {
                        fn decode_pg_binary(bytes: &[u8], oid: u32) -> ::core::result::Result<Self, ::reylo::__private::BoxError> {
                            let ranges = <::reylo::__private::PgMultirange<#codec> as ::reylo::__private::PgBinary>::decode_pg_binary(bytes, oid)?;
                            ::core::result::Result::Ok(#ident(ranges.0.into_iter().map(|range| range.0).collect()))
                        }
                    }
                    impl ::reylo::__private::PgWrite for #ident {
                        fn write_pg(&self, ty: ::reylo::__private::PgType, out: &mut ::std::vec::Vec<u8>) -> ::core::result::Result<(), ::reylo::__private::BoxError> {
                            let ranges = self.0.iter().map(|range| #codec(::core::clone::Clone::clone(range))).collect();
                            ::reylo::__private::PgWrite::write_pg(&::reylo::__private::PgMultirange::<#codec>(ranges), ty, out)
                        }
                    }
                });
                self.codec_wrappers.insert(key, ident.clone());
                ident
            }
        };
        Ok(Shape::Leaf { ty: list, leaf: Leaf::Codec { ty: quote!(#wrapper), ctor: quote!(#wrapper) }, enumeration: None })
    }

    /// Emits a hidden codec wrapper for Postgres's `citext` extension type, preserving its
    /// schema-qualified SQL name (e.g. `public.citext` or `ext.citext`) so scalar and array binds
    /// resolve even when the extension schema is not on `search_path`.
    fn pg_citext_wrapper(&mut self, sql_name: &str) -> Ident {
        let key = format!("citext:{sql_name}");
        if let Some(ident) = self.codec_wrappers.get(&key) {
            return ident.clone();
        }
        let idx = self.codec_wrappers.len();
        let ident = format_ident!("__ReyloCiText{idx}");
        let asked = quoted(sql_name);
        self.items.push(quote! {
            #[doc(hidden)]
            struct #ident(::std::string::String);
            impl ::reylo::sqlx::Type<::reylo::sqlx::Postgres> for #ident {
                fn type_info() -> ::reylo::sqlx::postgres::PgTypeInfo {
                    ::reylo::sqlx::postgres::PgTypeInfo::with_name(#asked)
                }
                fn compatible(ty: &::reylo::sqlx::postgres::PgTypeInfo) -> bool {
                    <::reylo::__private::PgCiText as ::reylo::sqlx::Type<::reylo::sqlx::Postgres>>::compatible(ty)
                }
            }
            impl ::reylo::sqlx::postgres::PgHasArrayType for #ident {
                fn array_type_info() -> ::reylo::sqlx::postgres::PgTypeInfo {
                    ::reylo::sqlx::postgres::PgTypeInfo::array_of(#asked)
                }
                fn array_compatible(ty: &::reylo::sqlx::postgres::PgTypeInfo) -> bool {
                    <::reylo::__private::PgCiText as ::reylo::sqlx::postgres::PgHasArrayType>::array_compatible(ty)
                }
            }
            impl ::reylo::__private::PgBinary for #ident {
                fn decode_pg_binary(bytes: &[u8], oid: u32) -> ::core::result::Result<Self, ::reylo::sqlx::error::BoxDynError> {
                    <::reylo::__private::PgCiText as ::reylo::__private::PgBinary>::decode_pg_binary(bytes, oid).map(|v| #ident(v.0))
                }
            }
            impl<'r> ::reylo::sqlx::Decode<'r, ::reylo::sqlx::Postgres> for #ident {
                fn decode(value: ::reylo::sqlx::postgres::PgValueRef<'r>) -> ::core::result::Result<Self, ::reylo::sqlx::error::BoxDynError> {
                    <::reylo::__private::PgCiText as ::reylo::sqlx::Decode<'r, ::reylo::sqlx::Postgres>>::decode(value).map(|v| #ident(v.0))
                }
            }
            impl<'q> ::reylo::sqlx::Encode<'q, ::reylo::sqlx::Postgres> for #ident {
                fn encode_by_ref(&self, buf: &mut ::reylo::sqlx::postgres::PgArgumentBuffer) -> ::core::result::Result<::reylo::sqlx::encode::IsNull, ::reylo::sqlx::error::BoxDynError> {
                    buf.extend_from_slice(self.0.as_bytes());
                    ::core::result::Result::Ok(::reylo::sqlx::encode::IsNull::No)
                }
            }
        });
        self.codec_wrappers.insert(key, ident.clone());
        ident
    }

    /// The bounds go through their own codecs. Resolve only a user's range by name: even a
    /// temporary table can hide a built-in range type from an unqualified lookup.
    fn pg_range_wrapper(&mut self, sql_name: &str, sub: &Shape) -> Ident {
        if let Some(ident) = self.codec_wrappers.get(sql_name) {
            return ident.clone();
        }
        let idx = self.codec_wrappers.len();
        let ident = format_ident!("__ReyloRange{idx}");
        let asked = quoted(sql_name);
        let sub_ty = sub.ty();
        let pg = self.pg_types();
        let (type_info, array_type_info, compatible) = if let Some((id, array)) = crate::tokio_postgres::ids(sql_name) {
            let (oid, id, array) = (quote!(::reylo::sqlx::postgres::types::Oid), proc_macro2::Literal::u32_unsuffixed(id), proc_macro2::Literal::u32_unsuffixed(array));
            (
                quote!(::reylo::sqlx::postgres::PgTypeInfo::with_oid(#oid(#id))),
                quote!(::reylo::sqlx::postgres::PgTypeInfo::with_oid(#oid(#array))),
                quote!(::reylo::__private::unwrap_domain(ty).oid() == ::core::option::Option::Some(#oid(#id))),
            )
        } else {
            (
                quote!(::reylo::sqlx::postgres::PgTypeInfo::with_name(#asked)),
                quote!(::reylo::sqlx::postgres::PgTypeInfo::array_of(#asked)),
                quote!(::reylo::__private::is_named(::reylo::__private::unwrap_domain(ty), #sql_name)),
            )
        };
        let (sub_bin, sub_unwrap) = sub.pg_binary(quote!(v));
        let map_range_dec = if sub_unwrap.to_string() == "v" {
            quote!(r)
        } else {
            quote!(#pg::PgRange {
                start: match r.start {
                    ::core::ops::Bound::Included(v) => ::core::ops::Bound::Included(#sub_unwrap),
                    ::core::ops::Bound::Excluded(v) => ::core::ops::Bound::Excluded(#sub_unwrap),
                    ::core::ops::Bound::Unbounded => ::core::ops::Bound::Unbounded,
                },
                end: match r.end {
                    ::core::ops::Bound::Included(v) => ::core::ops::Bound::Included(#sub_unwrap),
                    ::core::ops::Bound::Excluded(v) => ::core::ops::Bound::Excluded(#sub_unwrap),
                    ::core::ops::Bound::Unbounded => ::core::ops::Bound::Unbounded,
                },
            })
        };
        let sub_enc = if self.on_tokio() { sub.tokio_write(quote!(v), &|v| v) } else { sub.encode(quote!(v)) };
        let map_range_enc = quote!(#pg::PgRange {
            start: match &r.start {
                ::core::ops::Bound::Included(v) => ::core::ops::Bound::Included(#sub_enc),
                ::core::ops::Bound::Excluded(v) => ::core::ops::Bound::Excluded(#sub_enc),
                ::core::ops::Bound::Unbounded => ::core::ops::Bound::Unbounded,
            },
            end: match &r.end {
                ::core::ops::Bound::Included(v) => ::core::ops::Bound::Included(#sub_enc),
                ::core::ops::Bound::Excluded(v) => ::core::ops::Bound::Excluded(#sub_enc),
                ::core::ops::Bound::Unbounded => ::core::ops::Bound::Unbounded,
            },
        });
        let inner_ty = quote!(#pg::PgRange<#sub_ty>);
        let driver_impls = if self.on_tokio() {
            quote! {
                impl ::reylo::__private::PgWrite for #ident {
                    fn write_pg(&self, ty: ::reylo::__private::PgType, out: &mut ::std::vec::Vec<u8>) -> ::core::result::Result<(), ::reylo::__private::BoxError> {
                        let r = &self.0;
                        ::reylo::__private::PgWrite::write_pg(&#map_range_enc, ty, out)
                    }
                }
            }
        } else {
            quote! {
                impl ::reylo::sqlx::Type<::reylo::sqlx::Postgres> for #ident {
                    fn type_info() -> ::reylo::sqlx::postgres::PgTypeInfo {
                        #type_info
                    }
                    fn compatible(ty: &::reylo::sqlx::postgres::PgTypeInfo) -> bool {
                        #compatible
                    }
                }
                impl ::reylo::sqlx::postgres::PgHasArrayType for #ident {
                    fn array_type_info() -> ::reylo::sqlx::postgres::PgTypeInfo {
                        #array_type_info
                    }
                    fn array_compatible(ty: &::reylo::sqlx::postgres::PgTypeInfo) -> bool {
                        match ::reylo::__private::unwrap_domain(ty).kind() {
                            ::reylo::sqlx::postgres::PgTypeKind::Array(element) => <Self as ::reylo::sqlx::Type<::reylo::sqlx::Postgres>>::compatible(element),
                            _ => false,
                        }
                    }
                }
                impl<'r> ::reylo::sqlx::Decode<'r, ::reylo::sqlx::Postgres> for #ident {
                    fn decode(value: ::reylo::sqlx::postgres::PgValueRef<'r>) -> ::core::result::Result<Self, ::reylo::sqlx::error::BoxDynError> {
                        match value.format() {
                            ::reylo::sqlx::postgres::PgValueFormat::Binary => <Self as ::reylo::__private::PgBinary>::decode_pg_binary(value.as_bytes()?, 0),
                            ::reylo::sqlx::postgres::PgValueFormat::Text => ::core::result::Result::Err("custom range text decoding is not supported: prepared binary queries are required".into()),
                        }
                    }
                }
                impl<'q> ::reylo::sqlx::Encode<'q, ::reylo::sqlx::Postgres> for #ident {
                    fn encode_by_ref(&self, buf: &mut ::reylo::sqlx::postgres::PgArgumentBuffer) -> ::core::result::Result<::reylo::sqlx::encode::IsNull, ::reylo::sqlx::error::BoxDynError> {
                        let r = &self.0;
                        let mapped = #map_range_enc;
                        ::reylo::__private::encode_pg_range(&mapped, buf)
                    }
                }
            }
        };
        self.items.push(quote! {
            #[doc(hidden)]
            struct #ident(#inner_ty);
            impl ::reylo::__private::PgBinary for #ident {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> ::core::result::Result<Self, ::reylo::__private::BoxError> {
                    let r = <#pg::PgRange<#sub_bin> as ::reylo::__private::PgBinary>::decode_pg_binary(bytes, 0)?;
                    ::core::result::Result::Ok(#ident(#map_range_dec))
                }
            }
            #driver_impls
        });
        self.codec_wrappers.insert(sql_name.to_string(), ident.clone());
        ident
    }

    /// A `::row(…)` or `::rows(…)` parameter's struct: one field per member of `s`, with `rename`
    /// keeping the SQL key, `skip_serializing_if` omitting a `?` non-null default when `None`, and
    /// `serialize_with` where the dialect's JSON reader expects a specific wire form.
    fn row_struct(&mut self, s: &StructType, label: &str) -> syn::Result<Ident> {
        if let Some(p) = s.patterns.first() {
            return Err(syn::Error::new(self.span, format!("{label} has a pattern field {:?}, which no Rust struct field names", p.pattern)));
        }
        let mut seen: HashMap<String, String> = HashMap::new();
        let parent_compares = std::mem::replace(&mut self.compares, true);
        let mut fields = Vec::with_capacity(s.fields.len());
        for f in &s.fields {
            let field = json_key_ident(&f.name).ok_or_else(|| syn::Error::new(self.span, format!("{label}'s member {:?} is no Rust field name: rename it", f.name)))?;
            if let Some(other) = seen.insert(field.to_string(), f.name.clone()) {
                return Err(syn::Error::new(self.span, format!("{label}'s members {:?} and {:?} are both the Rust field {field}: rename one", other, f.name)));
            }
            let omit = f.optional && !f.nullable;
            let field_ty = &f.ty;
            let shape = self.value(field_ty, &Place::new(&f.name), Use::StructField)?;
            let ty = if (f.nullable || f.optional) && !matches!(shape, Shape::Option(_)) {
                let inner = shape.ty();
                quote!(::core::option::Option<#inner>)
            } else {
                shape.ty()
            };
            let key = &f.name;
            let docs = names::docs(f.comment.as_deref());
            let field = self.wire_field(field_ty, key, &field, &ty, f.nullable || f.optional, omit);
            fields.push(quote!(#docs #field));
        }
        let base = names::type_name(label);
        let ident = self.name(base.clone(), format!("{base}Input"));
        let compares = self.compares.then(|| quote!(#[derive(::core::cmp::PartialEq)]));
        self.compares &= parent_compares;
        self.items.push(quote!(
            #[derive(::core::fmt::Debug, ::core::clone::Clone, ::reylo::serde::Serialize)]
            #compares
            #[serde(crate = "::reylo::serde")]
            pub struct #ident { #(#fields,)* }
        ));
        Ok(ident)
    }

    /// The function that writes the member or composite field `key` of `t` and refuses a value the database would
    /// change without an error, for a field that is an `Option` where it is `nullable`.
    fn checked_writer(&mut self, t: &Type, key: &str, nullable: bool) -> Option<String> {
        let (value, call) = match (&t.kind, nullable) {
            // Every database reads JSON's own null inside the rows as SQL NULL, and the statement passes over a
            // row where a member declared `not null` is NULL.
            (Kind::Json(_), true) => (quote!(::core::option::Option<T>), quote!(json_member(#key, value.as_ref(), serializer))),
            (Kind::Json(_), false) => (quote!(T), quote!(json_member(#key, ::core::option::Option::Some(value), serializer))),
            _ => return None,
        };
        Some(self.member_writer(&quote!(T: ::reylo::serde::Serialize,), &value, &quote!(::reylo::__private::#call)))
    }

    /// The function of the body `write` that writes a member, one for all those of one text.
    fn member_writer(&mut self, generics: &TokenStream2, value: &TokenStream2, write: &TokenStream2) -> String {
        let function = quote! {
            <#generics S: ::reylo::serde::Serializer>(value: &#value, serializer: S) -> ::core::result::Result<S::Ok, S::Error> { #write }
        };
        let kept = function.to_string();
        if let Some(writer) = self.codec_wrappers.get(&kept) {
            return writer.to_string();
        }
        let writer = format_ident!("__reylo_member_{}", self.codec_wrappers.len());
        self.items.push(quote!(fn #writer #function));
        self.codec_wrappers.insert(kept, writer.clone());
        writer.to_string()
    }

    /// The function that writes the member or composite field `key` of `t`, of the Rust type `ty`, within what
    /// `t` holds, where the database would round a value past it, and an array of any number of dimensions where
    /// its lists make one.
    fn fitted_writer(&mut self, t: &Type, key: &str, ty: &TokenStream2, nullable: bool) -> Option<String> {
        let (limit, nests, texts) = (self.limit(t), self.nests(t), self.member_in_text(t, nullable));
        if limit.is_none() && !nests && texts.is_none() {
            return None;
        }
        let write: syn::Path = syn::parse_str(self.field_wire(t).unwrap_or("::reylo::serde::Serialize::serialize")).ok()?;
        let even = nests.then(|| quote!(::reylo::__private::even::<_, S::Error>(#key, value)?;));
        let value = texts.map_or_else(|| quote!(value), |texts| quote!(&#texts));
        let value = limit.map_or_else(|| value.clone(), |limit| quote!(&::reylo::__private::fit_member::<_, S::Error>(#key, #limit, #value)?));
        Some(self.member_writer(&quote!(), ty, &quote!(#even #write(#value, serializer))))
    }

    /// A member's `value`, of a type with a text the project file asks for, as the codecs that write each one.
    fn member_in_text(&mut self, t: &Type, nullable: bool) -> Option<TokenStream2> {
        let mut of = t;
        while let Kind::Array(a) = &of.kind {
            of = &a.element.ty;
        }
        let bound = match &of.kind {
            Kind::Range(r) | Kind::Multirange(r) => &r.subtype,
            _ => of,
        };
        let ctor = match in_text(self.text_kind(bound)?) {
            Leaf::Codec { ctor, .. } => ctor,
            _ => return None,
        };
        let shape = self.value(t, &Place::new("member"), Use::StructField).ok()?;
        let shape = if nullable { Shape::Option(Box::new(shape)) } else { shape };
        let pg = self.pg_types();
        let range = quote!(#pg::PgRange { start: v.start.map(#ctor), end: v.end.map(#ctor) });
        Some(shape.map_leaves(quote!(::core::clone::Clone::clone(value)), &|v| match &of.kind {
            Kind::Range(_) => quote!({ let v = #v; #range }),
            Kind::Multirange(_) => quote!(#v.into_iter().map(|v| #range).collect::<::std::vec::Vec<_>>()),
            _ => quote!(#ctor(#v)),
        }))
    }

    /// The `reylo::__private::Limit` of a value of `t`, or of each element or bound of one: a decimal's digits, a
    /// text's length, MySQL's `YEAR`, and a time's digits where it keeps fewer than the microsecond's six every
    /// time is written with. SQLite holds a value to none.
    pub(crate) fn limit(&self, t: &Type) -> Option<TokenStream2> {
        self.limit_under(t, 6)
    }

    /// [`Types::limit`], a time's where it keeps fewer digits than `written`.
    fn limit_under(&self, t: &Type, written: u32) -> Option<TokenStream2> {
        let tick = match &t.kind {
            Kind::Array(a) => return self.limit_under(&a.element.ty, written),
            Kind::Range(r) | Kind::Multirange(r) => return self.limit_under(&r.subtype, written),
            Kind::Decimal(d) if self.dialect != Dialect::Sqlite => {
                let (precision, scale) = (d.precision?, d.max_scale?);
                return Some(quote!(::reylo::__private::Limit::Digits { precision: #precision, scale: #scale }));
            }
            Kind::String(_) if self.dialect == Dialect::Postgres && t.label.as_deref() == Some("char") => return Some(quote!(::reylo::__private::Limit::Char)),
            Kind::String(_) if self.dialect == Dialect::Postgres && t.label.as_deref() == Some("name") => return Some(quote!(::reylo::__private::Limit::Length { most: 63, bytes: true })),
            Kind::String(StringType { size: Some(size), .. }) if self.dialect != Dialect::Sqlite => {
                let (most, bytes) = (size.exact.or(size.max)?, size.unit.is_some());
                return Some(quote!(::reylo::__private::Limit::Length { most: #most, bytes: #bytes }));
            }
            // MySQL's `binary(16)` and `varbinary(16)`; Postgres's bytes of one size are addresses, each a type of its own.
            Kind::Bytes(BytesType { size: Some(size), .. }) if self.dialect == Dialect::Mysql => {
                let (most, exact) = (size.exact.or(size.max)?, size.exact.is_some());
                return Some(quote!(::reylo::__private::Limit::Bytes { most: #most, exact: #exact }));
            }
            Kind::Integer(_) if self.dialect == Dialect::Mysql && t.label.as_deref() == Some("year") => return Some(quote!(::reylo::__private::Limit::Year)),
            Kind::Time(t) => &t.tick,
            Kind::DateTime(t) => &t.tick,
            Kind::Instant(t) => &t.tick,
            Kind::Duration(t) => &t.tick,
            _ => return None,
        };
        let digits = match tick.as_deref()?.split_once('/') {
            Some((_, of)) => of.len() as u32 - 1,
            None if tick.as_deref() == Some("1") => 0,
            // An interval's minutes or hours alone (a tick of 60 or 3600 seconds), which Postgres cuts it to, but
            // from the microsecond it rounds the text to first.
            None => 6,
        };
        (self.dialect != Dialect::Sqlite && digits < written).then(|| quote!(::reylo::__private::Limit::Fraction(#digits)))
    }

    /// [`Types::limit`] of a member of a crate's own row type, whose composites reylo doesn't write and whose
    /// times may have a clock's nine digits.
    fn own_limit(&self, t: &Type) -> Option<TokenStream2> {
        match &t.kind {
            Kind::Array(a) => self.own_limit(&a.element.ty),
            Kind::Struct(s) => {
                let fields: Vec<_> = s.fields.iter().filter_map(|f| self.own_limit(&f.ty).map(|limit| (&f.name, limit))).map(|(name, limit)| quote!((#name, #limit))).collect();
                (!fields.is_empty()).then(|| quote!(::reylo::__private::Limit::Fields(&[#(#fields),*])))
            }
            // The hexadecimal digits a row's bytes are, which MySQL and SQLite read as NULL where they are none.
            Kind::Bytes(BytesType { size: None, .. }) if self.dialect != Dialect::Postgres => Some(quote!(::reylo::__private::Limit::Bytes { most: ::core::primitive::u64::MAX, exact: false })),
            Kind::Opaque if self.dialect == Dialect::Postgres && t.label.as_deref() == Some("money") => Some(quote!(::reylo::__private::Limit::Money)),
            _ => self.limit_under(t, 9),
        }
    }

    /// What writes a member of a crate's own row type, or each element of one, where the project file asks for its text.
    fn own_text(&self, t: &Type) -> Option<TokenStream2> {
        if let Kind::Array(a) = &t.kind {
            return self.own_text(&a.element.ty);
        }
        let kind = self.text_kind(t)?;
        match self.dialect {
            Dialect::Postgres => Some(quote!(::reylo::__private::text::pg_member::<#kind>)),
            Dialect::Mysql => Some(quote!(::reylo::__private::text::mysql_member::<#kind>)),
            _ => None,
        }
    }

    /// A MySQL SET's labels: one the SET lacks, MySQL leaves out of a row.
    fn set_labels(&self, t: &Type) -> Option<Vec<String>> {
        let Kind::Array(set) = &t.kind else { return None };
        let labels: Vec<String> = set.element.ty.list().filter(|_| self.is_set(t))?.texts().map(String::from).collect();
        (!labels.is_empty()).then_some(labels)
    }

    fn wire_field(&mut self, t: &Type, key: &str, field: &Ident, ty: &TokenStream2, nullable: bool, omit: bool) -> TokenStream2 {
        let mut attrs = vec![quote!(rename = #key)];
        if omit {
            attrs.push(quote!(skip_serializing_if = "::core::option::Option::is_none"));
        }
        let whole = self.of_whole_arrays(t).then(|| "::reylo::__private::whole_arrays".to_string());
        if let Some(path) = whole.or_else(|| self.checked_writer(t, key, nullable)).or_else(|| self.fitted_writer(t, key, ty, nullable)).or_else(|| self.field_wire(t).map(String::from)) {
            attrs.push(quote!(serialize_with = #path));
        }
        quote!(#[serde(#(#attrs),*)] pub #field: #ty)
    }

    /// A composite can double as a result column. A remote derive applies the same field
    /// serializers as a top-level row without changing the composite's ordinary JSON.
    fn pg_composite_wire(&mut self, t: &Type, s: &StructType) -> bool {
        let Some(composite) = self.composites.get_mut(&Self::composite_key(t, s)) else { return false };
        if std::mem::replace(&mut composite.wired, true) {
            return true;
        }
        let (ident, decls) = (composite.ident.clone(), composite.fields.clone());
        let fields = s.fields.iter().zip(decls)
            .map(|(f, (key, field, ty))| self.wire_field(&f.ty, &key, &field, &ty, f.nullable, false))
            .collect::<Vec<_>>();
        self.items.push(quote! {
            impl ::reylo::__private::Wire<::reylo::__private::PgWire> for #ident {
                fn serialize_wire<__ReyloSerializer: ::reylo::serde::Serializer>(&self, serializer: __ReyloSerializer) -> ::core::result::Result<__ReyloSerializer::Ok, __ReyloSerializer::Error> {
                    type __ReyloComposite = #ident;
                    #[derive(::reylo::serde::Serialize)]
                    #[serde(crate = "::reylo::serde", remote = "__ReyloComposite")]
                    struct __ReyloFields { #(#fields,)* }
                    __ReyloFields::serialize(self, serializer)
                }
            }
        });
        true
    }

    /// The `serialize_with` function a field of a `::row`/`::rows` struct needs so its JSON matches
    /// what the database's JSON reader expects, or `None` where default `serde::Serialize` matches.
    fn field_wire(&mut self, t: &Type) -> Option<&'static str> {
        if let Kind::Array(a) = &t.kind {
            if self.plain_array(t) {
                let elem = &a.element.ty;
                if self.dialect == Dialect::Postgres && matches!(elem.kind, Kind::Json(_)) {
                    return Some("::reylo::__private::pg_json_array_wire");
                }
                return self.field_wire(&a.element.ty);
            }
        }
        if let Some(e) = t.list() {
            if self.is_postgres_enum(t) || (self.is_text_list(&e.ty) && e.values.len() >= 2) {
                return None;
            }
            return self.field_wire(&e.ty);
        }
        match self.dialect {
            Dialect::Postgres => {
                if matches!(t.kind, Kind::Array(_)) {
                    match t.label.as_deref().map(bare) {
                        Some("vector") => {
                            self.vector_wire = true;
                            return Some("__reylo_pg_vector_wire");
                        }
                        Some("halfvec") => {
                            self.vector_wire = true;
                            self.halfvec_wire = true;
                            return Some("__reylo_pg_vector_wire");
                        }
                        _ => {}
                    }
                }
                if matches!(t.kind, Kind::Multirange(_)) {
                    return Some("::reylo::__private::pg_multirange_wire");
                }
                if matches!(t.kind, Kind::Geometry(_)) {
                    return Some("::reylo::__private::pg_hex_wire");
                }
                if matches!(t.label.as_deref(), Some("point" | "line" | "lseg" | "box" | "path" | "polygon" | "circle" | "inet" | "cidr" | "bit" | "varbit")) {
                    return Some("::reylo::__private::pg_wire");
                }
                let name = t.label.as_deref().map(bare).unwrap_or_default();
                if matches!(t.kind, Kind::Opaque) {
                    if name == "int2vector" {
                        return Some("::reylo::__private::pg_int2vector_wire");
                    }
                    if name == "oidvector" {
                        return Some("::reylo::__private::pg_oidvector_wire");
                    }
                }
                let needs = match &t.kind {
                    Kind::Struct(s) => self.pg_composite_wire(t, s),
                    Kind::Bytes(_) => name.is_empty() || name == "bytea",
                    Kind::Float(_) | Kind::Decimal(_) | Kind::Date(_) | Kind::Time(_) | Kind::DateTime(_) | Kind::Instant(_) | Kind::Duration(_) | Kind::Range(_) => true,
                    // Each a plain number or text on tokio-postgres ([`tokio_plain`]).
                    Kind::Integer(i) => i.bits == Some(32) && i.unsigned && name == "oid" && !self.on_tokio(),
                    Kind::Opaque => matches!(name, "money" | "cube") || !self.on_tokio() && (matches!(name, "ltree" | "lquery") || is_reg(name)),
                    Kind::Map(_) => name == "hstore",
                    _ => false,
                };
                needs.then_some("::reylo::__private::pg_wire")
            }
            Dialect::Mysql => {
                let name = t.label.as_deref().unwrap_or_default();
                if self.is_set(t) {
                    return Some("::reylo::__private::set_wire");
                }
                let is_bit1 = matches!(&t.kind, Kind::Array(a) if name == "bit" && a.size.as_ref().and_then(|s| s.exact) == Some(1));
                let needs = matches!(
                    &t.kind,
                    Kind::Boolean(_) | Kind::Bytes(_) | Kind::Geometry(_) | Kind::Float(_) | Kind::Decimal(_) | Kind::Date(_) | Kind::DateTime(_) | Kind::Instant(_) | Kind::Duration(_)
                ) || (matches!(&t.kind, Kind::Integer(_)) && name == "tinyint(1)")
                    || is_bit1;
                needs.then_some("::reylo::__private::mysql_wire")
            }
            // Neither takes rows, whose members this writes.
            Dialect::Sqlserver | Dialect::Clickhouse => None,
            Dialect::Sqlite => {
                let needs = match &t.kind {
                    Kind::Bytes(_) | Kind::Float(_) => true,
                    Kind::Union(_) => t.label.as_deref().is_some_and(|d| !is_bool(d) && matches!(affinity(d), Affinity::Blob | Affinity::Real)),
                    _ => false,
                };
                needs.then_some("::reylo::__private::sqlite_wire")
            }
        }
    }

    /// A JSON column: the values its JSON Schema admits, as a CHECK holds it to one, else any JSON.
    fn json_column(&mut self, j: &reylo_engine_core::types::JsonType, label: &Place) -> syn::Result<(TokenStream2, Leaf)> {
        let ty = match &j.schema {
            Some(schema) => self.schema_value(schema, label)?,
            None => None,
        };
        Ok(match ty {
            Some(ty) if !self.on_sqlx() => (ty.clone(), Leaf::Json(Some(ty))),
            Some(ty) => (quote!(::reylo::sqlx::types::Json<#ty>), Leaf::Json(Some(ty))),
            None => (quote!(::reylo::serde_json::Value), Leaf::Json(None)),
        })
    }

    /// How the value of `param` is checked: against a JSON Schema its statement writes, where it has a rule its
    /// type doesn't hold, and in a row type `own` to the crate, each member against its declaration.
    pub(crate) fn json_check(&mut self, param: &reylo_engine_core::api::Param, own: bool) -> Option<JsonCheck> {
        let name = param.name.clone();
        if let Some(schema) = &param.schema {
            return self.json_schema(schema, own).map(|schema| JsonCheck { name, of: Checks::Schema(schema) });
        }
        let (many, row) = match &param.ty.kind {
            Kind::Array(rows) if param.ty.label.is_none() => (true, &rows.element.ty),
            _ => (false, &param.ty),
        };
        let Kind::Struct(row) = (if row.label.is_none() { &row.kind } else { return None }) else { return None };
        let mut rules = Vec::new();
        for (i, f) in row.fields.iter().enumerate() {
            let (key, optional) = (&f.name, f.optional);
            if own && !f.nullable {
                rules.push(quote!((#key, ::reylo::__private::Rule::NotNull { optional: #optional })));
            }
            if let Some(labels) = self.set_labels(&f.ty).filter(|_| own) {
                rules.push(quote!((#key, ::reylo::__private::Rule::Set(&[#(#labels),*]))));
            }
            if own && self.dialect == Dialect::Mysql && matches!(f.ty.kind, Kind::Float(_) | Kind::Decimal(_)) {
                let narrows = matches!(&f.ty.kind, Kind::Float(float) if float.mantissa_bits <= 23);
                rules.push(quote!((#key, ::reylo::__private::Rule::Digits { narrows: #narrows })));
            }
            match (self.own_text(&f.ty), self.own_limit(&f.ty)) {
                _ if !own => {}
                (Some(write), limit) => {
                    let limit = limit.map_or_else(|| quote!(::core::option::Option::None), |limit| quote!(::core::option::Option::Some(#limit)));
                    rules.push(quote!((#key, ::reylo::__private::Rule::Text { limit: #limit, write: #write })));
                }
                (None, Some(limit)) => rules.push(quote!((#key, ::reylo::__private::Rule::Fits(#limit)))),
                (None, None) => {}
            }
            if let Some(schema) = param.members.get(i).and_then(|member| member.schema.as_ref()).and_then(|schema| self.json_schema(schema, own)) {
                rules.push(quote!((#key, ::reylo::__private::Rule::Schema(&#schema))));
            }
        }
        let form = if own { self.fields_form(row) } else { quote!(::reylo::__private::Form::Any) };
        (own || !rules.is_empty()).then_some(JsonCheck { name, of: Checks::Members { many, form, rules } })
    }

    /// `reylo::__private::Form` of a row or a row value.
    fn fields_form(&self, row: &StructType) -> TokenStream2 {
        let fields = row.fields.iter().map(|f| {
            let (name, form) = (&f.name, self.form(&f.ty));
            quote!((#name, #form))
        });
        quote!(::reylo::__private::Form::Fields(&[#(#fields),*]))
    }

    /// `reylo::__private::Form` of a value inside one.
    fn form(&self, t: &Type) -> TokenStream2 {
        match &t.kind {
            Kind::Struct(s) => self.fields_form(s),
            // One of JSON has one dimension, whose values may be lists of their own.
            Kind::Array(a) if self.dialect == Dialect::Postgres && self.plain_array(t) && !matches!(a.element.ty.kind, Kind::Json(_) | Kind::JsonEncoded(_)) => {
                let of = self.form(&a.element.ty);
                quote!(::reylo::__private::Form::Array(&#of))
            }
            _ => quote!(::reylo::__private::Form::Any),
        }
    }

    /// The item that holds `schema`, where the type a value of it is sent from doesn't hold it: one `own` to the
    /// crate may hold anything.
    fn json_schema(&mut self, schema: &serde_json::Value, own: bool) -> Option<Ident> {
        let any = matches!(schema, serde_json::Value::Bool(true)) || schema.as_object().is_some_and(|m| m.is_empty());
        if any || !own && holds(schema) {
            return None;
        }
        let ident = format_ident!("__REYLO_SCHEMA_{}", self.items.len());
        let text = schema.to_string();
        self.items.push(quote!(static #ident: ::reylo::__private::JsonSchema = ::reylo::__private::JsonSchema::new(#text);));
        Some(ident)
    }

    /// The Rust type of the values a canonical JSON Schema admits (the vocabulary
    /// `schema_type::type_schema` writes), as serde reads them, `Option` where one may be null:
    /// `None` where only `serde_json::Value` holds them all, as a union of several kinds or a
    /// tuple does.
    fn schema_value(&mut self, schema: &serde_json::Value, label: &Place) -> syn::Result<Option<TokenStream2>> {
        Ok(self.schema_parts(schema, label)?.map(|(ty, null)| if null { quote!(::core::option::Option<#ty>) } else { ty }))
    }

    /// [`Types::schema_value`] as its type and whether the value may be null.
    fn schema_parts(&mut self, schema: &serde_json::Value, label: &Place) -> syn::Result<Option<(TokenStream2, bool)>> {
        let mut members = Vec::new();
        let mut null = false;
        schema_members(schema, &mut members, &mut null);
        // Text beside a string, as an infinite date's `infinity` beside its date: the string.
        if members.iter().any(|m| matches!(m, SchemaMember::Kind("string", _))) {
            members.retain(|m| !matches!(m, SchemaMember::Literals(values) if values.iter().all(|v| v.is_string())));
        }
        alike(&mut members);
        if let Some(merged) = same_keys(&members) {
            return Ok(self.schema_parts(&merged, label)?.map(|(ty, _)| (ty, null)));
        }
        let ty = match members.as_slice() {
            // A number that may be an integer or a float, as SQLite writes an INTEGER column's value or
            // a sum, or a BIGINT column's under `int64`: serde_json's Number, which holds either as it is
            // written.
            [SchemaMember::Kind("number", m)] if m.get("format").is_some_and(|f| f == "int64") => Some(quote!(::reylo::serde_json::Number)),
            [SchemaMember::Kind("integer", _), SchemaMember::Kind("number", _)] | [SchemaMember::Kind("number", _), SchemaMember::Kind("integer", _)] => Some(quote!(::reylo::serde_json::Number)),
            [SchemaMember::Literals(values)] => {
                if values.iter().all(|v| v.is_string()) {
                    Some(quote!(::std::string::String))
                } else if values.iter().all(|v| v.is_i64()) {
                    Some(quote!(i64))
                } else if values.iter().all(|v| v.is_u64()) {
                    Some(quote!(u64))
                } else if values.iter().all(|v| v.is_number()) {
                    Some(quote!(f64))
                } else if values.iter().all(|v| v.is_boolean()) {
                    Some(quote!(bool))
                } else {
                    None
                }
            }
            [SchemaMember::Kind("string", _)] => Some(quote!(::std::string::String)),
            [SchemaMember::Kind("integer", m)] => Some(integer_type(m)),
            [SchemaMember::Kind("number", _)] => Some(quote!(f64)),
            [SchemaMember::Kind("boolean", _)] => Some(quote!(bool)),
            // A tuple has no one element type.
            [SchemaMember::Kind("array", m)] if !m.contains_key("prefixItems") => {
                let element = match m.get("items") {
                    Some(items) => self.schema_value(items, &label.item())?,
                    None => None,
                };
                let element = element.unwrap_or_else(|| quote!(::reylo::serde_json::Value));
                Some(quote!(::std::vec::Vec<#element>))
            }
            [SchemaMember::Kind("object", m)] => self.schema_object(m, label)?,
            // Any value, or one of several kinds.
            _ => None,
        };
        // An array's or an object's type reads each value inside it as that value's own, which refuses
        // a decimal under its name.
        if ty.is_none() || !matches!(members.as_slice(), [SchemaMember::Kind("array" | "object", _)]) {
            self.reads_exactly(schema, label)?;
        }
        Ok(ty.map(|ty| (ty, null)))
    }

    /// Refuses a value read whole, as one number or as any JSON, that may hold a decimal: serde_json
    /// reads a number with a fraction as an f64, which rounds it.
    fn reads_exactly(&self, schema: &serde_json::Value, label: &Place) -> syn::Result<()> {
        if holds_decimal(schema) { Err(self.rounded(label)) } else { Ok(()) }
    }

    fn rounded(&self, label: &Place) -> syn::Error {
        let text = match self.dialect {
            Dialect::Mysql => "cast(x as char)",
            Dialect::Sqlserver => "cast(x as varchar(40))",
            Dialect::Clickhouse => "toString(x)",
            Dialect::Postgres | Dialect::Sqlite => "x::text",
        };
        syn::Error::new(self.span, format!("{label} holds a decimal inside JSON, where serde_json rounds one: cast it to text there, as `{text}`"))
    }

    /// An object a JSON Schema describes: a struct of its properties, each one the object may
    /// leave out an `Option`; with the keys it doesn't name, where it admits others, kept in
    /// `additional_properties`, so that a value read and written back loses none. One that names
    /// no property is a map.
    fn schema_object(&mut self, m: &serde_json::Map<String, serde_json::Value>, label: &Place) -> syn::Result<Option<TokenStream2>> {
        let empty = serde_json::Map::new();
        let properties = m.get("properties").and_then(|p| p.as_object()).unwrap_or(&empty);
        let required: BTreeSet<&str> = m.get("required").and_then(|r| r.as_array()).into_iter().flatten().filter_map(|k| k.as_str()).collect();
        let additional = m.get("additionalProperties").unwrap_or(&serde_json::Value::Bool(true));
        let closed = *additional == serde_json::Value::Bool(false);
        if properties.is_empty() {
            let value = match additional {
                serde_json::Value::Bool(_) => None,
                schema => self.schema_value(schema, &label.inside("value"))?,
            };
            let value = value.unwrap_or_else(|| quote!(::reylo::serde_json::Value));
            return Ok(Some(quote!(::std::collections::BTreeMap<::std::string::String, #value>)));
        }
        // A table's row may stand at two places of a document, whose columns are of one place.
        let written = format!("{}\0{}", label.path, serde_json::to_string(m).unwrap_or_default());
        if let Some(ident) = self.objects.get(&written) {
            return Ok(Some(quote!(#ident)));
        }
        let mut idents = BTreeSet::new();
        let mut fields = Vec::new();
        for (key, property) in properties {
            // A key that is no Rust name, or two that read as one, leave the object untyped.
            let Some(field) = json_key_ident(key) else { return Ok(None) };
            if !idents.insert(field.to_string()) {
                return Ok(None);
            }
            let (inner, null) = self.schema_parts(property, &label.inside(key))?.unwrap_or_else(|| (quote!(::reylo::serde_json::Value), false));
            let docs = names::docs(property.get("description").and_then(|d| d.as_str()));
            let ty = if null { quote!(::core::option::Option<#inner>) } else { inner };
            fields.push(if required.contains(key.as_str()) {
                quote!(#docs #[serde(rename = #key)] pub #field: #ty)
            } else {
                // A key the object may leave out reads as None, and None leaves it out. One that is null is there.
                quote!(#docs #[serde(rename = #key, default, deserialize_with = "::reylo::__private::given", skip_serializing_if = "::core::option::Option::is_none")] pub #field: ::core::option::Option<#ty>)
            });
        }
        if !closed {
            self.reads_exactly(additional, &label.inside("value"))?;
            let mut rest = String::from("additional_properties");
            while idents.contains(&rest) {
                rest.push('_');
            }
            let rest = format_ident!("{}", rest);
            let (writer, named) = (format_ident!("__reylo_rest_{}", self.items.len()), properties.keys());
            self.items.push(quote! {
                fn #writer<S: ::reylo::serde::Serializer>(rest: &::reylo::serde_json::Map<::std::string::String, ::reylo::serde_json::Value>, serializer: S) -> ::core::result::Result<S::Ok, S::Error> {
                    ::reylo::__private::json_rest(&[#(#named),*], rest, serializer)
                }
            });
            let writer = writer.to_string();
            fields.push(quote!(#[serde(flatten, serialize_with = #writer)] pub #rest: ::reylo::serde_json::Map<::std::string::String, ::reylo::serde_json::Value>));
        }
        let ident = self.name_at(label, "Object");
        self.items.push(quote!(
            #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::cmp::PartialEq, ::reylo::serde::Serialize, ::reylo::serde::Deserialize)]
            #[serde(crate = "::reylo::serde")]
            pub struct #ident { #(#fields,)* }
        ));
        self.objects.insert(written, ident.clone());
        Ok(Some(quote!(#ident)))
    }

    fn decimal(&self, label: &str) -> syn::Result<TokenStream2> {
        let crates = self.crates();
        match self.options.decimals {
            Some(Decimals::RustDecimal) => Ok(quote!(#crates::Decimal)),
            Some(Decimals::BigDecimal) => Ok(quote!(#crates::BigDecimal)),
            None => Err(self.off(label, "a decimal", "decimal", self.codecs.decimal.map(|c| c.name()), "rust_decimal or bigdecimal")),
        }
    }

    fn pgvector(&self, codec: Codec, label: &str) -> syn::Result<TokenStream2> {
        match (self.options.pgvector, codec) {
            (true, Codec::Vector) => Ok(quote!(::pgvector::Vector)),
            (true, Codec::HalfVector) => Ok(quote!(::pgvector::HalfVector)),
            (false, Codec::Vector) => Err(syn::Error::new(self.span, format!("{label} is a pgvector vector: enable reylo's pgvector feature, and depend on the pgvector crate"))),
            (false, Codec::HalfVector) => Err(syn::Error::new(self.span, format!("{label} is a pgvector halfvec: enable reylo's pgvector feature, and depend on the pgvector crate with its halfvec feature"))),
        }
    }

    /// An inet or a cidr. ipnetwork's version differs between sqlx 0.8 and 0.9, so reylo can't turn on
    /// its serde support for the one sqlx names.
    fn network(&mut self, label: &str) -> syn::Result<TokenStream2> {
        let crates = self.crates();
        match self.options.networks {
            Some(Networks::IpNetwork) => {
                self.serialize = false;
                Ok(quote!(#crates::ipnetwork::IpNetwork))
            }
            Some(Networks::IpNet) => Ok(quote!(#crates::ipnet::IpNet)),
            None => Err(self.off(label, "a network address", "inet", self.codecs.inet.map(|c| c.name()), "ipnetwork or ipnet")),
        }
    }

    fn mac_address(&self, label: &str) -> syn::Result<TokenStream2> {
        if self.options.mac_address {
            let crates = self.crates();
            Ok(quote!(#crates::mac_address::MacAddress))
        } else {
            Err(syn::Error::new(self.span, format!("{label} is a MAC address: enable reylo's mac_address feature")))
        }
    }

    /// A bit string. bit-vec's version differs between sqlx 0.8 and 0.9, so reylo can't turn on its
    /// serde support for the one sqlx names.
    fn bit_vec(&mut self, label: &str) -> syn::Result<TokenStream2> {
        if self.options.bit_vec {
            self.serialize = false;
            let crates = self.crates();
            Ok(quote!(#crates::BitVec))
        } else {
            Err(syn::Error::new(self.span, format!("{label} is a bit string: enable reylo's bit-vec feature")))
        }
    }

    fn uuid(&self, label: &str) -> syn::Result<TokenStream2> {
        if self.options.uuid {
            let crates = self.crates();
            Ok(quote!(#crates::Uuid))
        } else {
            Err(syn::Error::new(self.span, format!("{label} is a uuid: enable reylo's uuid feature")))
        }
    }

    /// A date's or a time's type in the crate reylo's features pick, read and bound as `leaf` says,
    /// or through `reylo::__private::Jiff` for jiff's.
    fn date_type(&self, label: &str, chrono: TokenStream2, time: TokenStream2, jiff: TokenStream2, leaf: Leaf) -> syn::Result<(TokenStream2, Leaf)> {
        let crates = self.crates();
        match self.options.dates {
            _ if self.jiff => Ok(via_jiff(quote!(::reylo::__private::jiff::#jiff))),
            Some(Dates::Chrono) => Ok((quote!(#crates::chrono::#chrono), leaf)),
            Some(Dates::Time) => Ok((quote!(#crates::time::#time), leaf)),
            None => Err(self.no_dates(label)),
        }
    }

    /// A date and time with the offset it was written in, SQL Server's `datetimeoffset`.
    fn zoned(&self) -> Option<TokenStream2> {
        let crates = self.crates();
        match self.options.dates {
            _ if self.jiff => Some(quote!(::reylo::__private::jiff::ZonedDateTime)),
            Some(Dates::Chrono) => Some(quote!(#crates::chrono::DateTime<#crates::chrono::FixedOffset>)),
            Some(Dates::Time) => Some(quote!(#crates::time::OffsetDateTime)),
            None => None,
        }
    }

    /// Whether the project file asks for jiff's types and its feature is off: jiff alone has a type for a
    /// duration, which any other library leaves to sqlx.
    fn jiff_is_off(&self) -> bool {
        self.codecs.dates == Some(RustDates::Jiff) && !self.jiff
    }

    fn no_dates(&self, label: &str) -> syn::Error {
        self.off(label, "a date or time", "dates", self.codecs.dates.map(|c| c.name()), "jiff, time or chrono")
    }

    /// A value whose crate no feature turns on: which feature to enable, the one the project file's
    /// `rust.codecs` names alone where it names one.
    fn off(&self, label: &str, what: &str, family: &str, asked: Option<&str>, any: &str) -> syn::Error {
        syn::Error::new(self.span, match asked {
            Some(krate) => format!("{label} is {what}, which the project file reads as {krate}'s (rust.codecs.{family}): enable reylo's {krate} feature"),
            None => format!("{label} is {what}: enable reylo's {any} feature"),
        })
    }

    /// A value SQLite stores as any kind, whatever its column is declared, with the casts to what one
    /// of its name holds, the likelier first: SQLite reads text cast to a real as the number it begins
    /// with (`'2024-10-20'` as 2024), and compares a number cast to text as text. `NUMERIC` is also
    /// what the engine names a value of columns declared differently, which may be two dates, and `NUM`
    /// what SQLite declares either in a `create table … as select`.
    fn undecided(&self, label: &str, declared: &str, at: Use) -> syn::Error {
        let name = declared.to_ascii_uppercase();
        let holds: &[(&str, &str)] = if name == "NUMERIC" || name == "NUM" {
            &[("real", ""), ("integer", " for whole numbers"), ("text", " for a date or other text")]
        } else if name.starts_with("NUM") || name.starts_with("DEC") || name.contains("MONEY") {
            &[("real", ""), ("integer", " for whole numbers")]
        } else if name.contains("DATE") || name.contains("TIME") {
            &[("text", ""), ("integer", " for Unix time")]
        } else if name.contains("UUID") || name.contains("GUID") {
            &[("text", ""), ("blob", " for its 16 bytes")]
        } else if name.contains("BINARY") || name == "BYTEA" {
            &[("blob", "")]
        } else {
            &[("text", ""), ("real", " for a number")]
        };
        let written = match at {
            Use::Param if label.bytes().all(|b| b.is_ascii_digit()) => format!("?{label}"),
            Use::Param => format!(":{label}"),
            Use::Column | Use::StructField | Use::Inside => label.to_string(),
        };
        let casts: Vec<String> = holds.iter().map(|(to, when)| if at == Use::StructField { format!("`{written} {to}`{when}") } else { format!("`cast({written} as {to})`{when}") }).collect();
        let how = if at == Use::StructField { "write its type in the row as the one it holds" } else { "cast it in the statement to the one it holds" };
        let also = match at {
            // An insert takes a member of its column's affinity alone, which a select's need not have.
            Use::StructField => format!("; an insert selects such rows, as `insert into t ({written}) select {written} from :rows::rows({written} …)`"),
            // Reached for a date column only where no feature reads it ([`Types::sqlite_date`]).
            Use::Column if sqlite_date_types(declared).is_some() => format!("; reylo's {} feature reads its text with no cast", self.codecs.dates.map_or("jiff, chrono or time", |c| c.name())),
            Use::Column if name == "UUID" => "; reylo's uuid feature reads either with no cast".to_string(),
            Use::Param if name == "UUID" => "; a `check (typeof(…) = 'blob')` on the column types it with no cast".to_string(),
            _ => String::new(),
        };
        syn::Error::new(self.span, format!("{written} is declared {declared}, which can hold an integer, a real, text or bytes: {how}, as {}{also}", casts.join(", or ")))
    }

    fn any_value(&self, label: &str) -> syn::Error {
        let (integer, text) = match self.dialect {
            Dialect::Mysql => ("signed", "char"),
            Dialect::Sqlserver => ("bigint", "nvarchar(max)"),
            Dialect::Clickhouse => ("Int64", "String"),
            Dialect::Postgres | Dialect::Sqlite => ("integer", "text"),
        };
        syn::Error::new(self.span, format!("{label} may hold a value of any type: cast it in the statement to the one it holds, as `cast({label} as {integer})`, or `cast({label} as {text})` for a date or other text"))
    }

    fn unsupported(&self, label: &str, t: &Type, hint: &str) -> syn::Error {
        let what = t.label.clone().unwrap_or_else(|| t.short());
        let hint = if hint.is_empty() { String::new() } else { format!(": {hint}") };
        syn::Error::new(self.span, format!("{label}: Reylo has no Rust type for {what} yet{hint}"))
    }
}

/// One kind of value a canonical JSON Schema admits, besides null.
enum SchemaMember<'a> {
    /// A `type`, with the keywords beside it (`items`, `properties`, …).
    Kind(&'a str, &'a serde_json::Map<String, serde_json::Value>),
    /// An `enum`'s values.
    Literals(Vec<&'a serde_json::Value>),
    /// Any value, as `true` or `{}` admit.
    Any,
}

/// A schema's keywords but `left`.
fn without(schema: &serde_json::Map<String, serde_json::Value>, left: &[&str]) -> BTreeMap<String, serde_json::Value> {
    schema.iter().filter(|(key, _)| !left.contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect()
}

/// Leaves one of the members that differ in the values they list alone: lists, and a type beside a list of
/// its own values.
fn alike(members: &mut Vec<SchemaMember>) {
    let mut kept: Vec<SchemaMember> = Vec::with_capacity(members.len());
    for member in members.drain(..) {
        let same = kept.iter_mut().find(|known| match (&**known, &member) {
            (SchemaMember::Literals(_), SchemaMember::Literals(_)) => true,
            // Their `type` says whether each may be null too.
            (SchemaMember::Kind(a, m), SchemaMember::Kind(b, n)) => a == b && without(m, &["enum", "type"]) == without(n, &["enum", "type"]),
            _ => false,
        });
        match (same, member) {
            (Some(SchemaMember::Literals(known)), SchemaMember::Literals(values)) => known.extend(values),
            (Some(_), _) => {}
            (None, member) => kept.push(member),
        }
    }
    *members = kept;
}

/// Several objects of the same keys as one, each of whose values is what it is in any of them: the
/// branches of a `case` build such objects, where what each knows of its row is all they differ in.
fn same_keys(members: &[SchemaMember]) -> Option<serde_json::Value> {
    let objects: Vec<_> = members.iter().map(|member| match member {
        SchemaMember::Kind("object", m) => Some((*m, m.get("properties")?.as_object().filter(|p| !p.is_empty())?)),
        _ => None,
    }).collect::<Option<_>>()?;
    let [(first, properties), rest @ ..] = objects.as_slice() else { return None };
    if rest.is_empty() || rest.iter().any(|(m, p)| without(m, &["properties"]) != without(first, &["properties"]) || !p.keys().eq(properties.keys())) {
        return None;
    }
    let mut merged = (*first).clone();
    let each = properties.keys().map(|key| (key.clone(), serde_json::json!({ "anyOf": objects.iter().map(|(_, p)| &p[key]).collect::<Vec<_>>() }))).collect();
    merged.insert("properties".into(), serde_json::Value::Object(each));
    Some(serde_json::Value::Object(merged))
}

/// The Rust integer of the values an integer's JSON Schema admits: the one its width's format names, else an `i64`, as a CHECK's schema
/// reads, or a `u64` where its bounds need one; and a JSON number where they pass 64 bits.
fn integer_type(m: &serde_json::Map<String, serde_json::Value>) -> TokenStream2 {
    match m.get("format").and_then(|f| f.as_str()) {
        Some("int8") => return quote!(i8),
        Some("uint8") => return quote!(u8),
        Some("int16") => return quote!(i16),
        Some("uint16") => return quote!(u16),
        Some("int32") => return quote!(i32),
        Some("uint32") => return quote!(u32),
        Some("int64") => return quote!(i64),
        Some("uint64") => return quote!(u64),
        _ => {}
    }
    let bound = |key: &str| m.get(key).map(|v| v.as_i64().map(i128::from).or_else(|| v.as_u64().map(i128::from)));
    match (bound("minimum"), bound("maximum")) {
        (Some(None), _) | (_, Some(None)) => quote!(::reylo::serde_json::Number),
        (min, Some(Some(max))) if max > i128::from(i64::MAX) => if min.flatten().is_some_and(|min| min >= 0) { quote!(u64) } else { quote!(::reylo::serde_json::Number) },
        _ => quote!(i64),
    }
}

/// Whether a value `schema` describes may be a decimal, a number of the format `decimal`, or hold one
/// at any depth: in a union's members, an array's items or an object's values.
fn holds_decimal(schema: &serde_json::Value) -> bool {
    let decimal = schema.get("format").and_then(|f| f.as_str()) == Some("decimal") && schema.get("type").is_some_and(|t| t == "number" || t.as_array().is_some_and(|ts| ts.iter().any(|t| t == "number")));
    let lists = ["anyOf", "prefixItems"].into_iter().filter_map(|key| schema.get(key)?.as_array()).flatten();
    let values = schema.get("properties").and_then(|p| p.as_object()).into_iter().flat_map(|p| p.values());
    let rest = ["items", "additionalProperties"].into_iter().filter_map(|key| schema.get(key));
    decimal || lists.chain(values).chain(rest).any(holds_decimal)
}

/// The kinds `schema` admits, an `anyOf`'s and a `type` list's each one, into `members`, and
/// whether it admits null into `null`.
fn schema_members<'a>(schema: &'a serde_json::Value, members: &mut Vec<SchemaMember<'a>>, null: &mut bool) {
    let serde_json::Value::Object(m) = schema else {
        // `false` admits nothing, and `true` anything.
        if *schema != serde_json::Value::Bool(false) {
            members.push(SchemaMember::Any);
        }
        return;
    };
    if m.get("not").is_some_and(|n| *n == serde_json::Value::Bool(true) || n.as_object().is_some_and(serde_json::Map::is_empty)) {
        return;
    }
    if let Some(serde_json::Value::Array(all)) = m.get("anyOf") {
        for s in all {
            schema_members(s, members, null);
        }
        return;
    }
    if let Some(serde_json::Value::Array(values)) = m.get("enum") {
        *null |= values.iter().any(|v| v.is_null());
        let values: Vec<_> = values.iter().filter(|v| !v.is_null()).collect();
        // Numbers listed over their type, as a statement's constants are (`1` over an `int4`), are
        // read as any number of it: an integer's of its width, and a float's as a float, which a
        // document may write `1.0`.
        match m.get("type").and_then(|kind| kind.as_str()) {
            _ if values.is_empty() => {}
            Some("number") => members.push(SchemaMember::Kind("number", m)),
            Some("integer") if m.contains_key("format") => members.push(SchemaMember::Kind("integer", m)),
            _ => members.push(SchemaMember::Literals(values)),
        }
        return;
    }
    let kinds: Vec<&str> = match m.get("type") {
        Some(serde_json::Value::String(kind)) => vec![kind],
        Some(serde_json::Value::Array(kinds)) => kinds.iter().filter_map(|k| k.as_str()).collect(),
        _ => Vec::new(),
    };
    if kinds.is_empty() {
        members.push(SchemaMember::Any);
    }
    for kind in kinds {
        if kind == "null" {
            *null = true;
        } else {
            members.push(SchemaMember::Kind(kind, m));
        }
    }
}

/// A JSON object's key as a struct field: the key itself where it is a Rust name, else with each
/// character no Rust name holds written `_` (`font-size` as `font_size`); `None` for a key that
/// leaves nothing to name.
fn json_key_ident(key: &str) -> Option<Ident> {
    let mut name: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        name.insert(0, '_');
    }
    if name.chars().all(|c| c == '_') {
        return None;
    }
    crate::field_ident(&name, Span::call_site()).ok()
}

/// An enum of `values` named `ident`, with `reylo::Enum` (of the Postgres type `type_name`, or of
/// no type for a list), an inherent `label`, serde's `Serialize` as its value, and `more`.
pub fn enum_tokens(ident: &Ident, type_name: &str, values: &[String], more: TokenStream2) -> TokenStream2 {
    let variants: Vec<Ident> = names::variants(values).iter().map(|v| format_ident!("{}", v)).collect();
    let trait_impl = enum_impl(ident, type_name, values);
    quote!(
        #[allow(non_camel_case_types)]
        #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq, ::core::hash::Hash)]
        pub enum #ident { #(#variants,)* }
        impl #ident {
            /// The value the database stores.
            #[allow(dead_code)]
            pub const fn label(self) -> &'static str {
                match self { #(#ident::#variants => #values,)* }
            }
        }
        #trait_impl
        impl ::reylo::serde::Serialize for #ident {
            fn serialize<S: ::reylo::serde::Serializer>(&self, serializer: S) -> ::core::result::Result<S::Ok, S::Error> {
                serializer.serialize_str(::reylo::Enum::label(*self))
            }
        }
        #more
    )
}

/// `reylo::Enum` for the enum `ident` of `values`, whose variants are named by [`names::variants`],
/// and `reylo::HasLabel` for each value, so that a list's value casts into it. A Postgres enum
/// type's `Id` is the type (`reylo::EnumId`), and a list's its values (`reylo::Labels`). Each value is
/// named by its hash as a number, not by a call of `reylo::__private::label_hash`, which is the same: the
/// compiler compares each two impls of a trait for one type, at once by two numbers and by evaluating a
/// call otherwise, which took a list of 5,000 values most of a minute.
pub fn enum_impl(ident: &Ident, type_name: &str, values: &[String]) -> TokenStream2 {
    let variants: Vec<Ident> = names::variants(values).iter().map(|v| format_ident!("{}", v)).collect();
    let id = if type_name.is_empty() {
        let labels = label_tree(values);
        quote!(::reylo::Labels<#labels>)
    } else {
        let hash = proc_macro2::Literal::u64_suffixed(enum_hash(type_name, values));
        quote!(::reylo::EnumId<#hash>)
    };
    let hashes = values.iter().map(|value| label_hash(value));
    quote!(
        #(impl ::reylo::HasLabel<#hashes> for #ident {
            const VARIANT: Self = #ident::#variants;
        })*
        impl ::reylo::Enum for #ident {
            type Id = #id;
            const TYPE: &'static str = #type_name;
            const LABELS: &'static [&'static str] = &[#(#values),*];
            fn label(self) -> &'static str {
                match self { #(#ident::#variants => #values,)* }
            }
            fn from_label(label: &str) -> ::core::option::Option<Self> {
                match label {
                    #(#values => ::core::option::Option::Some(#ident::#variants),)*
                    _ => ::core::option::Option::None,
                }
            }
        }
    )
}

/// A list's values as `reylo::Labels` holds them: each value's `reylo::Label`, in a balanced tree of
/// pairs, so that proving a cast recurses about log2 of the count deep, within the compiler's
/// default recursion limit for any list a database holds.
fn label_tree(values: &[String]) -> TokenStream2 {
    match values {
        [] => quote!(()),
        [value] => {
            let hash = label_hash(value);
            quote!(::reylo::Label<#hash>)
        }
        _ => {
            let (first, rest) = values.split_at(values.len() / 2);
            let (first, rest) = (label_tree(first), label_tree(rest));
            quote!((#first, #rest))
        }
    }
}

/// The hash that names a value of a list as a type (`reylo::Label`), as `reylo::__private::label_hash`
/// computes it.
fn label_hash(value: &str) -> proc_macro2::Literal {
    proc_macro2::Literal::u64_suffixed(enum_hash(value, &[]))
}

/// FNV-1a over the type's name and each value, each ended by a zero byte: the same for every Rust
/// enum of one Postgres enum type, so it names the type as a type (`reylo::EnumId`).
pub fn enum_hash(type_name: &str, values: &[String]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in std::iter::once(type_name).chain(values.iter().map(String::as_str)) {
        for byte in part.bytes().chain([0]) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

/// A Postgres enum type `name` as the Rust enum `ident`, with sqlx's impls, which find the type
/// by its name at run time.
pub fn postgres_enum_tokens(ident: &Ident, name: &str, values: &[String]) -> TokenStream2 {
    enum_tokens(ident, name, values, postgres_impls(ident, name))
}

/// sqlx's impls for the enum `ident` of the Postgres enum type `name`: decoded from its value's
/// text, encoded as it, and the type found by its name at run time.
pub fn postgres_impls(ident: &Ident, name: &str) -> TokenStream2 {
    let (message, asked) = (format!("is no value of {name}"), quoted(name));
    quote!(
        impl ::reylo::sqlx::Type<::reylo::sqlx::Postgres> for #ident {
            fn type_info() -> ::reylo::sqlx::postgres::PgTypeInfo {
                ::reylo::sqlx::postgres::PgTypeInfo::with_name(#asked)
            }
            fn compatible(ty: &::reylo::sqlx::postgres::PgTypeInfo) -> bool {
                ::reylo::__private::is_named(ty, #name)
            }
        }
        impl ::reylo::sqlx::postgres::PgHasArrayType for #ident {
            // The array type of the enum, whatever Postgres named it, and one whose element is the enum.
            fn array_type_info() -> ::reylo::sqlx::postgres::PgTypeInfo {
                ::reylo::sqlx::postgres::PgTypeInfo::array_of(#asked)
            }
            fn array_compatible(ty: &::reylo::sqlx::postgres::PgTypeInfo) -> bool {
                match ty.kind() {
                    ::reylo::sqlx::postgres::PgTypeKind::Array(element) => <Self as ::reylo::sqlx::Type<::reylo::sqlx::Postgres>>::compatible(element),
                    _ => false,
                }
            }
        }
        impl<'r> ::reylo::sqlx::Decode<'r, ::reylo::sqlx::Postgres> for #ident {
            fn decode(value: ::reylo::sqlx::postgres::PgValueRef<'r>) -> ::core::result::Result<Self, ::reylo::sqlx::error::BoxDynError> {
                let text = <&str as ::reylo::sqlx::Decode<'r, ::reylo::sqlx::Postgres>>::decode(value)?;
                <#ident as ::reylo::Enum>::from_label(text).ok_or_else(|| ::std::format!("{text:?} {}", #message).into())
            }
        }
        impl<'q> ::reylo::sqlx::Encode<'q, ::reylo::sqlx::Postgres> for #ident {
            fn encode_by_ref(&self, buf: &mut ::reylo::sqlx::postgres::PgArgumentBuffer) -> ::core::result::Result<::reylo::sqlx::encode::IsNull, ::reylo::sqlx::error::BoxDynError> {
                <&str as ::reylo::sqlx::Encode<'q, ::reylo::sqlx::Postgres>>::encode_by_ref(&::reylo::Enum::label(*self), buf)
            }
        }
    )
}

/// sqlx's impls for the enum `ident` of a list of text values on `db` (`Postgres`, `MySql` or
/// `Sqlite`): decoded from text, a value outside the list an error, and encoded as text.
pub fn text_impls(ident: &Ident, db: &TokenStream2) -> TokenStream2 {
    quote!(
        impl ::reylo::sqlx::Type<::reylo::sqlx::#db> for #ident {
            fn type_info() -> <::reylo::sqlx::#db as ::reylo::sqlx::Database>::TypeInfo {
                <str as ::reylo::sqlx::Type<::reylo::sqlx::#db>>::type_info()
            }
            fn compatible(ty: &<::reylo::sqlx::#db as ::reylo::sqlx::Database>::TypeInfo) -> bool {
                <str as ::reylo::sqlx::Type<::reylo::sqlx::#db>>::compatible(ty)
            }
        }
        impl<'r> ::reylo::sqlx::Decode<'r, ::reylo::sqlx::#db> for #ident {
            fn decode(value: <::reylo::sqlx::#db as ::reylo::sqlx::Database>::ValueRef<'r>) -> ::core::result::Result<Self, ::reylo::sqlx::error::BoxDynError> {
                let text = <&str as ::reylo::sqlx::Decode<'r, ::reylo::sqlx::#db>>::decode(value)?;
                <#ident as ::reylo::Enum>::from_label(text).ok_or_else(|| ::std::format!("{text:?} is none of the values {}", <#ident as ::reylo::Enum>::LABELS.join(", ")).into())
            }
        }
        impl<'q> ::reylo::sqlx::Encode<'q, ::reylo::sqlx::#db> for #ident {
            fn encode_by_ref(&self, buf: &mut ::reylo::__private::ArgumentBuffer<'q, ::reylo::sqlx::#db>) -> ::core::result::Result<::reylo::sqlx::encode::IsNull, ::reylo::sqlx::error::BoxDynError> {
                <&str as ::reylo::sqlx::Encode<'q, ::reylo::sqlx::#db>>::encode_by_ref(&::reylo::Enum::label(*self), buf)
            }
        }
    )
}

/// A type's name as Postgres writes it, split at the dot before its last part: its schema (empty
/// for none) and its name, each as written, double quotes included (`public."ResourceKind"`).
fn qualified(name: &str) -> (&str, &str) {
    let mut quoted = false;
    let mut last = None;
    for (i, c) in name.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '.' if !quoted => last = Some(i),
            _ => {}
        }
    }
    match last {
        Some(i) => (&name[..i], &name[i + 1..]),
        None => ("", name),
    }
}

/// A name as Postgres knows it: without the double quotes written around it, a doubled one inside
/// read as one.
pub(crate) fn unquoted(part: &str) -> String {
    match part.strip_prefix('"').and_then(|p| p.strip_suffix('"')) {
        Some(inner) => inner.replace("\"\"", "\""),
        None => part.to_string(),
    }
}

/// A type's name as SQL takes it whatever word its schema is, each part in quotes: `user.mood` is an error,
/// since `user` is a word SQL reserves.
fn quoted(name: &str) -> String {
    let (schema, short) = qualified(name);
    let parts = [schema, short].into_iter().filter(|part| !part.is_empty());
    parts.map(|part| format!("\"{}\"", unquoted(part).replace('"', "\"\""))).collect::<Vec<_>>().join(".")
}

/// A schema's name as a Rust module's, written raw where it is a keyword; none where it is no name.
fn module_name(schema: &str) -> Option<String> {
    crate::field_ident(schema, Span::call_site()).ok().map(|ident| ident.to_string())
}

/// The smallest Rust float whose exponent and mantissa are both at least these widths.
fn float(exponent_bits: u32, mantissa_bits: u32) -> TokenStream2 {
    if exponent_bits <= 8 && mantissa_bits <= 23 {
        quote!(f32)
    } else {
        quote!(f64)
    }
}

/// A type's name without its schema.
pub(crate) fn bare(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// A type tokio-postgres's users read as a plain id, text or map, where sqlx has a type of its own for it.
fn tokio_plain(t: &Type, name: &str) -> Option<(TokenStream2, Leaf)> {
    let text = |codec: TokenStream2| (quote!(::std::string::String), Leaf::Codec { ty: codec.clone(), ctor: codec });
    Some(match (&t.kind, name) {
        (Kind::Integer(i), "oid") if i.unsigned => (quote!(u32), Leaf::Plain),
        (Kind::Opaque, "xid" | "cid") => (quote!(u32), Leaf::Plain),
        (Kind::Opaque, _) if is_reg(name) => (quote!(u32), Leaf::Plain),
        (Kind::Opaque, "xid8") => (quote!(u64), Leaf::Plain),
        (Kind::Opaque, "oidvector") => (quote!(::std::vec::Vec<u32>), Leaf::Codec { ty: quote!(::reylo::__private::PgIdVector), ctor: quote!(::reylo::__private::PgIdVector) }),
        (Kind::String(_), "citext") => (quote!(::std::string::String), Leaf::Plain),
        (Kind::Opaque, "cube") => (quote!(::reylo::tokio_postgres::types::PgCube), Leaf::Plain),
        (Kind::Opaque, "ltree" | "lquery") => text(quote!(::reylo::__private::PgLtxtQuery)),
        (Kind::Map(_), "hstore") => (quote!(::std::collections::HashMap<::std::string::String, ::core::option::Option<::std::string::String>>), Leaf::Plain),
        _ => return None,
    })
}

/// Whether Postgres's `name` is an id shown as what it names, as `regclass` is.
fn is_reg(name: &str) -> bool {
    matches!(name, "regproc" | "regprocedure" | "regoper" | "regoperator" | "regclass" | "regtype" | "regconfig" | "regdictionary" | "regnamespace" | "regrole" | "regcollation" | "regdatabase")
}

#[derive(PartialEq, Eq)]
enum Affinity {
    Integer,
    Text,
    Blob,
    Real,
    Numeric,
}

/// SQLite's affinity of a declared type, by its five rules (`sqliteAffinity` in `src/values.ts`).
fn affinity(declared: &str) -> Affinity {
    let d = declared.to_ascii_uppercase();
    if d.contains("INT") {
        Affinity::Integer
    } else if d.contains("CHAR") || d.contains("CLOB") || d.contains("TEXT") {
        Affinity::Text
    } else if d.contains("BLOB") || d.is_empty() {
        Affinity::Blob
    } else if d.contains("REAL") || d.contains("FLOA") || d.contains("DOUB") {
        Affinity::Real
    } else {
        Affinity::Numeric
    }
}

/// chrono's, time's and jiff's type of a SQLite column declared a date or a time, by the name
/// Postgres gives the type. A time with a zone has none: no crate's time of day holds an offset.
fn sqlite_date_types(declared: &str) -> Option<(TokenStream2, TokenStream2, TokenStream2)> {
    Some(match reylo_engine_core::structured::sqlite_name(declared).as_str() {
        "date" => (quote!(NaiveDate), quote!(Date), quote!(civil::Date)),
        "time" | "time without time zone" => (quote!(NaiveTime), quote!(Time), quote!(civil::Time)),
        "datetime" | "timestamp" | "timestamp without time zone" => (quote!(NaiveDateTime), quote!(PrimitiveDateTime), quote!(civil::DateTime)),
        "timestamptz" | "timestamp with time zone" => (quote!(DateTime<::reylo::sqlx::types::chrono::Utc>), quote!(OffsetDateTime), quote!(Timestamp)),
        _ => return None,
    })
}

/// A SQLite column declared BOOLEAN, which the loader reads as a truth value too.
fn is_bool(declared: &str) -> bool {
    let d = declared.trim().to_ascii_lowercase();
    d == "bool" || d == "boolean"
}

#[cfg(test)]
mod tests {
    use super::*;
    use reylo_engine_core::types::JsonType;
    use serde_json::json;

    /// A Postgres jsonb column a CHECK holds to `schema` (in the canonical vocabulary the engine
    /// writes), as its Rust type and the items it declares, each as Rust source.
    fn checked(schema: serde_json::Value) -> (String, Vec<String>) {
        let t = Type { kind: Kind::Json(JsonType { schema: Some(schema) }), label: Some("jsonb".into()), comment: None, title: None, ext: None };
        let mut types = Types::new(Dialect::Postgres, Options::default(), Span::call_site(), false);
        let shape = types.column(&t, false, "prefs").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        let normal = |t: TokenStream2| t.to_string().replace(' ', "");
        (normal(finished.named(shape.ty())), finished.items.into_iter().map(normal).collect())
    }

    #[test]
    fn a_checked_object_reads_as_a_struct_of_its_properties() {
        let (ty, items) = checked(json!({
            "type": "object",
            "properties": { "theme": { "enum": ["dark", "light"] }, "font_size": { "type": "integer" }, "tab-width": { "type": ["integer", "null"] } },
            "required": ["theme", "font_size"],
            "additionalProperties": false,
        }));
        assert_eq!(ty, "::reylo::sqlx::types::Json<Prefs>");
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert!(item.contains("pubstructPrefs{"), "{item}");
        assert!(item.contains("#[serde(rename=\"theme\")]pubtheme:::std::string::String"), "{item}");
        assert!(item.contains("#[serde(rename=\"font_size\")]pubfont_size:i64"), "{item}");
        // A key a statement always writes null at.
        let (_, items) = checked(json!({ "type": "object", "properties": { "last4": { "type": "null" }, "gone": { "type": "array", "items": { "type": "null" } } }, "required": ["last4", "gone"], "additionalProperties": false }));
        assert!(items[0].contains("#[serde(rename=\"last4\")]publast4:::reylo::serde_json::Value"), "{}", items[0]);
        assert!(items[0].contains("pubgone:::std::vec::Vec<::reylo::serde_json::Value>"), "{}", items[0]);
        // Left out is the outer Option, and null the inner one.
        assert!(item.contains("#[serde(rename=\"tab-width\",default,deserialize_with=\"::reylo::__private::given\",skip_serializing_if=\"::core::option::Option::is_none\")]pubtab_width:::core::option::Option<::core::option::Option<i64>>"), "{item}");
        assert!(!item.contains("additional_properties"), "{item}");
    }

    #[test]
    fn an_object_that_admits_other_keys_keeps_them() {
        let (_, items) = checked(json!({ "type": "object", "properties": { "a": { "type": "string" } }, "required": ["a"], "additionalProperties": true }));
        // Any key but the one it has a field for.
        assert!(items[0].contains("::reylo::__private::json_rest(&[\"a\"],rest,serializer)"), "{}", items[0]);
        assert!(items[1].contains("#[serde(flatten,serialize_with=\"__reylo_rest_0\")]pubadditional_properties:::reylo::serde_json::Map<::std::string::String,::reylo::serde_json::Value>"), "{}", items[1]);
    }

    #[test]
    fn arrays_maps_and_nullable_values() {
        assert_eq!(checked(json!({ "type": "array", "items": { "type": "string" } })).0, "::reylo::sqlx::types::Json<::std::vec::Vec<::std::string::String>>");
        assert_eq!(checked(json!({ "type": "object", "additionalProperties": { "type": "number" } })).0, "::reylo::sqlx::types::Json<::std::collections::BTreeMap<::std::string::String,f64>>");
        assert_eq!(checked(json!({ "type": ["boolean", "null"] })).0, "::reylo::sqlx::types::Json<::core::option::Option<bool>>");
        assert_eq!(checked(json!({ "anyOf": [{ "type": "object", "properties": { "x": { "type": "integer" } }, "required": ["x"], "additionalProperties": false }, { "type": "null" }] })).0, "::reylo::sqlx::types::Json<::core::option::Option<Prefs>>");
    }

    #[test]
    fn objects_of_the_same_keys_are_one_struct() {
        let object = |properties: serde_json::Value| {
            let required: Vec<String> = properties.as_object().unwrap().keys().cloned().collect();
            json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
        };
        // As a `case` builds, whose branches each know one kind, and which of the others is there.
        let comment = object(json!({ "kind": { "enum": ["comment"] }, "body": { "type": "string" }, "to": { "type": ["integer", "null"], "format": "int32" }, "n": { "type": "integer", "format": "int32", "enum": [1] } }));
        let follow = object(json!({ "kind": { "enum": ["follow"] }, "body": { "type": ["string", "null"] }, "to": { "type": "integer", "format": "int32" }, "n": { "type": "integer", "format": "int32" } }));
        let (ty, items) = checked(json!({ "anyOf": [comment, follow, { "type": "null" }] }));
        assert_eq!(ty, "::reylo::sqlx::types::Json<::core::option::Option<Prefs>>");
        for field in ["pubkind:::std::string::String", "pubbody:::core::option::Option<::std::string::String>", "pubto:::core::option::Option<i32>", "pubn:i32"] {
            assert!(items[0].contains(field), "{field}: {}", items[0]);
        }
        // Another key, and a value of another kind under one key.
        assert_eq!(checked(json!({ "anyOf": [comment, object(json!({ "kind": { "enum": ["like"] } }))] })).0, "::reylo::serde_json::Value");
        let (_, items) = checked(json!({ "anyOf": [object(json!({ "id": { "type": "string" } })), object(json!({ "id": { "type": "integer" } }))] }));
        assert!(items[0].contains("pubid:::reylo::serde_json::Value"), "{}", items[0]);
    }

    #[test]
    fn a_lists_labels_are_a_balanced_tree_in_order() {
        let values: Vec<String> = (0..200).map(|i| format!("v{i}")).collect();
        let tree = super::label_tree(&values).to_string();
        // Each pair opens one parenthesis.
        let (mut depth, mut deepest) = (0usize, 0usize);
        for c in tree.chars() {
            match c {
                '(' => {
                    depth += 1;
                    deepest = deepest.max(depth);
                }
                ')' => depth -= 1,
                _ => {}
            }
        }
        assert_eq!(deepest, 8, "{tree}");
        let positions: Vec<usize> = values.iter().map(|v| tree.find(&super::label_hash(v).to_string()).unwrap_or_else(|| panic!("{v} is missing"))).collect();
        assert!(positions.windows(2).all(|p| p[0] < p[1]), "{tree}");
        // `reylo::__private::label_hash`, whose own test holds it to the same, which modules written before name.
        assert_eq!(super::label_tree(&["".into()]).to_string(), quote!(::reylo::Label<0xaf63_bd4c_8601_b7dfu64>).to_string().replace("0xaf63_bd4c_8601_b7dfu64", &format!("{}u64", 0xaf63_bd4c_8601_b7dfu64)));
        assert_eq!(super::label_tree(&[]).to_string(), "()");
    }

    /// A column of `t` on `dialect`, as its Rust type and whether the row can derive `Serialize`;
    /// or the error.
    fn column(dialect: Dialect, t: Type) -> Result<(String, bool), String> {
        let mut types = Types::new(dialect, Options::default(), Span::call_site(), false);
        let shape = types.column(&t, false, "c").map_err(|e| e.to_string())?;
        Ok((shape.ty().to_string().replace(' ', ""), types.serialize))
    }

    #[test]
    fn void_hstore_and_the_geometric_types_are_sqlxs() {
        let point = || Type::structure(vec![reylo_engine_core::types::Field::new("x", Type::double(), false), reylo_engine_core::types::Field::new("y", Type::double(), false)]);
        assert_eq!(column(Dialect::Postgres, point().named("point")), Ok(("::reylo::sqlx::postgres::types::PgPoint".into(), false)));
        assert_eq!(column(Dialect::Postgres, Type::array(reylo_engine_core::types::Slot::non_null(point().named("point"))).named("polygon")), Ok(("::reylo::sqlx::postgres::types::PgPolygon".into(), false)));
        // A composite type a schema names `point` is a generated composite struct, not `PgPoint`.
        let mut types = Types::new(Dialect::Postgres, Options::default(), Span::call_site(), false);
        let shape = types.column(&point().named("public.point"), false, "c").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        assert_eq!(finished.named(shape.ty()).to_string(), "Point");
        assert!(finished.items.iter().any(|i| i.to_string().contains(r#"PgTypeInfo :: with_name ("\"public\".\"point\"")"#)));
        assert_eq!(column(Dialect::Postgres, Type::opaque("void")), Ok(("()".into(), true)));
        let map = |label: &str| {
            use reylo_engine_core::types::{MapType, Slot};
            Type::new(Kind::Map(MapType { key: Box::new(Slot::non_null(Type::string())), value: Box::new(Slot::nullable(Type::string())), size: None })).named(label)
        };
        assert_eq!(column(Dialect::Postgres, map("extensions.hstore")), Ok(("::reylo::sqlx::postgres::types::PgHstore".into(), false)));
        // Extension types with a binary format (`ltree`, `lquery`, `ltxtquery`, `cube`) are mapped;
        // ones with no Postgres binary `typsend` (`seg`) ask to be cast to text.
        assert_eq!(column(Dialect::Postgres, Type::opaque("public.ltree")), Ok(("::reylo::sqlx::postgres::types::PgLTree".into(), false)));
        assert!(column(Dialect::Postgres, Type::opaque("public.seg")).unwrap_err().contains("no Rust type for public.seg"));
    }

    /// A CHECK's schema may name a number's width or say it is a decimal, as OpenAPI's formats do.
    #[test]
    fn a_checked_number_is_the_rust_number_its_format_names() {
        let read = |schema: serde_json::Value| checked(schema).0;
        assert_eq!(read(json!({ "type": "integer", "format": "uint64", "enum": [18446744073709551615u64, 0] })), "::reylo::sqlx::types::Json<u64>");
        assert_eq!(read(json!({ "type": "integer", "format": "int32", "enum": [1] })), "::reylo::sqlx::types::Json<i32>");
        assert_eq!(read(json!({ "type": "number", "enum": [1] })), "::reylo::sqlx::types::Json<f64>");
        assert_eq!(read(json!({ "type": "string", "enum": ["card", "bank"] })), "::reylo::sqlx::types::Json<::std::string::String>");
        let map = json!({ "type": "object", "additionalProperties": { "anyOf": [{ "type": "integer", "format": "int64" }, { "type": "number", "format": "double" }] } });
        assert!(read(map).contains("BTreeMap<::std::string::String,::reylo::serde_json::Number>"));
        let decimal = Type { kind: Kind::Json(JsonType { schema: Some(json!({ "type": "number", "format": "decimal", "enum": [1.5, 2] })) }), label: None, comment: None, title: None, ext: None };
        assert!(column(Dialect::Postgres, decimal).unwrap_err().contains("holds a decimal inside JSON"));
    }

    #[test]
    fn a_vector_is_pgvectors_behind_its_feature() {
        use reylo_engine_core::types::Slot;
        let vector = Type::array(Slot::non_null(Type::single())).named("extensions.vector");
        let mut types = Types::new(Dialect::Postgres, Options { pgvector: true, ..Options::default() }, Span::call_site(), false);
        let shape = types.column(&vector, false, "embedding").unwrap();
        assert_eq!((shape.ty().to_string().replace(' ', ""), types.serialize), ("::pgvector::Vector".to_string(), false));
        assert!(column(Dialect::Postgres, vector).unwrap_err().contains("enable reylo's pgvector feature"));
        // A halfvec, the pgvector crate's `HalfVector`, bound through reylo's codec too.
        let half = Type::array(Slot::non_null(Type::float(5, 10))).named("public.halfvec");
        let mut types = Types::new(Dialect::Postgres, Options { pgvector: true, ..Options::default() }, Span::call_site(), false);
        let shape = types.column(&half, true, "embedding").unwrap();
        assert_eq!((shape.ty().to_string().replace(' ', ""), types.serialize), ("::core::option::Option<::pgvector::HalfVector>".to_string(), false));
        assert_eq!(shape.decode_ty().to_string().replace(' ', ""), "::core::option::Option<::reylo::__private::PgHalfVector>");
        let (param, _) = types.param(&Type::array(Slot::non_null(half.clone())).named("_halfvec"), false, "near").unwrap();
        assert_eq!(param.bound_via(), Some(Codec::HalfVector));
        assert_eq!(param.encode(quote!(&self.near)).to_string().replace(' ', ""), "(&self.near).iter().map(|v|::reylo::__private::PgHalfVector((v).to_vec())).collect::<::std::vec::Vec<_>>()");
        assert!(column(Dialect::Postgres, half).unwrap_err().contains("enable reylo's pgvector feature, and depend on the pgvector crate with its halfvec feature"));
    }

    /// A column of `t` on `dialect` under `options`, as its Rust type and whether the row can derive
    /// `Serialize`; or the error.
    fn column_with(dialect: Dialect, options: impl Into<Features>, t: &Type) -> Result<(String, bool), String> {
        let mut types = Types::with_features(dialect, options.into(), Span::call_site(), false);
        let shape = types.column(t, false, "c").map_err(|e| e.to_string())?;
        Ok((shape.ty().to_string().replace(' ', ""), types.serialize))
    }

    #[test]
    fn dates_are_jiffs_types_behind_its_feature_read_and_bound_through_its_codec() {
        use reylo_engine_core::types::{RangeType, Slot, TimeType};
        let jiff = Features { jiff: true, ..Options::default().into() };
        let normal = |t: TokenStream2| t.to_string().replace(' ', "");
        let date = Type::new(Kind::Date(Default::default())).named("date");
        let time = Type::new(Kind::Time(TimeType::default())).named("time");
        let timetz = Type::new(Kind::Time(TimeType { offset: true, ..Default::default() })).named("timetz");
        let stamp = Type::new(Kind::DateTime(Default::default())).named("timestamp");
        let instant = Type::new(Kind::Instant(Default::default())).named("timestamptz");
        for (t, ty, serialize) in [
            (&date, "::reylo::__private::jiff::civil::Date", true),
            (&time, "::reylo::__private::jiff::civil::Time", true),
            (&stamp, "::reylo::__private::jiff::civil::DateTime", true),
            (&instant, "::reylo::__private::jiff::Timestamp", true),
            (&timetz, "::reylo::sqlx::postgres::types::PgTimeTz<::reylo::__private::jiff::civil::Time,::reylo::__private::jiff::tz::Offset>", false),
        ] {
            assert_eq!(column_with(Dialect::Postgres, jiff, t), Ok((ty.into(), serialize)));
        }
        let mysql_instant = Type::new(Kind::Instant(Default::default())).named("timestamp");
        assert_eq!(column_with(Dialect::Mysql, jiff, &mysql_instant), Ok(("::reylo::__private::jiff::Timestamp".into(), true)));

        // An interval's months, days and time are a span's, and a MySQL TIME's hours a duration's. jiff
        // gives a span no `==`, and a row that holds one goes without.
        let interval = Type::new(Kind::Duration(reylo_engine_core::types::DurationType { max: None, tick: None, infinity: false }));
        assert_eq!(column_with(Dialect::Postgres, jiff, &interval.clone().named("interval")), Ok(("::reylo::__private::jiff::Span".into(), true)));
        assert_eq!(column_with(Dialect::Mysql, jiff, &interval.clone().named("time")), Ok(("::reylo::__private::jiff::SignedDuration".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, Options::default(), &interval.clone().named("interval")), Ok(("::reylo::sqlx::postgres::types::PgInterval".into(), false)));
        // Where another crate in the build turned jiff on, the durations of one that asks for no date library
        // stay what they are when it is built alone.
        let siblings = Features { sqlx_durations: true, ..jiff };
        assert_eq!(column_with(Dialect::Postgres, siblings, &interval.clone().named("interval")), Ok(("::reylo::sqlx::postgres::types::PgInterval".into(), false)));
        assert_eq!(column_with(Dialect::Mysql, siblings, &interval.clone().named("time")), Ok(("::reylo::sqlx::mysql::types::MySqlTime".into(), false)));
        assert_eq!(column_with(Dialect::Postgres, siblings, &instant), column_with(Dialect::Postgres, jiff, &instant));
        // A library asked for whose feature is off is never swapped for sqlx's own type, or for text.
        let asked = |dates| Features { codecs: RustCodecs { dates: Some(dates), ..Default::default() }, ..Options::default().into() };
        let text = Type::string().named("DATE");
        for (dialect, t) in [(Dialect::Postgres, interval.clone().named("interval")), (Dialect::Mysql, interval.clone().named("time")), (Dialect::Sqlite, text.clone())] {
            assert!(column_with(dialect, asked(RustDates::Jiff), &t).unwrap_err().ends_with("enable reylo's jiff feature"), "{dialect:?}");
        }
        assert_eq!(column_with(Dialect::Postgres, asked(RustDates::Chrono), &interval.clone().named("interval")), Ok(("::reylo::sqlx::postgres::types::PgInterval".into(), false)));
        assert_eq!(column_with(Dialect::Sqlite, Options::default(), &text).unwrap().0, "::std::string::String");
        for (t, compares) in [(&instant, true), (&interval.named("interval"), false)] {
            let mut types = Types::with_features(Dialect::Postgres, jiff, Span::call_site(), false);
            types.param(t, false, "p").unwrap();
            assert!(types.compares);
            types.column(t, false, "c").unwrap();
            assert_eq!(types.compares, compares);
        }

        // A column decodes through the codec, and a parameter, an array's elements included, binds through it.
        let mut types = Types::with_features(Dialect::Postgres, jiff, Span::call_site(), false);
        let column = types.column(&instant, true, "at").unwrap();
        assert_eq!(normal(column.decode_ty()), "::core::option::Option<::reylo::__private::Jiff<::reylo::__private::jiff::Timestamp>>");
        let (param, _) = types.param(&Type::array(Slot::non_null(date.clone())).named("_date"), false, "days").unwrap();
        assert_eq!(normal(param.encode(quote!(&self.days))), "(&self.days).iter().map(|v|::reylo::__private::Jiff(::core::clone::Clone::clone(v))).collect::<::std::vec::Vec<_>>()");

        // A built-in range of jiff's values takes the wrapper whose bounds go through the codec.
        let tstzrange = Type::new(Kind::Range(RangeType { subtype: Box::new(instant.clone()) })).named("tstzrange");
        let range = types.column(&tstzrange, false, "during").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        assert_eq!(normal(finished.named(range.ty())), "::reylo::sqlx::postgres::types::PgRange<::reylo::__private::jiff::Timestamp>");
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(!all.contains("with_name(") && !all.contains("array_of("), "{all}");
        assert!(all.contains("PgRange<::reylo::__private::Jiff<::reylo::__private::jiff::Timestamp>>as::reylo::__private::PgBinary>::decode_pg_binary("), "{all}");

        // The public constructor still infers Options for callers passing Default::default().
        let mut none = Types::new(Dialect::Postgres, Default::default(), Span::call_site(), false);
        assert!(none.column(&date, false, "day").err().unwrap().to_string().contains("enable reylo's jiff, time or chrono feature"));
    }

    #[test]
    fn a_kind_the_project_asks_a_string_of_is_its_text_in_every_place() {
        use reylo_engine_core::config::{RustDate, RustDateTime, RustDuration, RustInstant, RustTime, RustZonedDateTime};
        use reylo_engine_core::types::{DateTimeType, Field, RangeType, Slot, StructType, TimeType};
        let codecs = RustCodecs {
            decimal: Some(RustDecimal::String),
            date: Some(RustDate::String),
            time: Some(RustTime::String),
            datetime: Some(RustDateTime::String),
            instant: Some(RustInstant::String),
            zoned_datetime: Some(RustZonedDateTime::String),
            duration: Some(RustDuration::String),
            ..Default::default()
        };
        let normal = |t: TokenStream2| t.to_string().replace(' ', "").replace("::reylo::__private::text::", "");
        let kind = |kind: Kind, name: &str| Type::new(kind).named(name);
        let (stamp, milli) = (DateTimeType::default(), DateTimeType { tick: Some("1/1000".into()), ..Default::default() });
        // No library is on, and one that is gives way to a kind's own codec.
        for jiff in [false, true] {
            let asked = Features { codecs, jiff, ..Options::default().into() };
            for (dialect, t, of) in [
                (Dialect::Postgres, kind(Kind::Decimal(Default::default()), "numeric"), "Decimal"),
                (Dialect::Postgres, kind(Kind::Date(Default::default()), "date"), "Date"),
                (Dialect::Postgres, kind(Kind::Time(Default::default()), "time"), "Time<255>"),
                (Dialect::Postgres, kind(Kind::Time(TimeType { offset: true, ..Default::default() }), "timetz"), "TimeTz"),
                (Dialect::Postgres, kind(Kind::DateTime(milli.clone()), "timestamp"), "DateTime<6>"),
                (Dialect::Postgres, kind(Kind::Instant(Default::default()), "timestamptz"), "Instant<6>"),
                (Dialect::Postgres, kind(Kind::Duration(reylo_engine_core::types::DurationType { max: None, tick: None, infinity: false }), "interval"), "Interval"),
                (Dialect::Mysql, kind(Kind::DateTime(milli.clone()), "datetime"), "DateTime<3>"),
                (Dialect::Mysql, kind(Kind::Duration(reylo_engine_core::types::DurationType { max: None, tick: Some("1".into()), infinity: false }), "time"), "Span<0>"),
                (Dialect::Sqlserver, kind(Kind::DateTime(DateTimeType { tick: Some("1/300".into()), ..stamp.clone() }), "datetime"), "DateTime<3>"),
                (Dialect::Sqlserver, kind(Kind::ZonedDateTime(Default::default()), "datetimeoffset"), "Zoned<255>"),
            ] {
                let mut types = Types::with_features(dialect, asked, Span::call_site(), false);
                let column = types.column(&t, false, "c").unwrap();
                assert!(column.nullable_text().is_none() && types.column(&t, true, "c").unwrap().nullable_text().is_some());
                assert_eq!((normal(column.ty()), normal(column.decode_ty())), ("::std::string::String".into(), format!("InText<{of}>")));
                let (param, borrowed) = types.param(&t, true, "p").unwrap();
                assert_eq!((normal(param.ty()), borrowed, param.is_text()), ("::core::option::Option<&'astr>".into(), true, true));
                assert!(normal(param.encode(quote!(&self.p))).contains(&format!("InText::<{of}>::new(::core::clone::Clone::clone(v))")));
                assert_eq!(normal(param.owned_text().decode_ty()), format!("::core::option::Option<InText<{of}>>"));
                assert!(types.serialize && types.compares);
            }
            // ClickHouse's text has no codec of its own.
            let mut types = Types::with_features(Dialect::Clickhouse, asked, Span::call_site(), false);
            let (param, borrowed) = types.param(&kind(Kind::Date(Default::default()), "Date"), false, "p").unwrap();
            assert_eq!((normal(param.ty()), borrowed), ("&'astr".into(), true));
            assert_eq!(normal(types.column(&kind(Kind::Instant(Default::default()), "DateTime"), false, "c").unwrap().decode_ty()), "::std::string::String");
            // SQLite's is the text as stored, and a parameter still says what it is sent as.
            let mut types = Types::with_features(Dialect::Sqlite, asked, Span::call_site(), false);
            let declared = Type::union(vec![Type::integer(64), Type::double(), Type::string()]).named("DATETIME");
            assert_eq!(normal(types.column(&declared, false, "c").unwrap().decode_ty()), "::std::string::String");
            assert!(types.param(&declared, false, "p").is_err());
        }
        // A kind left out keeps its library.
        let some = Features { codecs: RustCodecs { instant: codecs.instant, ..Default::default() }, jiff: true, ..Options::default().into() };
        assert_eq!(column_with(Dialect::Postgres, some, &kind(Kind::Date(Default::default()), "date")).unwrap().0, "::reylo::__private::jiff::civil::Date");
        assert!(column_with(Dialect::Postgres, some, &kind(Kind::Decimal(Default::default()), "numeric")).unwrap_err().ends_with("enable reylo's rust_decimal or bigdecimal feature"));

        // An array's elements, a range's bounds and a row's members go through the same codecs.
        let asked = Features { codecs, ..Options::default().into() };
        let mut types = Types::with_features(Dialect::Postgres, asked, Span::call_site(), false);
        let instant = kind(Kind::Instant(Default::default()), "timestamptz");
        let days = Type::array(Slot::nullable(kind(Kind::Date(Default::default()), "date"))).named("_date");
        assert_eq!(normal(types.column(&days, false, "c").unwrap().decode_ty()), "::std::vec::Vec<::core::option::Option<InText<Date>>>");
        let during = kind(Kind::Range(RangeType { subtype: Box::new(instant.clone()) }), "tstzrange");
        let price = Type::new(Kind::Decimal(Default::default())).with_scale(6, 2).named("numeric");
        let field = |name: &str, ty: &Type, nullable: bool| Field::new(name, ty.clone(), nullable);
        let row = Type::new(Kind::Struct(StructType { fields: vec![field("at", &instant, true), field("days", &days, false), field("during", &during, false), field("price", &price, false)], patterns: vec![], extra: None }));
        types.param(&row, false, "input").unwrap();
        let all: String = types.finish(&BTreeSet::new()).unwrap().items.iter().map(|t| normal(t.clone())).collect();
        for part in [
            "pubat:::core::option::Option<::std::string::String>",
            "::core::option::Option::Some(InText::<Instant<6>>::new(v))",
            "::core::option::Option::Some(InText::<Date>::new(v))",
            "start:v.start.map(InText::<Instant<6>>::new)",
            "Limit::Digits{precision:6u32,scale:2i32},&InText::<Decimal>::new(::core::clone::Clone::clone(value)))",
            "Oid(3910)",
            "Oid(3911)",
        ] {
            assert!(all.contains(part), "{part} in {all}");
        }

        // A row of the crate's own is held to the same texts, each element of an array too.
        let param = serde_json::from_value(json!({ "name": "r", "type": { "kind": "struct", "fields": [
            { "name": "at", "type": { "kind": "instant", "tick": "1/1000", "label": "timestamptz" } },
            { "name": "days", "type": { "kind": "array", "element": { "type": { "kind": "date", "label": "date" } }, "label": "_date" } }
        ] } })).unwrap();
        let mut types = Types::with_features(Dialect::Postgres, asked, Span::call_site(), false);
        let Checks::Members { rules, .. } = types.json_check(&param, true).unwrap().of else { panic!("its members") };
        let rules: String = rules.into_iter().map(normal).collect();
        for rule in ["Rule::Text{limit:::core::option::Option::Some(::reylo::__private::Limit::Fraction(3u32)),write:pg_member::<Instant<6>>}", "Rule::Text{limit:::core::option::Option::None,write:pg_member::<Date>}"] {
            assert!(rules.contains(rule), "{rule} in {rules}");
        }

        // Two members of one name are written each as its own kind.
        let mut types = Types::with_features(Dialect::Postgres, asked, Span::call_site(), false);
        for (name, t) in [("one", &instant), ("two", &kind(Kind::DateTime(Default::default()), "timestamp"))] {
            types.param(&Type::new(Kind::Struct(StructType { fields: vec![field("at", t, false)], patterns: vec![], extra: None })), false, name).unwrap();
        }
        let all: String = types.finish(&BTreeSet::new()).unwrap().items.iter().map(|t| normal(t.clone())).collect();
        for part in ["__reylo_member_0", "__reylo_member_1", "InText::<Instant<6>>::new", "InText::<DateTime<6>>::new"] {
            assert!(all.contains(part), "{part} in {all}");
        }
        // Postgres's money is an amount in its currency's smallest unit, which no text of it says.
        assert_eq!(column_with(Dialect::Postgres, asked, &kind(Kind::Opaque, "money")).unwrap().0, "::reylo::sqlx::postgres::types::PgMoney");
    }

    #[test]
    fn network_addresses_are_ipnetworks_or_ipnets_behind_their_features() {
        use reylo_engine_core::types::Slot;
        let inet = Type::union(vec![Type::bytes(), Type::bytes()]).named("inet");
        let cidr = Type::union(vec![Type::bytes(), Type::bytes()]).named("cidr");
        let ipnetwork = Options { networks: Some(Networks::IpNetwork), ..Options::default() };
        let ipnet = Options { networks: Some(Networks::IpNet), ..Options::default() };
        for t in [&inet, &cidr] {
            assert_eq!(column_with(Dialect::Postgres, ipnetwork, t), Ok(("::reylo::sqlx::types::ipnetwork::IpNetwork".into(), false)));
            assert_eq!(column_with(Dialect::Postgres, ipnet, t), Ok(("::reylo::sqlx::types::ipnet::IpNet".into(), true)));
            assert!(column(Dialect::Postgres, t.clone()).unwrap_err().contains("is a network address: enable reylo's ipnetwork or ipnet feature"));
        }
        // An array of them, and a network address type a schema names `inet`, which is none of them.
        let inets = Type::array(Slot::nullable(inet.clone())).named("_inet");
        assert_eq!(column_with(Dialect::Postgres, ipnet, &inets).unwrap().0, "::std::vec::Vec<::core::option::Option<::reylo::sqlx::types::ipnet::IpNet>>");
        assert!(column_with(Dialect::Postgres, ipnet, &Type::opaque("public.inet")).unwrap_err().contains("no Rust type for public.inet"));
        // A cidr parameter is declared a cidr, its value the field's as it is, and an inet one is bound as it is.
        let mut types = Types::new(Dialect::Postgres, ipnet, Span::call_site(), false);
        let (net, _) = types.param(&cidr, true, "net").unwrap();
        assert!(net.declared() && net.decoded_as_is());
        assert_eq!(net.ty().to_string().replace(' ', ""), "::core::option::Option<::reylo::sqlx::types::ipnet::IpNet>");
        assert_eq!(net.encode(quote!(&self.net)).to_string().replace(' ', ""), "match&self.net{::core::option::Option::Some(v)=>::core::option::Option::Some(::reylo::__private::PgCidr(::core::clone::Clone::clone(v))),::core::option::Option::None=>::core::option::Option::None}");
        let (nets, _) = types.param(&Type::array(Slot::non_null(cidr.clone())).named("_cidr"), false, "nets").unwrap();
        assert!(nets.declared());
        let (addr, _) = types.param(&inet, false, "addr").unwrap();
        assert!(!addr.declared());
        assert_eq!(addr.encode(quote!(&self.addr)).to_string().replace(' ', ""), "::core::clone::Clone::clone(&self.addr)");
        // A cidr column is read as it is.
        assert!(!types.column(&cidr, false, "net").unwrap().declared());
    }

    #[test]
    fn a_sql_server_column_in_a_code_page_the_driver_cannot_read_is_refused() {
        let text = |page: &str| Type::new(Kind::String(reylo_engine_core::types::StringType { encoding: Some(page.into()), ..Default::default() })).named("varchar");
        assert!(column_with(Dialect::Sqlserver, Options::default(), &text("Windows-31J")).is_ok());
        let refused = column_with(Dialect::Sqlserver, Options::default(), &text("IBM850")).unwrap_err().to_string();
        assert!(refused.contains("select it as `cast(x as nvarchar(max))`"), "{refused}");
    }

    #[test]
    fn a_postgres_array_nests_where_the_project_says() {
        use reylo_engine_core::types::Slot;
        let list = |of: Type, name: &str| Type::array(Slot::nullable(of)).named(name);
        let ints = || list(Type::integer(32).named("int4"), "_int4");
        let on = Features { nested_arrays: true, ..Options::default().into() };
        let shown = |t: &Type| column_with(Dialect::Postgres, on, t).unwrap().0.replace("::std::vec::", "").replace("::core::option::", "").replace("::reylo::", "");
        assert_eq!(shown(&ints()), "Vec<Nested<Option<i32>>>");
        // A dimension the statement adds bears the array's own name, and a domain over an array another's.
        assert_eq!(shown(&list(ints(), "_int4")), "Vec<Nested<Option<i32>>>");
        assert_eq!(shown(&list(ints(), "public._ints")), "Vec<Nested<Option<Vec<Nested<Option<i32>>>>>>");
        assert_eq!(shown(&list(Type::json().named("jsonb"), "_jsonb")), "Vec<Option<serde_json::Value>>");
        // One inside JSON the statement builds, but for a list JSON itself makes, and one whose elements are lists
        // there as another dimension's are.
        let built = |t: Type| shown(&Type::json_of(Slot::non_null(t))).replace("sqlx::types::", "");
        assert_eq!([built(ints()), built(list(ints(), "_int4"))], ["Json<Vec<Nested<Option<i32>>>>"; 2]);
        assert_eq!(built(Type::array(Slot::non_null(ints()))), "Json<Vec<Vec<Nested<Option<i32>>>>>");
        assert_eq!(built(list(ints(), "public._ints")), "Json<Vec<Option<Vec<Nested<Option<i32>>>>>>");
        let mut types = Types::with_features(Dialect::Postgres, on, Span::call_site(), false);
        let mut param = |t: &Type| types.param(t, false, "p").unwrap().0.ty().to_string().replace(' ', "").replace("::std::vec::", "").replace("::reylo::", "");
        assert_eq!(param(&ints()), "Vec<Nested<i32>>");
        // Arrays of a domain over an array are read, and neither bound as they are nor written in a row.
        for on in [on, Options::default().into()] {
            let mut types = Types::with_features(Dialect::Postgres, on, Span::call_site(), false);
            let whole = list(ints(), "public._ints");
            // Read where arrays may nest.
            let read = types.column(&whole, false, "c").map(drop).map_err(|e| e.to_string());
            assert!(if types.nested_arrays { read.is_ok() } else { read.is_err_and(|e| e.contains("`allow_nested_arrays: true`")) });
            // tokio-postgres reads one either way.
            let tokio = Features { options: Options { driver: Driver::TokioPostgres, ..on.options }, ..on };
            assert!(Types::with_features(Dialect::Postgres, tokio, Span::call_site(), false).column(&whole, false, "c").is_ok());
            let refused = types.param(&whole, false, "p").err().expect("a refusal").to_string();
            assert!(refused.ends_with("pass it as text, `:p::text::public._ints`"), "{refused}");
            let quoted = list(ints(), r#"public."_SmallInts""#);
            let refused = types.param(&quoted, false, "p").err().expect("a refusal").to_string();
            assert!(refused.ends_with(r#"pass it as text, `:p::text::public."_SmallInts"`"#), "{refused}");
            let row = Type::structure(vec![reylo_engine_core::types::Field::new("cells", whole, false)]);
            let refused = types.param(&row, false, "r").err().expect("a refusal").to_string();
            assert!(refused.ends_with("declare it `text`, and cast it where the statement reads it, `cells::public._ints`"), "{refused}");
        }
    }

    /// Each type picked by its name, as a column, a parameter and an array's element.
    #[test]
    fn a_type_picked_by_name_is_typed_in_every_place() {
        use reylo_engine_core::types::{Field, MapType, Slot};
        let on = Options { pgvector: true, networks: Some(Networks::IpNet), mac_address: true, bit_vec: true, ..Options::default() };
        let point = || Type::structure(vec![Field::new("x", Type::double(), false), Field::new("y", Type::double(), false)]);
        let net = || Type::union(vec![Type::bytes(), Type::bytes()]);
        let bits = || Type::array(Slot::non_null(Type::boolean()));
        let floats = |e: u32, m: u32| Type::array(Slot::non_null(Type::float(e, m)));
        let hstore = Type::new(Kind::Map(MapType { key: Box::new(Slot::non_null(Type::string())), value: Box::new(Slot::nullable(Type::string())), size: None }));
        let bases = [
            ("inet", net()),
            ("cidr", net()),
            ("macaddr", Type::bytes()),
            ("bit", bits()),
            ("varbit", bits()),
            ("extensions.vector", floats(8, 23)),
            ("extensions.halfvec", floats(5, 10)),
            ("point", point()),
            ("polygon", Type::array(Slot::non_null(point().named("point")))),
            ("circle", Type::structure(vec![Field::new("center", point(), false), Field::new("radius", Type::double(), false)])),
            ("extensions.hstore", hstore),
            ("money", Type::opaque("money")),
            ("oid", Type::unsigned(32)),
            ("bytea", Type::bytes()),
            ("_int4", Type::array(Slot::nullable(Type::integer(32)))),
            ("public.mood", Type::string_of(vec!["ok".into(), "sad".into()])),
        ];
        // A column, a parameter and an array parameter's element, each as its type, decode type and binding.
        let typed = |t: Type| {
            let mut types = Types::new(Dialect::Postgres, on, Span::call_site(), false);
            let column = types.column(&t, false, "c").map(|s| (s.ty().to_string(), s.decode_ty().to_string())).map_err(|e| e.to_string());
            let param = types.param(&t, true, "p").map(|(s, _)| (s.ty().to_string(), s.encode(quote!(&self.p)).to_string())).map_err(|e| e.to_string());
            let array = Type::array(Slot::nullable(t)).named("public._d");
            let element = types.param(&array, false, "e").map(|(s, _)| (s.ty().to_string(), s.encode(quote!(&self.e)).to_string())).map_err(|e| e.to_string());
            // An array column, decoded through `reylo::__private::array` with its element's decode type.
            let elements = types.column(&array, true, "a").map(|s| (s.decode_ty().to_string(), s.element_decode_ty().map(|e| e.to_string()))).map_err(|e| e.to_string());
            (column, param, element, elements, types.serialize)
        };
        for (base, ty) in bases {
            let by_base = typed(ty.named(base));
            // An array of whole arrays is neither read nor bound here, and says the cast that is.
            let whole = base == "_int4";
            assert!(by_base.0.is_ok() && by_base.1.is_ok() && by_base.2.is_ok() != whole && by_base.3.as_ref().is_ok_and(|(_, e)| e.is_some()) != whole, "{base}: {by_base:?}");
            assert!(!whole || by_base.2.is_err_and(|e| e.contains("`:e::text::public._d`")));
        }
        // A cidr is bound declared one.
        let cidr = typed(net().named("cidr"));
        assert!(cidr.1.unwrap().1.contains("PgCidr") && cidr.2.unwrap().1.contains("PgCidr"));
        // A name is its own, never its name without a schema.
        assert!(typed(net().named("public.inet")).0.unwrap_err().contains("no Rust type for public.inet"));
    }

    #[test]
    fn a_mysql_integer_of_two_widths_is_the_wider() {
        let of = |bits: u32, unsigned: bool, name: &str| if unsigned { Type::unsigned(bits) } else { Type::integer(bits) }.named(name);
        let (int, bigint) = (of(32, false, "int"), of(64, false, "bigint"));
        let read = |a: &Type, b: Type| column(Dialect::Mysql, Type::union(vec![a.clone(), b])).map(|(ty, _)| ty);
        let (uint, ubigint) = (of(32, true, "int unsigned"), of(64, true, "bigint unsigned"));
        assert_eq!([read(&int, bigint.clone()), read(&bigint, int.clone()), read(&int, of(8, false, "tinyint(1)")), read(&int, of(16, true, "year"))].map(Result::unwrap), ["i64", "i64", "i32", "i32"]);
        assert_eq!([read(&uint, ubigint.clone()), read(&uint, bigint.clone()), read(&uint, int.clone())].map(Result::unwrap), ["u64", "i64", "i64"]);
        // No integer of 64 bits holds both of these, and none a float.
        assert!(read(&bigint, ubigint).is_err() && read(&int, Type::double().named("double")).unwrap_err().contains("is one of several types"));
    }

    #[test]
    fn mac_addresses_and_bit_strings_are_sqlxs_behind_their_features() {
        use reylo_engine_core::types::Slot;
        let macaddr = Type::bytes().named("macaddr");
        let on = Options { mac_address: true, bit_vec: true, ..Options::default() };
        assert_eq!(column_with(Dialect::Postgres, on, &macaddr), Ok(("::reylo::sqlx::types::mac_address::MacAddress".into(), true)));
        assert!(column(Dialect::Postgres, macaddr).unwrap_err().contains("is a MAC address: enable reylo's mac_address feature"));
        // macaddr8 maps to String through PgMacAddr8 without needing mac_address.
        assert_eq!(column_with(Dialect::Postgres, on, &Type::bytes().named("macaddr8")), Ok(("::std::string::String".into(), true)));
        let bits = |label: &str| Type::array(Slot::non_null(Type::boolean())).named(label);
        for label in ["bit", "varbit"] {
            assert_eq!(column_with(Dialect::Postgres, on, &bits(label)), Ok(("::reylo::sqlx::types::BitVec".into(), false)));
            assert!(column(Dialect::Postgres, bits(label)).unwrap_err().contains("is a bit string: enable reylo's bit-vec feature"));
        }
        assert_eq!(column_with(Dialect::Postgres, on, &Type::array(Slot::non_null(bits("varbit"))).named("_varbit")).unwrap().0, "::std::vec::Vec<::reylo::sqlx::types::BitVec>");
        // MySQL's BIT is still a truth value or its bits as a u64.
        let mysql_bit = |n: u64| Type { kind: Kind::Array(reylo_engine_core::types::ArrayType { size: Some(reylo_engine_core::types::Size::exact(n)), ..reylo_engine_core::types::ArrayType::of(Slot::non_null(Type::boolean())) }), ..Type::boolean() }.named("bit");
        assert_eq!(column_with(Dialect::Mysql, on, &mysql_bit(1)), Ok(("bool".into(), true)));
        assert_eq!(column_with(Dialect::Mysql, on, &Type::array(Slot::non_null(Type::string())).named("set")), Ok(("::std::vec::Vec<::std::string::String>".into(), true)));
        assert_eq!(column_with(Dialect::Mysql, on, &mysql_bit(8)), Ok(("u64".into(), true)));
    }

    #[test]
    fn an_array_parameters_elements_are_never_null() {
        use reylo_engine_core::types::Slot;
        let ints = Type::array(Slot::nullable(Type::integer(32))).named("_int4");
        let mut types = Types::new(Dialect::Postgres, Options::default(), Span::call_site(), false);
        assert_eq!(types.param(&ints, false, "skip").unwrap().0.ty().to_string().replace(' ', ""), "::std::vec::Vec<i32>");
        assert_eq!(types.column(&ints, false, "ids").unwrap().ty().to_string().replace(' ', ""), "::std::vec::Vec<::core::option::Option<i32>>");
    }

    #[test]
    fn one_element_of_a_list_is_named_in_the_singular() {
        use reylo_engine_core::types::{Field, Slot};
        let record = |fields: &[&str]| Type::structure(fields.iter().map(|f| Field::new(*f, Type::string().named("text"), false)).collect()).named("record");
        let list = |of: Type| Type::array(Slot::non_null(of));
        let post = || json!({ "type": "object", "properties": {
            "id": { "type": "integer", "format": "int32" },
            "comments": { "type": "array", "items": { "type": "object", "properties": { "body": { "type": "string" } }, "required": ["body"], "additionalProperties": false } },
        }, "required": ["id", "comments"], "additionalProperties": false });
        let document = |schema: serde_json::Value| Type { kind: Kind::Json(JsonType { schema: Some(schema) }), label: Some("jsonb".into()), comment: None, title: None, ext: None };
        let documents = |schema: serde_json::Value| document(json!({ "type": "array", "items": schema }));
        // Each column's type, then the items they need.
        let named = |columns: &[(&str, Type)]| -> (Vec<String>, Vec<String>) {
            let mut types = Types::new(Dialect::Postgres, Options::default(), Span::call_site(), false);
            let shapes: Vec<_> = columns.iter().map(|(name, t)| types.column(t, false, name).unwrap()).collect();
            let finished = types.finish(&BTreeSet::new()).unwrap();
            let shown = shapes.iter().map(|s| finished.named(s.ty()).to_string().replace(' ', "").replace("::std::vec::", "").replace("::reylo::sqlx::types::", "")).collect();
            let items = finished.items.iter().filter_map(|t| t.to_string().split_once("pub struct ").or(t.to_string().split_once("pub enum ")).map(|(_, rest)| rest.split_whitespace().next().unwrap_or_default().to_string())).collect();
            (shown, items)
        };
        let strings = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();

        // A Postgres array of rows, whose struct another column of the same row shares.
        assert_eq!(named(&[("posts", list(record(&["id"]))), ("latest_post", record(&["id"]))]).0, strings(&["Vec<Post>", "Post"]));
        // A JSON list, and the lists inside it.
        assert_eq!(named(&[("posts", documents(post()))]), (strings(&["Json<Vec<Post>>"]), strings(&["PostComment", "Post"])));
        // A list of values.
        let statuses = list(Type::string_of(vec!["draft".into(), "published".into()]));
        assert_eq!(named(&[("statuses", statuses)]).0, strings(&["Vec<Status>"]));
        // A list of lists, whose name is made singular once.
        assert_eq!(named(&[("aliases", documents(json!({ "type": "array", "items": post() })))]).0, strings(&["Json<Vec<Vec<Alias>>>"]));
        // A name that is its own plural.
        assert_eq!(named(&[("data", documents(post()))]).0, strings(&["Json<Vec<Data>>"]));
        // Where another item has the singular, the element keeps its longer name, and the other its own.
        assert_eq!(
            named(&[("post", document(post())), ("posts", documents(post()))]),
            (strings(&["Json<Post>", "Json<Vec<PostsItem>>"]), strings(&["PostCommentsItem", "Post", "PostsItemCommentsItem", "PostsItem"]))
        );
        assert_eq!(named(&[("post", record(&["id"])), ("posts", list(record(&["id", "title"])))]).0, strings(&["Post", "Vec<Posts>"]));
        let role = Type::string_of(vec!["admin".into(), "member".into()]).named("public.role");
        assert_eq!(named(&[("role", role), ("roles", documents(post()))]).0, strings(&["Role", "Json<Vec<RolesItem>>"]));
        // An item named as another's fallback, or as another's element, is no error.
        let holds = |key: &str| json!({ "type": "object", "properties": { key: post() }, "required": [key], "additionalProperties": false });
        assert_eq!(named(&[("event", document(holds("object"))), ("events", documents(post()))]).0, strings(&["Json<Event>", "Json<Vec<EventsItem>>"]));
        assert_eq!(named(&[("post", document(post())), ("post_object", document(post())), ("posts", documents(post()))]).0, strings(&["Json<Post>", "Json<PostObject>", "Json<Vec<PostsItem>>"]));
        assert_eq!(named(&[("post", record(&["a"])), ("post_record", record(&["b"])), ("posts", list(record(&["c"])))]).0, strings(&["Post", "PostRecord", "Vec<Posts>"]));
        // A singular that would hide one of the prelude's names.
        for (list, item) in [("options", "OptionsItem"), ("results", "ResultsItem"), ("strings", "StringsItem"), ("boxes", "BoxesItem"), ("futures", "FuturesItem"), ("rows", "RowsItem")] {
            assert_eq!(named(&[(list, documents(post()))]).0, vec![format!("Json<Vec<{item}>>")]);
        }
    }

    #[test]
    fn a_quoted_enum_type_is_named_and_found_unquoted() {
        let t = Type::string_of(vec!["MOVIE".into(), "BOOK".into()]).named("public.\"ResourceKind\"");
        let mut types = Types::new(Dialect::Postgres, Options::default(), Span::call_site(), false);
        let shape = types.column(&t, false, "kind").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        assert_eq!(finished.named(shape.ty()).to_string(), "ResourceKind");
        let kinds = Type::array(reylo_engine_core::types::Slot::nullable(t.clone())).named("public.\"_ResourceKind\"");
        let mut types = Types::new(Dialect::Postgres, Options::default(), Span::call_site(), false);
        let shape = types.column(&kinds, false, "kinds").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        assert_eq!(finished.named(shape.ty()).to_string().replace(' ', ""), "::std::vec::Vec<::core::option::Option<ResourceKind>>");
        let impls = super::postgres_impls(&format_ident!("ResourceKind"), "public.\"ResourceKind\"").to_string();
        assert!(impls.contains(r#"is_named (ty , "public.\"ResourceKind\"")"#), "{impls}");
        assert!(impls.contains(r#"array_of ("\"public\".\"ResourceKind\"")"#), "{impls}");
        assert_eq!((super::quoted("user.check"), super::quoted("s.\"a\"\"b\""), super::quoted("citext")), (r#""user"."check""#.into(), r#""s"."a""b""#.into(), r#""citext""#.into()));
        assert_eq!(super::qualified("\"a.b\".\"c\"\"d\""), ("\"a.b\"", "\"c\"\"d\""));
        assert_eq!(super::unquoted("\"c\"\"d\""), "c\"d");
    }

    #[test]
    fn a_sqlite_value_is_cast_to_what_a_column_of_its_name_holds() {
        use reylo_engine_core::types::{Field, Slot};
        let declared = |name: &str| Type::union(vec![Type::integer(64), Type::double(), Type::string()]).named(name);
        for (names, casts) in [
            (&["DATE", "datetime", "timestamptz", "TIME"][..], "as `cast(c as text)`, or `cast(c as integer)` for Unix time; reylo's jiff, chrono or time feature reads its text with no cast"),
            (&["timetz", "DATETIMEOFFSET"], "as `cast(c as text)`, or `cast(c as integer)` for Unix time"),
            (&["uuid", "UUID"], "as `cast(c as text)`, or `cast(c as blob)` for its 16 bytes; reylo's uuid feature reads either with no cast"),
            (&["json", "STRING", "enum('a', 'b')", "currency"], "as `cast(c as text)`, or `cast(c as real)` for a number"),
            (&["VARBINARY(16)", "bytea"], "as `cast(c as blob)`"),
            (&["DECIMAL(10, 2)", "number", "smallmoney"], "as `cast(c as real)`, or `cast(c as integer)` for whole numbers"),
            (&["NUMERIC", "NUM"], "as `cast(c as real)`, or `cast(c as integer)` for whole numbers, or `cast(c as text)` for a date or other text"),
        ] {
            for name in names {
                let error = column(Dialect::Sqlite, declared(name)).unwrap_err();
                assert!(error.starts_with(&format!("c is declared {name}, ")) && error.ends_with(&format!("cast it in the statement to the one it holds, {casts}")), "{error}");
            }
        }
        // A value of no known type is cast to a type each database has a cast to.
        for (dialect, casts) in [(Dialect::Sqlite, "as `cast(c as integer)`, or `cast(c as text)`"), (Dialect::Mysql, "as `cast(c as signed)`, or `cast(c as char)`")] {
            let error = column(dialect, Type::unknown()).unwrap_err();
            assert!(error.contains(casts), "{error}");
        }
        // A parameter is written with a colon, and a row's member by its type there.
        let mut types = Types::new(Dialect::Sqlite, Options::default(), Span::call_site(), false);
        let mut param = |t: &Type, name: &str| types.param(t, false, name).map(|(s, _)| s.ty().to_string()).map_err(|e| e.to_string());
        assert!(param(&declared("DATE"), "since").unwrap_err().contains("as `cast(:since as text)`, or `cast(:since as integer)`"));
        assert!(param(&declared("DATE"), "1").unwrap_err().contains("as `cast(?1 as text)`"));
        assert_eq!(param(&declared("BOOLEAN"), "open"), Ok("bool".into()));
        let rows = Type::array(Slot::non_null(Type::structure(vec![Field::new("at", declared("NUMERIC"), false)])));
        assert!(param(&rows, "rows").unwrap_err().ends_with("write its type in the row as the one it holds, as `at real`, or `at integer` for whole numbers, or `at text` for a date or other text; an insert selects such rows, as `insert into t (at) select at from :rows::rows(at …)`"));
    }

    #[test]
    fn a_sqlite_column_declared_a_date_is_the_date_feature_s_type_and_a_parameter_is_not() {
        let declared = |name: &str| Type::union(vec![Type::integer(64), Type::double(), Type::string()]).named(name);
        let types = |dates: Option<Dates>, jiff: bool| Types::with_features(Dialect::Sqlite, Features { options: Options { dates, ..Default::default() }, jiff, ..Default::default() }, Span::call_site(), false);
        for (names, chrono, time, jiff) in [
            (&["DATE", "date"][..], "NaiveDate", "Date", "civil::Date"),
            (&["TIME", "time(3)", "time without time zone"], "NaiveTime", "Time", "civil::Time"),
            (&["DATETIME", "timestamp", "datetime(6)", "TIMESTAMP  WITHOUT TIME ZONE"], "NaiveDateTime", "PrimitiveDateTime", "civil::DateTime"),
            (&["timestamptz", "TIMESTAMPTZ(3)", "timestamp(3) with time zone"], "DateTime<::reylo::sqlx::types::chrono::Utc>", "OffsetDateTime", "Timestamp"),
        ] {
            for name in names {
                for (mut types, ty, decoded) in [
                    (types(Some(Dates::Chrono), false), format!("::reylo::sqlx::types::chrono::{chrono}"), format!("::reylo::Exact<::reylo::sqlx::types::chrono::{chrono}>")),
                    (types(Some(Dates::Time), false), format!("::reylo::sqlx::types::time::{time}"), format!("::reylo::Exact<::reylo::sqlx::types::time::{time}>")),
                    (types(Some(Dates::Chrono), true), format!("::reylo::__private::jiff::{jiff}"), format!("::reylo::__private::Jiff<::reylo::__private::jiff::{jiff}>")),
                ] {
                    let shape = types.column(&declared(name), false, "at").unwrap();
                    let plain = |t: TokenStream2| t.to_string().replace(' ', "");
                    assert_eq!((plain(shape.ty()), plain(shape.decode_ty())), (ty, decoded), "{name}");
                    // SQLite compares a parameter with the text the column stores, whatever its form.
                    let Err(error) = types.param(&declared(name), false, "at") else { panic!("{name} typed a parameter") };
                    assert!(error.to_string().ends_with("as `cast(:at as text)`, or `cast(:at as integer)` for Unix time"), "{error}");
                }
            }
        }
        // Any other name still asks for the cast, a UUID's and a time's with a zone included, and a
        // value of another affinity keeps the type its name gives it.
        let mut on = types(None, true);
        for name in ["UUID", "NUMERIC", "timetz", "time with time zone", "DATETIMEOFFSET", "dates"] {
            assert!(on.column(&declared(name), false, "c").is_err(), "{name}");
        }
        assert_eq!(on.column(&declared("DATE TEXT"), false, "c").unwrap().ty().to_string().replace(' ', ""), "::std::string::String");
    }

    #[test]
    fn a_sqlite_column_declared_a_uuid_is_one_and_a_parameter_is_where_a_check_keeps_its_bytes() {
        let any = |name: &str| Type::union(vec![Type::integer(64), Type::double(), Type::string(), Type::bytes()]).named(name);
        let types = |uuid: bool| Types::new(Dialect::Sqlite, Options { uuid, ..Default::default() }, Span::call_site(), false);
        let plain = |t: TokenStream2| t.to_string().replace(' ', "");
        let read = |t: &Type| types(true).column(t, false, "id").map(|s| (plain(s.ty()), plain(s.decode_ty()))).map_err(|e| e.to_string());
        let uuid = "::reylo::sqlx::types::Uuid".to_string();
        for t in [any("uuid"), any("UUID"), Type::bytes().named("uuid"), Type::string().named("uuid")] {
            assert_eq!(read(&t), Ok((uuid.clone(), format!("::reylo::Exact<{uuid}>"))));
        }
        let bound = |t: &Type| types(true).param(t, false, "id").map(|(s, _)| plain(s.ty())).map_err(|e| e.to_string());
        assert_eq!(bound(&Type::bytes().named("uuid")), Ok(uuid));
        assert_eq!(bound(&Type::string().named("uuid")), Ok("&'astr".into()));
        assert!(bound(&any("uuid")).unwrap_err().contains("`cast(:id as text)`, or `cast(:id as blob)` for its 16 bytes"));
        // Another name keeps its own type, and with no feature a UUID's asks for the cast.
        assert!(read(&any("GUID")).is_err() && types(false).column(&any("uuid"), false, "id").is_err());
        assert_eq!(read(&Type::bytes().named("BLOB")).unwrap().0, "::std::vec::Vec<u8>");
    }

    #[test]
    fn what_no_one_rust_type_holds_stays_any_json() {
        for schema in [json!({}), json!({ "type": ["string", "integer"] }), json!({ "type": "array", "prefixItems": [{ "type": "string" }] }), json!({ "enum": ["a", 1] })] {
            assert_eq!(checked(schema.clone()).0, "::reylo::serde_json::Value", "{schema}");
        }
        // `{"not": {}}` admits nothing, so a union with it collapses to the other member.
        assert_eq!(checked(json!({ "anyOf": [{ "type": "string" }, { "not": {} }] })).0, "::reylo::sqlx::types::Json<::std::string::String>");
    }

    #[test]
    fn a_decimal_read_as_any_json_is_refused_wherever_it_stands() {
        let decimal = json!({ "type": "number", "format": "decimal" });
        let text = json!({ "type": "string" });
        let tuple = |item: &serde_json::Value| json!({ "type": "array", "prefixItems": [text, item], "items": false, "minItems": 2 });
        let object = |key: &str, value: &serde_json::Value, rest: serde_json::Value| json!({ "type": "object", "properties": { key: value }, "required": [key], "additionalProperties": rest });
        let refused = |schema: serde_json::Value| column(Dialect::Postgres, Type { kind: Kind::Json(JsonType { schema: Some(schema) }), label: None, comment: None, title: None, ext: None }).unwrap_err();
        // The innermost value with a name of its own is the one refused.
        for (schema, label) in [
            (tuple(&decimal), "c"),
            (tuple(&tuple(&decimal)), "c"),
            (tuple(&json!({ "type": ["number", "null"], "format": "decimal" })), "c"),
            (tuple(&json!({ "type": "array", "items": decimal })), "c"),
            (tuple(&object("price", &decimal, json!(false))), "c"),
            (tuple(&json!({ "type": "object", "additionalProperties": decimal })), "c"),
            (json!({ "type": "array", "items": tuple(&decimal) }), "c_item"),
            (object("pair", &tuple(&decimal), json!(false)), "c_pair"),
            (json!({ "anyOf": [object("price", &decimal, json!(false)), { "type": "null" }] }), "c_price"),
            (object("--", &decimal, json!(false)), "c"),
            (json!({ "type": "object", "properties": { "a-b": text, "a_b": decimal }, "required": ["a-b", "a_b"], "additionalProperties": false }), "c"),
            (object("name", &text, decimal.clone()), "c_value"),
            (json!({ "anyOf": [object("price", &decimal, json!(false)), { "type": "string" }] }), "c"),
            (json!({ "anyOf": [{ "type": "array", "items": decimal }, object("name", &text, json!(false))] }), "c"),
        ] {
            assert!(refused(schema.clone()).starts_with(&format!("{label} holds a decimal inside JSON")), "{schema}: {}", refused(schema.clone()));
        }
        // Only a schema's own positions are read, never a listed value that looks like one.
        for schema in [
            tuple(&json!({ "type": "number", "format": "double" })),
            tuple(&json!({ "type": "integer", "format": "int64" })),
            tuple(&text),
            tuple(&json!({})),
            json!({ "enum": ["a", { "type": "number", "format": "decimal" }] }),
            object("--", &text, json!(true)),
        ] {
            assert_eq!(checked(schema.clone()).0, "::reylo::serde_json::Value", "{schema}");
        }
    }

    #[test]
    fn structured_parameters_generate_structs_with_dialect_wire_codecs() {
        use reylo_engine_core::types::{Field, Slot};
        let on = Options {
            dates: Some(Dates::Chrono),
            uuid: true,
            decimals: Some(Decimals::RustDecimal),
            pgvector: true,
            networks: Some(Networks::IpNet),
            mac_address: true,
            bit_vec: true,
            sqlx_0_8: false,
            driver: Driver::Sqlx,
        };
        let normal = |t: TokenStream2| t.to_string().replace(' ', "");

        // Postgres: required, `?` optional default, nullable, bytea, bytea[], float, numeric,
        // timestamptz, inet, bit, vector, halfvec, Postgres enum, typed jsonb, untyped jsonb,
        // keyword key and hyphenated key.
        let meta_schema = json!({
            "type": "object",
            "properties": { "source": { "type": "string" } },
            "required": ["source"],
            "additionalProperties": false,
        });
        let fields = vec![
            Field::new("id", Type::integer(64).named("int8"), false),
            Field { optional: true, ..Field::new("status", Type::string().named("text"), false) },
            Field { optional: true, ..Field::new("note", Type::string().named("text"), true) },
            Field::new("raw", Type::bytes().named("bytea"), false),
            Field { optional: true, ..Field::new("blobs", Type::array(Slot::nullable(Type::bytes().named("bytea"))).named("_bytea"), true) },
            Field::new("score", Type::double().named("float8"), false),
            Field::new("amount", Type::decimal(Default::default()).named("numeric"), false),
            Field::new("at", Type::new(Kind::Instant(Default::default())).named("timestamptz"), false),
            Field::new("addr", Type::union(vec![Type::bytes(), Type::bytes()]).named("inet"), false),
            Field::new("flags", Type::array(Slot::non_null(Type::boolean())).named("bit"), false),
            Field::new("emb", Type::array(Slot::non_null(Type::single())).named("extensions.vector"), false),
            Field::new("half", Type::array(Slot::non_null(Type::float(5, 10))).named("public.halfvec"), false),
            Field::new("mood", Type::string_of(vec!["ok".into(), "sad".into()]).named("public.mood"), false),
            Field::new("meta", Type { kind: Kind::Json(JsonType { schema: Some(meta_schema) }), label: Some("jsonb".into()), comment: None, title: None, ext: None }, true),
            Field::new("extra", Type::json().named("jsonb"), true),
            Field::new("type", Type::string().named("text"), false),
            Field::new("font-size", Type::integer(32).named("int4"), false),
        ];
        let rows = Type::array(Slot::non_null(Type::structure(fields)));
        let mut types = Types::new(Dialect::Postgres, on, Span::call_site(), false);
        let (shape, borrowed) = types.param(&rows, false, "events").unwrap();
        assert!(!borrowed);
        let finished = types.finish(&BTreeSet::new()).unwrap();
        assert!(finished.vector_wire && finished.halfvec_wire);
        assert_eq!(normal(finished.named(shape.ty())), "::std::vec::Vec<Event>");
        assert_eq!(normal(finished.named(shape.encode(quote!(&self.events)))), "::reylo::__private::json_text(&self.events)");
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains("pubstructEvent{"), "{all}");
        assert!(all.contains("#[serde(rename=\"id\")]pubid:i64"), "{all}");
        // `?` non-null default omits key when None; nullable sends null when None.
        assert!(all.contains("#[serde(rename=\"status\",skip_serializing_if=\"::core::option::Option::is_none\")]pubstatus:::core::option::Option<::std::string::String>"), "{all}");
        assert!(all.contains("#[serde(rename=\"note\")]pubnote:::core::option::Option<::std::string::String>"), "{all}");
        assert!(all.contains("#[serde(rename=\"raw\",serialize_with=\"::reylo::__private::pg_wire\")]pubraw:::std::vec::Vec<u8>"), "{all}");
        assert!(all.contains("#[serde(rename=\"blobs\",serialize_with=\"::reylo::__private::pg_wire\")]pubblobs:::core::option::Option<::std::vec::Vec<::core::option::Option<::std::vec::Vec<u8>>>>"), "{all}");
        assert!(all.contains("#[serde(rename=\"score\",serialize_with=\"::reylo::__private::pg_wire\")]pubscore:f64"), "{all}");
        assert!(all.contains("#[serde(rename=\"amount\",serialize_with=\"::reylo::__private::pg_wire\")]pubamount:::reylo::sqlx::types::Decimal"), "{all}");
        assert!(all.contains("#[serde(rename=\"at\",serialize_with=\"::reylo::__private::pg_wire\")]pubat:::reylo::sqlx::types::chrono::DateTime<::reylo::sqlx::types::chrono::Utc>"), "{all}");
        assert!(all.contains("#[serde(rename=\"addr\",serialize_with=\"::reylo::__private::pg_wire\")]pubaddr:::reylo::sqlx::types::ipnet::IpNet"), "{all}");
        assert!(all.contains("#[serde(rename=\"flags\",serialize_with=\"::reylo::__private::pg_wire\")]pubflags:::reylo::sqlx::types::BitVec"), "{all}");
        assert!(all.contains("#[serde(rename=\"emb\",serialize_with=\"__reylo_pg_vector_wire\")]pubemb:::pgvector::Vector"), "{all}");
        assert!(all.contains("#[serde(rename=\"half\",serialize_with=\"__reylo_pg_vector_wire\")]pubhalf:::pgvector::HalfVector"), "{all}");
        assert!(all.contains("#[serde(rename=\"mood\")]pubmood:Mood"), "{all}");
        // Typed JSON inside a row struct is `Option<Meta>`, not `sqlx::types::Json<Meta>`.
        assert!(all.contains("#[serde(rename=\"meta\",serialize_with=\"__reylo_member_0\")]pubmeta:::core::option::Option<Meta>"), "{all}");
        assert!(all.contains("#[serde(rename=\"extra\",serialize_with=\"__reylo_member_1\")]pubextra:::core::option::Option<::reylo::serde_json::Value>"), "{all}");
        assert!(all.contains("#[serde(rename=\"type\")]pubr#type:::std::string::String"), "{all}");
        assert!(all.contains("#[serde(rename=\"font-size\")]pubfont_size:i32"), "{all}");

        // Parameter named `rows` singularizes to `Row`, which collides with reserved `Row` and uses `RowInput`.
        let one = Type::array(Slot::non_null(Type::structure(vec![Field::new("id", Type::integer(32).named("int4"), false)])));
        let mut types = Types::new(Dialect::Postgres, on, Span::call_site(), false);
        let (shape, _) = types.param(&one, false, "rows").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        assert_eq!(normal(finished.named(shape.ty())), "::std::vec::Vec<RowInput>");

        // SQLite: blob affinity union and real get sqlite_wire; `?` optional default uses skip_serializing_if.
        let sqlite_rows = Type::array(Slot::non_null(Type::structure(vec![
            Field::new("id", Type::integer(64), false),
            Field { optional: true, ..Field::new("role", Type::string(), false) },
            Field::new("data", Type::union(vec![Type::bytes(), Type::string()]).named("BLOB"), true),
            Field::new("score", Type::double(), false),
        ])));
        let mut types = Types::new(Dialect::Sqlite, Options::default(), Span::call_site(), false);
        types.param(&sqlite_rows, false, "items").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains("pubstructItem{"), "{all}");
        assert!(all.contains("#[serde(rename=\"role\",skip_serializing_if=\"::core::option::Option::is_none\")]pubrole:::core::option::Option<::std::string::String>"), "{all}");
        assert!(all.contains("#[serde(rename=\"data\",serialize_with=\"::reylo::__private::sqlite_wire\")]pubdata:::core::option::Option<::std::vec::Vec<u8>>"), "{all}");
        assert!(all.contains("#[serde(rename=\"score\",serialize_with=\"::reylo::__private::sqlite_wire\")]pubscore:f64"), "{all}");

        // MySQL: nullable column works, `?` non-null default is refused clearly.
        let mysql_ok = Type::structure(vec![
            Field::new("id", Type::unsigned(64).named("bigint"), false),
            Field { optional: true, ..Field::new("note", Type::string().named("varchar"), true) },
            Field::new("raw", Type::bytes().named("blob"), false),
            Field::new("at", Type::new(Kind::Instant(Default::default())).named("timestamp"), false),
            Field::new("spot", Type::new(Kind::Geometry(Default::default())).named("point"), false),
            Field::new("tags", Type::new(Kind::Array(reylo_engine_core::types::ArrayType { distinct: true, ..reylo_engine_core::types::ArrayType::of(Slot::non_null(Type::string_of(vec!["a".into(), "b".into()]))) })).named("set"), false),
        ]);
        let mut types = Types::new(Dialect::Mysql, on, Span::call_site(), false);
        let (shape, _) = types.param(&mysql_ok, false, "user").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        assert_eq!(normal(finished.named(shape.ty())), "User");
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains("#[serde(rename=\"note\")]pubnote:::core::option::Option<::std::string::String>"), "{all}");
        assert!(all.contains("#[serde(rename=\"raw\",serialize_with=\"::reylo::__private::mysql_wire\")]pubraw:::std::vec::Vec<u8>"), "{all}");
        assert!(all.contains("#[serde(rename=\"at\",serialize_with=\"::reylo::__private::mysql_wire\")]pubat:::reylo::sqlx::types::chrono::DateTime<::reylo::sqlx::types::chrono::Utc>"), "{all}");
        // A geometry is its bytes, in hexadecimal as binary data is, and a SET a list of its labels.
        assert!(all.contains("#[serde(rename=\"spot\",serialize_with=\"::reylo::__private::mysql_wire\")]pubspot:::std::vec::Vec<u8>"), "{all}");
        assert!(all.contains("#[serde(rename=\"tags\",serialize_with=\"::reylo::__private::set_wire\")]pubtags:::std::vec::Vec<Tag>"), "{all}");
        assert!(all.contains("pubenumTag{"), "{all}");

        let mysql_opt = Type::array(Slot::non_null(Type::structure(vec![
            Field { optional: true, ..Field::new("status", Type::string().named("varchar"), false) },
        ])));
        let mut types = Types::new(Dialect::Mysql, on, Span::call_site(), false);
        types.param(&mysql_opt, false, "users").unwrap();
        let all: String = types.finish(&BTreeSet::new()).unwrap().items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains("#[serde(rename=\"status\",skip_serializing_if=\"::core::option::Option::is_none\")]pubstatus:::core::option::Option<::std::string::String>"), "{all}");

        // Colliding field names and unnameable keys are refused.
        let collide = Type::structure(vec![Field::new("a-b", Type::string(), false), Field::new("a_b", Type::string(), false)]);
        let mut types = Types::new(Dialect::Postgres, on, Span::call_site(), false);
        assert!(types.param(&collide, false, "row").err().unwrap().to_string().contains("both the Rust field a_b"));

        let bad_key = Type::structure(vec![Field::new("self", Type::string(), false)]);
        let mut types = Types::new(Dialect::Postgres, on, Span::call_site(), false);
        assert!(types.param(&bad_key, false, "row").err().unwrap().to_string().contains("no Rust field name"));

        // Postgres jsonb[] inside ::rows preserves nullable elements and uses pg_json_array_wire.
        let pg_json_arr = Type::array(Slot::non_null(Type::structure(vec![
            Field::new("tags", Type::array(Slot::nullable(Type::string().named("text"))).named("_text"), false),
            Field::new("docs", Type::array(Slot::nullable(Type::json().named("jsonb"))).named("_jsonb"), true),
        ])));
        let mut types = Types::new(Dialect::Postgres, on, Span::call_site(), false);
        types.param(&pg_json_arr, false, "items").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains("#[serde(rename=\"tags\")]pubtags:::std::vec::Vec<::core::option::Option<::std::string::String>>"), "{all}");
        assert!(all.contains("#[serde(rename=\"docs\",serialize_with=\"::reylo::__private::pg_json_array_wire\")]pubdocs:::core::option::Option<::std::vec::Vec<::core::option::Option<::reylo::serde_json::Value>>>"), "{all}");

        // A SQLite `boolean` member, which the engine names by its declaration, as a BOOLEAN column.
        let sqlite_bool_rows = Type::array(Slot::non_null(Type::structure(vec![
            Field { optional: true, ..Field::new("active", Type::union(vec![Type::integer(64), Type::double(), Type::string(), Type::bytes()]).named("boolean"), false) },
        ])));
        let mut types = Types::new(Dialect::Sqlite, Options::default(), Span::call_site(), false);
        types.param(&sqlite_bool_rows, false, "users").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains("#[serde(rename=\"active\",skip_serializing_if=\"::core::option::Option::is_none\")]pubactive:::core::option::Option<bool>"), "{all}");

        // MySQL members as the engine types them: a truth value as a TINYINT(1), a BIT as its bits,
        // an ENUM with its labels.
        let bit = |width: u64| {
            let array = reylo_engine_core::types::ArrayType { size: Some(reylo_engine_core::types::Size::exact(width)), ..reylo_engine_core::types::ArrayType::of(Slot::non_null(Type::boolean())) };
            Type { kind: Kind::Array(array), ..Type::boolean() }.named("bit")
        };
        let mysql_probe_rows = Type::array(Slot::non_null(Type::structure(vec![
            Field::new("active", Type::integer(8).named("tinyint(1)"), false),
            Field::new("flag", bit(1), false),
            Field::new("flags", bit(8), true),
            Field::new("status", Type::string_of(vec!["new".into(), "gone".into()]).named("enum"), false),
        ])));
        let mut types = Types::new(Dialect::Mysql, on, Span::call_site(), false);
        types.param(&mysql_probe_rows, false, "users").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains("#[serde(rename=\"active\",serialize_with=\"::reylo::__private::mysql_wire\")]pubactive:bool"), "{all}");
        assert!(all.contains("#[serde(rename=\"flag\",serialize_with=\"::reylo::__private::mysql_wire\")]pubflag:bool"), "{all}");
        assert!(all.contains("#[serde(rename=\"flags\")]pubflags:::core::option::Option<u64>"), "{all}");
        assert!(all.contains("#[serde(rename=\"status\")]pubstatus:Status"), "{all}");
        assert!(all.contains("pubenumStatus{New,Gone,}"), "{all}");
    }

    #[test]
    fn postgres_timetz_ranges_multiranges_composites_and_all_codecs_map_cleanly() {
        use reylo_engine_core::types::{Field, GeometryType, RangeType, Slot, TimeType, XmlType};
        let on = Options {
            dates: Some(Dates::Chrono),
            uuid: true,
            decimals: Some(Decimals::RustDecimal),
            pgvector: true,
            networks: Some(Networks::IpNet),
            mac_address: true,
            bit_vec: true,
            sqlx_0_8: false,
            driver: Driver::Sqlx,
        };
        let normal = |t: TokenStream2| t.to_string().replace(' ', "");

        // timetz with chrono and time
        let timetz = Type::new(Kind::Time(TimeType { offset: true, ..Default::default() })).named("timetz");
        assert_eq!(
            column_with(Dialect::Postgres, on, &timetz),
            Ok(("::reylo::sqlx::postgres::types::PgTimeTz<::reylo::sqlx::types::chrono::NaiveTime,::reylo::sqlx::types::chrono::FixedOffset>".into(), false))
        );
        let time_opt = Options { dates: Some(Dates::Time), ..Options::default() };
        assert_eq!(
            column_with(Dialect::Postgres, time_opt, &timetz),
            Ok(("::reylo::sqlx::postgres::types::PgTimeTz<::reylo::sqlx::types::time::Time,::reylo::sqlx::types::time::UtcOffset>".into(), false))
        );

        // Built-in range works; direct multirange column is refused because sqlx rejects typtype = 'm',
        // while a multirange member inside ::rows(...) works via JSON text + pg_multirange_wire.
        let int4range = Type::new(Kind::Range(RangeType { subtype: Box::new(Type::integer(32).named("int4")) })).named("int4range");
        let int4mr = Type::new(Kind::Multirange(RangeType { subtype: Box::new(Type::integer(32).named("int4")) })).named("int4multirange");
        assert_eq!(column_with(Dialect::Postgres, on, &int4range), Ok(("::reylo::sqlx::postgres::types::PgRange<i32>".into(), false)));
        assert!(column_with(Dialect::Postgres, on, &int4mr).unwrap_err().contains("pg_type.typtype = 'm'"));

        let mr_rows = Type::array(Slot::non_null(Type::structure(vec![Field::new("spans", int4mr, false)])));
        let mut types = Types::new(Dialect::Postgres, on, Span::call_site(), false);
        types.param(&mr_rows, false, "rows").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains("#[serde(rename=\"spans\",serialize_with=\"::reylo::__private::pg_multirange_wire\")]pubspans:::std::vec::Vec<::reylo::sqlx::postgres::types::PgRange<i32>>"), "{all}");

        // Custom range emits hidden codec wrapper; custom multirange column is refused clearly.
        let floatrange = Type::new(Kind::Range(RangeType { subtype: Box::new(Type::double().named("float8")) })).named("public.floatrange");
        let floatmr = Type::new(Kind::Multirange(RangeType { subtype: Box::new(Type::double().named("float8")) })).named("public.floatmultirange");
        let mut types = Types::new(Dialect::Postgres, on, Span::call_site(), false);
        let r_shape = types.column(&floatrange, false, "r").unwrap();
        assert!(types.column(&floatmr, false, "mr").err().unwrap().to_string().contains("pg_type.typtype = 'm'"));
        let finished = types.finish(&BTreeSet::new()).unwrap();
        assert_eq!(normal(finished.named(r_shape.ty())), "::reylo::sqlx::postgres::types::PgRange<f64>");
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains("struct__ReyloRange0") && all.contains(r#"with_name("\"public\".\"floatrange\"")"#), "{all}");

        // Named composite + anonymous subquery `record` composite
        let named_comp = Type::structure(vec![
            Field::new("street", Type::string().named("varchar"), false),
            Field::new("meta", Type::json().named("json"), true),
            Field::new("email", Type::string().named("text"), false),
        ])
        .named("public.address");
        let anon_record = Type::structure(vec![Field::new("id", Type::integer(32).named("int4"), false)]).named("record");
        let mut types = Types::new(Dialect::Postgres, on, Span::call_site(), false);
        let c1 = types.column(&named_comp, false, "addr").unwrap();
        let c2 = types.column(&anon_record, false, "buyer").unwrap();
        let finished = types.finish(&BTreeSet::new()).unwrap();
        assert_eq!(normal(finished.named(c1.ty())), "Address");
        assert_eq!(normal(finished.named(c2.ty())), "Buyer");
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains("with_oid(::reylo::sqlx::postgres::types::Oid(2249))"), "{all}");

        // Scalar, vector, full-text, extension & spatial Postgres codecs
        assert_eq!(column_with(Dialect::Postgres, on, &Type::new(Kind::Xml(XmlType { fragment: true, schemas: None })).named("xml")), Ok(("::std::string::String".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::string().named("char")), Ok(("::std::string::String".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::string().named("public.citext")), Ok(("::std::string::String".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("tsvector")), Ok(("::std::string::String".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("tsquery")), Ok(("::std::string::String".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("jsonpath")), Ok(("::std::string::String".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("pg_lsn")), Ok(("::std::string::String".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("tid")), Ok(("::std::string::String".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("xid")), Ok(("u32".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("cid")), Ok(("u32".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("xid8")), Ok(("u64".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("regclass")), Ok(("::reylo::sqlx::postgres::types::Oid".into(), false)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("regdatabase")), Ok(("::reylo::sqlx::postgres::types::Oid".into(), false)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("pg_snapshot")), Ok(("::std::string::String".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("int2vector")), Ok(("::std::vec::Vec<i16>".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("oidvector")), Ok(("::std::vec::Vec<::reylo::sqlx::postgres::types::Oid>".into(), false)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("public.lquery")), Ok(("::reylo::sqlx::postgres::types::PgLQuery".into(), false)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("public.ltxtquery")), Ok(("::std::string::String".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::opaque("public.cube")), Ok(("::reylo::sqlx::postgres::types::PgCube".into(), false)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::new(Kind::Geometry(GeometryType::default())).named("public.geometry")), Ok(("::std::vec::Vec<u8>".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::new(Kind::Geometry(GeometryType::default())).named("public.geography")), Ok(("::std::vec::Vec<u8>".into(), true)));
        assert_eq!(column_with(Dialect::Postgres, on, &Type::array(Slot::non_null(Type::single())).named("public.sparsevec")), Ok(("::std::string::String".into(), true)));

        // Scalar `citext`, a domain over it too, binds through a schema-qualified codec wrapper
        // (not `&str` / TEXT) so Postgres picks `citext_eq` even when the extension schema is off
        // `search_path`.
        let mut types = Types::new(Dialect::Postgres, on, Span::call_site(), false);
        let (ci_shape, ci_borrowed) = types.param(&Type::string().named("ext.citext"), false, "ci").unwrap();
        assert!(!ci_borrowed);
        assert_eq!(normal(ci_shape.ty()), "::std::string::String");
        assert!(normal(ci_shape.encode(quote!(&self.ci))).contains("__ReyloCiText0("));
        let finished = types.finish(&BTreeSet::new()).unwrap();
        let all: String = finished.items.iter().map(|t| normal(t.clone())).collect();
        assert!(all.contains(r#"with_name("\"ext\".\"citext\"")"#) && all.contains(r#"array_of("\"ext\".\"citext\"")"#), "{all}");

        // MySQL GEOMETRY and VECTOR (VECTOR works on sqlx 0.9, refused cleanly on sqlx 0.8)
        let mysql_vec = Type::array(Slot::non_null(Type::single())).named("vector");
        assert_eq!(column_with(Dialect::Mysql, on, &Type::new(Kind::Geometry(GeometryType::default())).named("point")), Ok(("::std::vec::Vec<u8>".into(), true)));
        assert_eq!(column_with(Dialect::Mysql, on, &mysql_vec), Ok(("::std::vec::Vec<f32>".into(), true)));
        let on_08 = Options { sqlx_0_8: true, ..on };
        let err = column_with(Dialect::Mysql, on_08, &mysql_vec).unwrap_err();
        assert!(err.contains("sqlx 0.9") && err.contains("0xf2"), "{err}");
    }

    /// A schema whose every rule the generated type holds needs no check as its value is sent.
    #[test]
    fn a_json_schema_is_checked_where_its_rust_type_does_not_hold_it() {
        use serde_json::json;
        for schema in [
            json!(true),
            json!({}),
            json!({ "type": "integer" }),
            json!({ "type": ["integer", "null"], "format": "int32", "description": "a count" }),
            json!({ "type": "array", "items": { "type": "string" } }),
            json!({ "type": "object", "properties": { "n": { "type": "number" } }, "required": ["n"], "additionalProperties": false }),
            json!({ "type": "object", "additionalProperties": { "type": "boolean" } }),
        ] {
            assert!(holds(&schema), "{schema}");
        }
        for schema in [
            json!(false),
            json!({ "type": "integer", "minimum": 1 }),
            json!({ "type": "null" }),
            json!({ "type": "array", "items": { "type": ["null"] } }),
            json!({ "type": ["integer", "string"] }),
            json!({ "type": "string", "format": "date" }),
            json!({ "type": "string", "enum": ["a", "b"] }),
            json!({ "type": "array", "items": { "type": "string", "pattern": "^a" } }),
            json!({ "type": "object", "properties": { "role": { "type": "string", "default": "member" } } }),
            json!({ "type": "object", "properties": { "a-b": {}, "a_b": {} } }),
            json!({ "type": "object", "properties": { "a": {} }, "additionalProperties": { "type": "string" } }),
            json!({ "properties": { "a": {} } }),
        ] {
            assert!(!holds(&schema), "{schema}");
        }
        let check = |schema, own| {
            let param = reylo_engine_core::api::Param { schema: Some(schema), ..reylo_engine_core::api::Param::new("p", Type::json().named("jsonb")) };
            Types::new(Dialect::Postgres, Options::default(), Span::call_site(), false).json_check(&param, own).is_some()
        };
        assert!(!check(json!({ "type": "integer" }), false) && check(json!({ "type": "integer", "minimum": 1 }), false));
        // A type of the crate's own may hold anything.
        assert!(check(json!({ "type": "integer" }), true) && !check(json!({}), true));
    }
}
