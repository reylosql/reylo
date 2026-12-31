//! A query's items on tokio-postgres. Reylo reads and writes every value itself there, by the codecs its
//! row values go through on sqlx (`reylo::__private::PgBinary` and `PgWrite`), so what differs is the type
//! each value is named by: a built-in one's id, which every database shares, declares a parameter, and any
//! other is left to the server, which gives it the type the analysis read.

use crate::types::{bare, unquoted, Leaf, Shape, Types};
use proc_macro2::{Ident, Literal, TokenStream as TokenStream2};
use quote::quote;
use reylo_engine_core::types::{Kind, Type};

/// A built-in type's id and its array's, by the name the analysis gives it, which names any other type with
/// its schema.
fn ids(name: &str) -> Option<(u32, u32)> {
    Some(match name {
        "bool" => (16, 1000),
        "bytea" => (17, 1001),
        "char" => (18, 1002),
        "name" => (19, 1003),
        "int8" => (20, 1016),
        "int2" => (21, 1005),
        "int2vector" => (22, 1006),
        "int4" => (23, 1007),
        "regproc" => (24, 1008),
        "text" => (25, 1009),
        "oid" => (26, 1028),
        "tid" => (27, 1010),
        "xid" => (28, 1011),
        "cid" => (29, 1012),
        "oidvector" => (30, 1013),
        "json" => (114, 199),
        "xml" => (142, 143),
        "point" => (600, 1017),
        "lseg" => (601, 1018),
        "path" => (602, 1019),
        "box" => (603, 1020),
        "polygon" => (604, 1027),
        "line" => (628, 629),
        "cidr" => (650, 651),
        "float4" => (700, 1021),
        "float8" => (701, 1022),
        "circle" => (718, 719),
        "macaddr8" => (774, 775),
        "money" => (790, 791),
        "macaddr" => (829, 1040),
        "inet" => (869, 1041),
        "bpchar" => (1042, 1014),
        "varchar" => (1043, 1015),
        "date" => (1082, 1182),
        "time" => (1083, 1183),
        "timestamp" => (1114, 1115),
        "timestamptz" => (1184, 1185),
        "interval" => (1186, 1187),
        "timetz" => (1266, 1270),
        "bit" => (1560, 1561),
        "varbit" => (1562, 1563),
        "numeric" => (1700, 1231),
        "refcursor" => (1790, 2201),
        "regprocedure" => (2202, 2207),
        "regoper" => (2203, 2208),
        "regoperator" => (2204, 2209),
        "regclass" => (2205, 2210),
        "regtype" => (2206, 2211),
        "record" => (2249, 2287),
        "void" => (2278, 0),
        "uuid" => (2950, 2951),
        "txid_snapshot" => (2970, 2949),
        "pg_lsn" => (3220, 3221),
        "tsvector" => (3614, 3643),
        "tsquery" => (3615, 3645),
        "regconfig" => (3734, 3735),
        "regdictionary" => (3769, 3770),
        "jsonb" => (3802, 3807),
        "int4range" => (3904, 3905),
        "numrange" => (3906, 3907),
        "tsrange" => (3908, 3909),
        "tstzrange" => (3910, 3911),
        "daterange" => (3912, 3913),
        "int8range" => (3926, 3927),
        "jsonpath" => (4072, 4073),
        "regnamespace" => (4089, 4090),
        "regrole" => (4096, 4097),
        "regcollation" => (4191, 4192),
        "int4multirange" => (4451, 6150),
        "nummultirange" => (4532, 6151),
        "tsmultirange" => (4533, 6152),
        "tstzmultirange" => (4534, 6153),
        "datemultirange" => (4535, 6155),
        "int8multirange" => (4536, 6157),
        "pg_snapshot" => (5038, 5039),
        "xid8" => (5069, 271),
        "regdatabase" => (8326, 8327),
        _ => return None,
    })
}

/// The name of a type the analysis gives none, a value the statement computes.
fn unnamed(t: &Type) -> Option<&'static str> {
    Some(match &t.kind {
        Kind::Boolean(_) => "bool",
        Kind::Integer(i) => match i.bits {
            Some(16) => "int2",
            Some(32) => "int4",
            Some(64) => "int8",
            _ => return None,
        },
        Kind::String(_) => "text",
        Kind::Bytes(_) => "bytea",
        Kind::Json(_) => "jsonb",
        // A row the statement builds.
        Kind::Struct(_) => "record",
        _ => return None,
    })
}

