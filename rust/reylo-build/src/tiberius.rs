//! A query's items on tiberius, SQL Server's driver. Reylo reads and writes every value itself there
//! (`reylo::__private::tds`), and declares each parameter as the type the analysis read, by [`Types::declared`].

use crate::types::{Leaf, Shape, Types};
use proc_macro2::{Ident, Literal, TokenStream as TokenStream2};
use quote::quote;
use reylo_engine_core::api::Param;
use reylo_engine_core::types::{BytesType, Kind, Size, StringType, Type};

/// How many bytes or characters a type holds, 0 for no bound.
fn most(size: Option<&Size>) -> u32 {
    size.and_then(|size| size.exact.or(size.max)).and_then(|most| u32::try_from(most).ok()).unwrap_or(0)
}

impl Types {
    /// `reylo::__private::tds::Declared` of a parameter: the type its descriptor names, where declaring it
    /// changes no value.
    pub(crate) fn declared(&self, param: &Param) -> syn::Result<TokenStream2> {
        let of = quote!(::reylo::__private::tds::Declared);
        let mut t = &param.ty;
        while let Kind::Enum(e) | Kind::Literal(e) = &t.kind {
            t = &e.ty;
        }
        let name = t.label.as_deref().unwrap_or_default();
        // The result takes the parameter's own type, or its cast names one.
        let cast = param.cast.is_some();
        let digits = param.bind_length.or_else(|| t.second_digits());
        let kept = digits.filter(|_| cast || param.bind_length.is_some()).map(|digits| digits as u8);
        Ok(match (&t.kind, name) {
            (Kind::Json(_) | Kind::JsonEncoded(_), _) => quote!(#of::Wide { most: 0, kept: false }),
            (_, "bit" | "tinyint" | "smallint" | "int" | "bigint" | "real" | "float" | "uniqueidentifier") => quote!(#of::As(#name)),
            (_, "datetime2" | "datetimeoffset" | "time") => match kept {
                Some(digits) => {
                    let name = format!("{name}({digits})");
                    quote!(#of::Clock { name: #name, kept: ::core::option::Option::Some(#digits) })
                }
                None => quote!(#of::Clock { name: #name, kept: ::core::option::Option::None }),
            },
            (_, "date" | "datetime" | "smalldatetime") => {
                let kept = kept.is_some() && name != "date";
                quote!(#of::Moment { name: #name, kept: #kept })
            }
            // A factor of a product, whose digits SQL Server would keep too few of in any one type.
            (Kind::Decimal(d), _) if d.precision.is_none() => quote!(#of::Number),
            (Kind::Decimal(d), _) => {
                let (Some(precision), Some(scale)) = (d.precision, d.max_scale.and_then(|scale| u32::try_from(scale).ok())) else { return Err(self.undeclared(param)) };
                let money = matches!(name, "money" | "smallmoney");
                let name = if money { name.to_string() } else { format!("{name}({precision}, {scale})") };
                // Money holds only part of the numbers with as many digits as its largest.
                let whole = precision - scale - u32::from(money && !cast);
                quote!(#of::Decimal { name: #name, whole: #whole, scale: #scale, kept: #cast })
            }
            (Kind::Bytes(BytesType { size, .. }), _) => {
                let most = most(size.as_ref());
                quote!(#of::Bytes { most: #most, kept: #cast })
            }
            // A fixed-length type as its variable one, since the blanks it pads with count in a LIKE pattern.
            (Kind::String(StringType { size, .. }), "nchar" | "nvarchar" | "sysname" | "ntext") => {
                let most = most(size.as_ref());
                quote!(#of::Wide { most: #most, kept: #cast })
            }
            (Kind::String(StringType { size, encoding, .. }), "char" | "varchar" | "text") => {
                let (most, page) = (most(size.as_ref()), encoding.as_deref().unwrap_or_default());
                quote!(#of::Narrow { most: #most, kept: #cast, page: #page })
            }
            _ => return Err(self.undeclared(param)),
        })
    }

    fn undeclared(&self, param: &Param) -> syn::Error {
        // A sql_variant holds no text of a max type.
        let most = if param.ty.label.as_deref() == Some("sql_variant") { "4000" } else { "max" };
        syn::Error::new(self.span(), format!("the parameter {} is {}, which can't be sent to SQL Server as it is: cast it in the statement, as `cast(@{} as nvarchar({most}))`", param.name, param.ty.short(), param.name))
    }
}

/// Whether a value of `t`, a CLR type's, comes only as what a method of its own gives.
pub(crate) fn clr(t: &Type) -> bool {
    matches!(t.label.as_deref(), Some("geometry" | "geography" | "hierarchyid"))
}

impl Shape {
    /// The type that reads a value of this shape, and `v` of that type as the field's value.
    fn tds(&self, v: TokenStream2) -> (TokenStream2, TokenStream2) {
        match self {
            Shape::Leaf { ty, leaf, enumeration } => match leaf {
                Leaf::Codec { ty: codec, .. } => (codec.clone(), quote!(#v.0)),
                Leaf::Document(document) => (document.clone(), quote!(#v.0)),
                Leaf::Json(_) => (quote!(::reylo::__private::tds::TdsJson<#ty>), quote!(#v.0)),
                _ if enumeration.is_some() => (quote!(::reylo::__private::tds::TdsLabel<#ty>), quote!(#v.0)),
                _ => (ty.clone(), v),
            },
            // SQL Server has no arrays and no SET, and a document's lists are read with it.
            Shape::Option(inner) | Shape::Vec(inner) | Shape::Nested(inner) | Shape::Set(inner) => inner.tds(v),
        }
    }

    /// `let` the column at `index` as the value of its field.
    pub(crate) fn tds_read(&self, local: &Ident, index: &Literal) -> TokenStream2 {
        let (inner, read) = match self {
            Shape::Option(inner) => (&**inner, quote!(read_opt)),
            inner => (inner, quote!(read)),
        };
        let (ty, value) = inner.tds(quote!(v));
        let (field, read) = (self.ty(), quote!(places.#read::<#ty>(row, #index)?));
        match (value.to_string() == "v", self) {
            (true, _) => quote!(let #local: #field = #read;),
            (false, Shape::Option(_)) => quote!(let #local: #field = #read.map(|v| #value);),
            (false, _) => quote!(let #local: #field = { let v = #read; #value };),
        }
    }

    /// The value written for the field `v` refers to, a document in what `json` gives.
    pub(crate) fn tds_write(&self, v: TokenStream2, json: &dyn Fn(TokenStream2) -> TokenStream2) -> TokenStream2 {
        if self.enumeration().is_none() && matches!(self.innermost().1, Leaf::Plain | Leaf::Exact) {
            return v;
        }
        self.encode_leaves(v, &|leaf, _, v| match leaf {
            Leaf::Json(_) => json(v),
            Leaf::Codec { ctor, .. } => quote!(#ctor(::core::clone::Clone::clone(#v))),
            _ if self.enumeration().is_some() => quote!(::reylo::__private::tds::TdsLabel(*#v)),
            _ => v,
        })
    }
}

/// What a statement's items on tiberius are made of.
pub(crate) struct Runs<'a> {
    pub columns: &'a [&'a str],
    /// Each column's `let`, and each of the row's fields.
    pub reads: &'a [TokenStream2],
    pub values: &'a [TokenStream2],
    /// A `let` for each value bound, and each argument, in the statement's order.
    pub made: &'a [TokenStream2],
    pub args: &'a [TokenStream2],
    /// The constant that holds the statement as it is sent.
    pub statement: &'a TokenStream2,
    pub cardinality: Option<&'a str>,
    pub expression: bool,
    pub borrows: bool,
    /// Whether it may be more than one write alone.
    pub batch: bool,
}

impl Runs<'_> {
    /// The row's decoder, and `.run()` and `.stream()`.
    pub(crate) fn tokens(&self) -> (Option<TokenStream2>, TokenStream2) {
        let Runs { columns, reads, values, made, args, statement, batch, .. } = self;
        let tds = quote!(::reylo::__private::tds);
        let sent = quote! {
            #(#made)*
            let sent = #tds::Sent { sql: #statement, args: ::std::vec![#(#args),*] };
        };
        let decode = (!columns.is_empty()).then(|| {
            quote! {
                const __REYLO_COLUMNS: &[&str] = &[#(#columns),*];
                #[allow(clippy::useless_conversion, clippy::let_unit_value)]
                fn __reylo_decode(row: &#tds::Row, places: &#tds::Places) -> #tds::Result<Row> {
                    #(#reads)*
                    ::core::result::Result::Ok(Row { #(#values,)* })
                }
            }
        });
        let receiver = if self.expression { quote!(self) } else { quote!(&self) };
        let (out, run) = match self.cardinality {
            _ if columns.is_empty() => (quote!(u64), quote!(#tds::affected(db, sent, #batch).await)),
            Some("one") => (quote!(Row), quote!(#tds::exactly_one(db, sent, __REYLO_COLUMNS, __reylo_decode).await)),
            Some("at_most_one") => (quote!(::core::option::Option<Row>), quote!(#tds::at_most_one(db, sent, __REYLO_COLUMNS, __reylo_decode).await)),
            _ => (quote!(::std::vec::Vec<Row>), quote!(#tds::many(db, sent, __REYLO_COLUMNS, __reylo_decode).await)),
        };
        let many = !columns.is_empty() && !matches!(self.cardinality, Some("one" | "at_most_one"));
        let stream = many.then(|| {
            let receiver = if self.expression { quote!(self) } else { quote!(&'e self) };
            let outlives = self.borrows.then(|| quote!('a: 'e,));
            quote! {
                /// Runs the statement and hands its rows on one at a time, as they arrive.
                #[allow(dead_code)]
                pub fn stream<'e, C>(#receiver, db: &'e mut C) -> ::reylo::__private::BoxStream<'e, #tds::Result<Row>>
                where
                    #outlives
                    C: ::reylo::tiberius::Connection,
                {
                    #sent
                    #tds::stream(db, sent.owned(), __REYLO_COLUMNS, __reylo_decode)
                }
            }
        });
        let methods = quote! {
            /// Runs the statement on a `tiberius::Client`.
            #[allow(dead_code)]
            pub async fn run<C>(#receiver, db: &mut C) -> #tds::Result<#out>
            where
                C: ::reylo::tiberius::Connection,
            {
                #sent
                #run
            }
            #stream
        };
        (decode, methods)
    }
}