impl Types {
    /// A type's name in SQL, and whether it is an array of the type of that name.
    fn sql_name(&self, t: &Type) -> Option<(String, bool)> {
        match &t.kind {
            Kind::Array(a) if self.plain_array(t) => self.sql_name(&a.element.ty).map(|(name, _)| (name, true)),
            Kind::Enum(e) | Kind::Literal(e) if t.label.is_none() => self.sql_name(&e.ty),
            _ => t.label.clone().or_else(|| unnamed(t).map(String::from)).map(|name| (name, false)),
        }
    }

    /// `reylo::__private::PgType` of `t`, which a parameter of it is declared and written as: a domain is a
    /// type of its own, which only its database knows.
    pub(crate) fn pg_type(&self, t: &Type) -> syn::Result<TokenStream2> {
        // A structured parameter, which the statement reads as `$1::json`.
        if t.label.is_none() && (matches!(&t.kind, Kind::Struct(_)) || matches!(&t.kind, Kind::Array(a) if matches!(a.element.ty.kind, Kind::Struct(_)) && a.element.ty.label.is_none())) {
            return Ok(quote!(::reylo::__private::PgType::of(114)));
        }
        let (name, array) = self.sql_name(t).ok_or_else(|| self.unnamed(t))?;
        Ok(pg_type(&name, array))
    }

    /// The id of `t`, or 0 for one that isn't built in.
    pub(crate) fn built_in(&self, t: &Type) -> u32 {
        let id = |(name, array): (String, bool)| ids(&name).map(|(own, of)| if array { of } else { own });
        self.sql_name(t).and_then(id).unwrap_or(0)
    }

    /// `reylo::__private::tokio::Column` of the column `name` of `t`: what the row is held to before it is
    /// read. A column arrives as its domain's base type.
    pub(crate) fn tokio_column(&self, name: &str, t: &Type) -> syn::Result<TokenStream2> {
        let based = self.based(t);
        let based = match &based.kind {
            Kind::Array(a) if self.plain_array(&based) => {
                let element = self.based(&a.element.ty).into_owned();
                let mut array = a.clone();
                array.element.ty = element;
                std::borrow::Cow::Owned(Type { kind: Kind::Array(array), ..(*based).clone() })
            }
            _ => based,
        };
        let (sql, array) = self.sql_name(&based).ok_or_else(|| self.unnamed(t))?;
        let ty = pg_type(&sql, array);
        let sql = unquoted(bare(&sql));
        Ok(quote!(::reylo::__private::tokio::Column { name: #name, ty: #ty, sql: #sql, array: #array }))
    }

    fn unnamed(&self, t: &Type) -> syn::Error {
        syn::Error::new(self.span(), format!("a value of {} has no type a query on tokio-postgres names: cast it in the statement to the one it holds", t.short()))
    }

    /// The writer of a JSON parameter of `t`, or of its elements: `jsonb`'s form has a version first.
    pub(crate) fn json_writer(&self, t: &Type) -> TokenStream2 {
        let based = self.based(t);
        match &based.kind {
            Kind::Array(a) if self.plain_array(&based) => self.json_writer(&a.element.ty),
            _ if based.label.as_deref() == Some("json") => quote!(::reylo::__private::PgJson),
            _ => quote!(::reylo::__private::PgJsonb),
        }
    }
}

fn pg_type(name: &str, array: bool) -> TokenStream2 {
    let id = Literal::u32_unsuffixed;
    match ids(name) {
        Some((element, own)) if array => {
            let (own, element) = (id(own), id(element));
            quote!(::reylo::__private::PgType::array(#own, #element))
        }
        Some((own, _)) => {
            let own = id(own);
            quote!(::reylo::__private::PgType::of(#own))
        }
        None => quote!(::reylo::__private::PgType::OTHER),
    }
}

impl Shape {
    /// `let` the column at `index` as the value of its field.
    pub(crate) fn tokio_read(&self, local: &Ident, index: &Literal) -> TokenStream2 {
        let (inner, read) = match self {
            Shape::Option(inner) => (&**inner, quote!(read_opt)),
            inner => (inner, quote!(read)),
        };
        let (ty, value) = inner.pg_binary(quote!(v));
        // A row value's fields are read by the names the row's own type gives them.
        let read = match inner.innermost() {
            (row, Leaf::Composite) => {
                let read = if matches!(self, Shape::Option(_)) { quote!(read_row_opt) } else { quote!(read_row) };
                quote!(places.#read::<#ty>(row, #index, &<#row>::__REYLO_FIELDS)?)
            }
            _ => quote!(places.#read::<#ty>(row, #index)?),
        };
        let field = self.ty();
        match (value.to_string() == "v", self) {
            (true, _) => quote!(let #local: #field = #read;),
            (false, Shape::Option(_)) => quote!(let #local: #field = #read.map(|v| #value);),
            (false, _) => quote!(let #local: #field = { let v = #read; #value };),
        }
    }

    /// The value written for the field `v` refers to: the field itself, or its values each in the codec it
    /// is written by, a document in what `json` gives.
    pub(crate) fn tokio_write(&self, v: TokenStream2, json: &dyn Fn(TokenStream2) -> TokenStream2) -> TokenStream2 {
        if self.written_as_is() {
            return v;
        }
        self.encode_leaves(v, &|leaf, _, v| match leaf {
            Leaf::Via(codec) => {
                let wrapper = codec.wrapper();
                quote!(#wrapper((#v).to_vec()))
            }
            Leaf::Json(_) => json(v),
            Leaf::Codec { ctor, .. } => quote!(#ctor(::core::clone::Clone::clone(#v))),
            Leaf::Structured { .. } => quote!(::reylo::__private::json_text(#v)),
            _ if self.enumeration().is_some() => quote!(::reylo::__private::PgBinaryEnum(*#v)),
            _ => v,
        })
    }

    /// Whether the crate writes the value itself. What counts an array's dimensions writes one of any number.
    fn written_as_is(&self) -> bool {
        self.enumeration().is_none() && !self.nests() && matches!(self.innermost().1, Leaf::Plain | Leaf::Exact | Leaf::Declared(_))
    }
}

/// What a statement's items on tokio-postgres are made of.
pub(crate) struct Runs<'a> {
    /// Each column's name and type.
    pub columns: &'a [TokenStream2],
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
}

impl Runs<'_> {
    /// The row's decoder, and `.run()` and `.stream()`.
    pub(crate) fn tokens(&self) -> (Option<TokenStream2>, TokenStream2) {
        let Runs { columns, reads, values, made, args, statement, .. } = self;
        let sent = quote! {
            #(#made)*
            let sent = ::reylo::__private::tokio::Sent { sql: #statement, columns: __REYLO_COLUMNS, args: ::std::vec![#(#args),*] };
        };
        let decode = (!columns.is_empty()).then(|| {
            quote! {
                #[allow(clippy::useless_conversion, clippy::let_unit_value)]
                fn __reylo_decode(row: &::reylo::__private::tokio::Row, places: &::reylo::__private::tokio::Places) -> ::reylo::__private::tokio::Result<Row> {
                    #(#reads)*
                    ::core::result::Result::Ok(Row { #(#values,)* })
                }
            }
        });
        let decode = quote! {
            const __REYLO_COLUMNS: &[::reylo::__private::tokio::Column] = &[#(#columns),*];
            #decode
        };
        let receiver = if self.expression { quote!(self) } else { quote!(&self) };
        let (out, run) = match self.cardinality {
            _ if columns.is_empty() => (quote!(u64), quote!(::reylo::__private::tokio::affected(db, sent).await)),
            Some("one") => (quote!(Row), quote!(::reylo::__private::tokio::exactly_one(db, sent, __reylo_decode).await)),
            Some("at_most_one") => (quote!(::core::option::Option<Row>), quote!(::reylo::__private::tokio::at_most_one(db, sent, __reylo_decode).await)),
            _ => (quote!(::std::vec::Vec<Row>), quote!(::reylo::__private::tokio::many(db, sent, __reylo_decode).await)),
        };
        let many = !columns.is_empty() && !matches!(self.cardinality, Some("one" | "at_most_one"));
        let stream = many.then(|| {
            let receiver = if self.expression { quote!(self) } else { quote!(&'e self) };
            let outlives = self.borrows.then(|| quote!('a: 'e,));
            quote! {
                /// Runs the statement and hands its rows on one at a time, as they arrive.
                #[allow(dead_code)]
                pub fn stream<'e, C>(#receiver, db: &'e C) -> ::reylo::__private::BoxStream<'e, ::reylo::__private::tokio::Result<Row>>
                where
                    #outlives
                    C: ::reylo::tokio_postgres::Connection,
                {
                    ::reylo::__private::tokio::stream(async move { #sent ::reylo::tokio_postgres::Connection::rows(db, sent).await }, __REYLO_COLUMNS, __reylo_decode)
                }
            }
        });
        let methods = quote! {
            /// Runs the statement on a `tokio_postgres::Client` or `Transaction`.
            #[allow(dead_code)]
            pub async fn run<C>(#receiver, db: &C) -> ::reylo::__private::tokio::Result<#out>
            where
                C: ::reylo::tokio_postgres::Connection,
            {
                #sent
                #run
            }
            #stream
        };
        (Some(decode), methods)
    }
}
