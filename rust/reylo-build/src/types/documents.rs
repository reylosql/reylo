//! JSON a statement builds: the Rust type of each value inside it, which is the type the value has as
//! a column, and what reads the value from the JSON its database writes for it
//! (`reylo::__private::document`).

use super::*;
use reylo_engine_core::schema::postgres_text_in_json;
use reylo_engine_core::types::{DecimalType, Field, FloatType, JsonEncodedType, StructType, TupleType};

/// What reads a value inside a document.
#[derive(Clone)]
pub enum Reader {
    /// The value's text, by this type's `reylo::__private::document::Text`: any value but a list or an object.
    Text(TokenStream2),
    /// Its JSON, by this type's `reylo::__private::document::Read`.
    Json(TokenStream2),
    /// Nothing: any JSON as it stands, null too.
    Any,
}

/// A number's kind, as wide as it is.
enum Number {
    Integer { bits: u32, unsigned: bool },
    Decimal,
    Float { bits: u32 },
}

fn read(ty: TokenStream2, reader: Reader) -> Shape {
    Shape::Leaf { ty, leaf: Leaf::Inside(reader), enumeration: None }
}

impl Shape {
    /// What reads a value of this shape inside a document.
    fn reader(&self) -> TokenStream2 {
        let document = quote!(::reylo::__private::document);
        match self {
            Shape::Leaf { leaf: Leaf::Inside(Reader::Text(text)), .. } => quote!(#document::Scalar<#text>),
            Shape::Leaf { leaf: Leaf::Inside(Reader::Json(json)), .. } => json.clone(),
            Shape::Leaf { .. } => quote!(#document::Any),
            Shape::Option(s) => {
                let inner = s.reader();
                quote!(#document::Maybe<#inner>)
            }
            Shape::Vec(s) => {
                let inner = s.reader();
                quote!(#document::List<#inner>)
            }
            Shape::Nested(s) => {
                let inner = s.reader();
                quote!(#document::List<#document::Nested<#inner>>)
            }
            Shape::Set(_) => unreachable!("a SET inside a document is a value of its text"),
        }
    }

    fn is_any(&self) -> bool {
        matches!(self, Shape::Leaf { leaf: Leaf::Inside(Reader::Any), .. })
    }
}

impl Types {
    /// A column of JSON the statement builds: `sqlx::types::Json` of what it holds, or any JSON.
    pub(super) fn document(&mut self, document: &JsonEncodedType, place: &Place) -> syn::Result<Shape> {
        let inside = self.slot(&document.value.ty, document.value.nullable, place)?;
        if inside.is_any() {
            return Ok(Shape::Leaf { ty: inside.ty(), leaf: Leaf::Json(None), enumeration: None });
        }
        let (ty, reader, db) = (inside.ty(), inside.reader(), self.database());
        // sqlx's `Json` around the value, and on any other driver the value itself.
        let field = if self.on_sqlx() { quote!(::reylo::sqlx::types::Json<#ty>) } else { ty };
        Ok(Shape::Leaf { ty: field, leaf: Leaf::Document(quote!(::reylo::__private::document::Document<#db, #reader>)), enumeration: None })
    }

    fn database(&self) -> TokenStream2 {
        match self.dialect {
            Dialect::Postgres => quote!(::reylo::__private::document::Postgres),
            Dialect::Mysql => quote!(::reylo::__private::document::MySql),
            Dialect::Sqlite => quote!(::reylo::__private::document::Sqlite),
            Dialect::Sqlserver => quote!(::reylo::__private::document::SqlServer),
            Dialect::Clickhouse => unreachable!("ClickHouse's statements build no JSON"),
        }
    }

    /// A value inside a document that may be null, where any JSON may already.
    fn slot(&mut self, t: &Type, nullable: bool, place: &Place) -> syn::Result<Shape> {
        let shape = self.value(t, place, Use::Inside)?;
        Ok(if nullable && !shape.is_any() && !matches!(shape, Shape::Option(_)) { Shape::Option(Box::new(shape)) } else { shape })
    }

    /// The value of type `t`, which no domain names, that stands at `place` in a document.
    pub(super) fn inside(&mut self, t: &Type, place: &Place) -> syn::Result<Shape> {
        let document = quote!(::reylo::__private::document);
        let postgres = self.dialect == Dialect::Postgres;
        match &t.kind {
            // JSON before the statement built its document, by its own schema.
            Kind::Json(j) => {
                let Some((ty, null)) = j.schema.as_ref().map(|schema| self.schema_parts(schema, place)).transpose()?.flatten() else { return self.any(t, place) };
                let shape = read(ty.clone(), Reader::Json(quote!(#document::Typed<#ty>)));
                Ok(if null { Shape::Option(Box::new(shape)) } else { shape })
            }
            Kind::Union(u) if t.label.is_none() => self.one_of(&u.members, t, place),
            Kind::Array(a) if self.plain_array(t) => {
                let element = Box::new(self.slot(&a.element.ty, a.element.nullable, &place.item())?);
                // JSON writes an element that is a whole array as it does a list of the next dimension.
                Ok(if self.nests(t) && !self.of_whole_arrays(t) { Shape::Nested(element) } else { Shape::Vec(element) })
            }
            Kind::Tuple(tuple) => self.tuple(tuple, t, place),
            Kind::Struct(s) if !(postgres && postgres_text_in_json(t)) => self.object(t, s, place),
            Kind::Map(m) if t.label.is_none() => {
                let value = self.slot(&m.value.ty, m.value.nullable, &place.inside("value"))?;
                let (ty, reader) = (value.ty(), value.reader());
                Ok(read(quote!(::std::collections::BTreeMap<::std::string::String, #ty>), Reader::Json(quote!(#document::Keyed<#reader>))))
            }
            Kind::Map(_) if postgres && t.label.as_deref().map(bare) == Some("hstore") => {
                self.serialize = false;
                let pairs = if self.on_tokio() { quote!(::std::collections::HashMap<::std::string::String, ::core::option::Option<::std::string::String>>) } else { quote!(::reylo::sqlx::postgres::types::PgHstore) };
                Ok(read(pairs.clone(), Reader::Json(quote!(#document::Hstore<#pairs>))))
            }
            Kind::Range(r) | Kind::Multirange(r) if postgres => {
                let bound = self.value(&r.subtype, place, Use::Inside)?;
                let Shape::Leaf { ty, leaf: Leaf::Inside(Reader::Text(text)), .. } = bound else { return Err(self.unsupported(&place.path, t, "cast it to text in the statement, as `x::text`")) };
                self.serialize = false;
                let pg = self.pg_types();
                let range = quote!(#pg::PgRange<#ty>);
                Ok(match t.kind {
                    Kind::Range(_) => read(range.clone(), Reader::Text(quote!(#document::Range<#range, #text>))),
                    _ => read(quote!(::std::vec::Vec<#range>), Reader::Text(quote!(#document::Multirange<#range, #text>))),
                })
            }
            _ => self.scalar(t, place),
        }
    }

    /// A value that is neither a list nor an object, as a column of its type is, but where a document
    /// holds another form of it: an object of Postgres's catalog by its name, which is an oid as a
    /// column, and a geometry as GeoJSON.
    fn scalar(&mut self, t: &Type, place: &Place) -> syn::Result<Shape> {
        let document = quote!(::reylo::__private::document);
        let text = || Ok(read(quote!(::std::string::String), Reader::Text(quote!(::std::string::String))));
        match &t.kind {
            Kind::Null | Kind::Never | Kind::Unknown | Kind::Table(_) | Kind::Intersection(_) | Kind::TaggedUnion(_) | Kind::Ref(_) => return self.any(t, place),
            Kind::Opaque | Kind::Geometry(_) if !(self.dialect == Dialect::Postgres && postgres_text_in_json(t)) => return self.any(t, place),
            Kind::Opaque if t.label.as_deref().is_some_and(|name| name.starts_with("reg")) => return text(),
            Kind::String(_) if t.label.as_deref().and_then(sqlite_date_types).is_none() || self.dialect != Dialect::Sqlite => return text(),
            // One value of a Postgres enum type declares no type of its own.
            Kind::Enum(e) | Kind::Literal(e) if e.values.len() < 2 => return self.value(&e.ty, place, Use::Inside),
            _ => {}
        }
        let shape = match (self.value(t, place, Use::Column), &t.kind) {
            // Text a column has no Rust type for is text here.
            (Err(_), Kind::Opaque) => return text(),
            // A SQLite column of no one kind of value, whose JSON says which each value is.
            (Err(_), Kind::Union(_)) => return self.any(t, place),
            (shape, _) => shape?,
        };
        if let Shape::Set(label) = &shape {
            let (ty, label_ty) = (shape.ty(), label.ty());
            let label = if label.enumeration().is_some() { quote!(#document::Labelled<#label_ty>) } else { label_ty };
            return Ok(read(ty, Reader::Text(quote!(#document::Set<#label>))));
        }
        let Shape::Leaf { ty, leaf, enumeration } = shape else { return Err(self.unsupported(&place.path, t, "")) };
        let reader = match leaf {
            _ if enumeration.is_some() => quote!(#document::Labelled<#ty>),
            Leaf::Via(Codec::Vector) => quote!(#document::Vector<#ty>),
            Leaf::Via(Codec::HalfVector) => quote!(#document::HalfVector<#ty>),
            // The codecs whose value has another type's: jiff's, and a geography's bytes.
            Leaf::Plain if self.dialect == Dialect::Sqlite && t.label.as_deref().and_then(sqlite_date_types).is_some() && ty.to_string().ends_with(":: String") => quote!(#document::Stored),
            Leaf::Codec { ty: codec, .. } if is_in_text(&codec) || matches!(t.kind, Kind::Date(_) | Kind::Time(_) | Kind::DateTime(_) | Kind::Instant(_) | Kind::ZonedDateTime(_) | Kind::Duration(_) | Kind::Geometry(_) | Kind::String(_) | Kind::Union(_)) => codec,
            _ => ty.clone(),
        };
        Ok(Shape::Leaf { ty, leaf: Leaf::Inside(Reader::Text(reader)), enumeration })
    }

    /// Any JSON, which rounds a decimal.
    fn any(&self, t: &Type, place: &Place) -> syn::Result<Shape> {
        fn decimal(t: &Type) -> bool {
            matches!(&t.kind, Kind::Decimal(_)) || matches!(&t.kind, Kind::Json(j) if j.schema.as_ref().is_some_and(holds_decimal)) || t.inner().into_iter().any(decimal)
        }
        if decimal(t) {
            return Err(self.rounded(place));
        }
        Ok(read(quote!(::reylo::serde_json::Value), Reader::Any))
    }

    /// A list whose every position has a type of its own is a Rust tuple, and one Rust has no tuple
    /// for a list of what its positions hold.
    fn tuple(&mut self, tuple: &TupleType, t: &Type, place: &Place) -> syn::Result<Shape> {
        let TupleType { elements, optional_elements, rest } = tuple;
        if elements.is_empty() || elements.len() > 12 || !optional_elements.is_empty() || rest.is_some() {
            let all: Vec<_> = elements.iter().chain(optional_elements).chain(rest.as_deref()).collect();
            if all.is_empty() {
                return self.any(t, place);
            }
            let element = self.slot(&Type::union(all.iter().map(|e| e.ty.clone()).collect()), all.iter().any(|e| e.nullable), &place.item())?;
            return Ok(Shape::Vec(Box::new(element)));
        }
        let shapes = elements.iter().enumerate().map(|(i, e)| self.slot(&e.ty, e.nullable, &place.inside(&i.to_string()))).collect::<syn::Result<Vec<_>>>()?;
        let (types, readers): (Vec<_>, Vec<_>) = shapes.iter().map(|s| (s.ty(), s.reader())).unzip();
        Ok(read(quote!((#(#types,)*)), Reader::Json(quote!((#(#readers,)*)))))
    }

    /// An object is a struct of its keys: a composite type's or a table row's is the struct its column
    /// is, where a column can hold every field as a document does, and any other one of its own.
    fn object(&mut self, t: &Type, s: &StructType, place: &Place) -> syn::Result<Shape> {
        let built = |ident: &Ident| read(quote!(#ident), Reader::Json(quote!(::reylo::__private::document::Built<#ident>)));
        let idents: Vec<_> = s.fields.iter().map(|f| json_key_ident(&f.name)).collect::<Option<_>>().unwrap_or_default();
        // An object with a key that is no Rust name, or two that read as one, is JSON; so is an empty one.
        if idents.is_empty() || !s.patterns.is_empty() || s.extra.is_some() || idents.iter().collect::<BTreeSet<_>>().len() < idents.len() {
            return self.any(t, place);
        }
        if t.label.as_deref().is_some_and(|name| name != "record") {
            if let Some(shared) = self.composite(t, s, &idents, place)? {
                return Ok(built(&shared));
            }
        }
        let outer = (self.serialize, self.compares);
        (self.serialize, self.compares) = (true, true);
        let shapes = s.fields.iter().map(|f| self.slot(&f.ty, f.nullable, &place.inside(&f.name))).collect::<syn::Result<Vec<_>>>()?;
        let ident = self.name_at(place, "Object");
        let fields = s.fields.iter().zip(&idents).zip(&shapes).map(|((f, field), shape)| {
            let (key, ty) = (&f.name, shape.ty());
            // A key the object may leave out reads as None, and None leaves it out. One that is null is there.
            let (ty, left_out) = if f.optional { (quote!(::core::option::Option<#ty>), quote!(, skip_serializing_if = "::core::option::Option::is_none")) } else { (ty, quote!()) };
            let attribute = self.serialize.then(|| quote!(#[serde(rename = #key #left_out)]));
            let docs = names::docs(f.comment.as_deref());
            quote!(#docs #attribute pub #field: #ty)
        });
        let serialize = self.serialize.then(|| quote!(#[derive(::reylo::serde::Serialize)] #[serde(crate = "::reylo::serde")]));
        let compares = self.compares.then(|| quote!(#[derive(::core::cmp::PartialEq)]));
        let declared = quote! {
            #[derive(::core::fmt::Debug, ::core::clone::Clone)]
            #compares
            #serialize
            pub struct #ident { #(#fields,)* }
        };
        let read = self.object_impl(&ident, &s.fields, &idents, &shapes);
        self.items.extend([declared, read]);
        (self.serialize, self.compares) = (outer.0 && self.serialize, outer.1 && self.compares);
        Ok(built(&ident))
    }

    /// The struct a column of the composite type or the table's row `t` is, where every field is the
    /// same type inside a document. One that isn't leaves nothing of the attempt in the module.
    fn composite(&mut self, t: &Type, s: &StructType, idents: &[Ident], place: &Place) -> syn::Result<Option<Ident>> {
        // A column's row has every field, where a document's may leave one out, as `json_strip_nulls` does.
        if s.fields.iter().any(|f| f.optional) {
            return Ok(None);
        }
        // Any JSON holds its null itself, where a column's NULL is the row's.
        let mut s = s.clone();
        for f in &mut s.fields {
            f.nullable &= !matches!(&f.ty.kind, Kind::Json(j) if j.schema.is_none());
        }
        let key = Self::composite_key(t, &s);
        if self.apart.contains(&key) {
            return Ok(None);
        }
        let before = self.clone();
        // A type a column can't have, as a multirange, is one a document may hold.
        if self.pg_composite(t, &s, place).is_ok() {
            let shapes = s.fields.iter().map(|f| self.slot(&f.ty, f.nullable, &Place::field(t, &f.name))).collect::<syn::Result<Vec<_>>>()?;
            let composite = self.composites.get_mut(&key).expect("a composite just written");
            if composite.fields.iter().zip(&shapes).all(|((_, _, column), shape)| column.to_string() == shape.ty().to_string()) {
                let ident = composite.ident.clone();
                if !std::mem::replace(&mut composite.read, true) {
                    let read = self.object_impl(&ident, &s.fields, idents, &shapes);
                    self.items.push(read);
                }
                return Ok(Some(ident));
            }
        }
        let mut apart = std::mem::take(&mut self.apart);
        apart.insert(key);
        *self = Types { apart, ..before };
        Ok(None)
    }

    /// Reads an object as the struct `ident`, each field by its key.
    fn object_impl(&self, ident: &Ident, fields: &[Field], idents: &[Ident], shapes: &[Shape]) -> TokenStream2 {
        let db = self.database();
        let locals: Vec<_> = (0..fields.len()).map(|i| format_ident!("__f_{i}")).collect();
        let reads = fields.iter().zip(&locals).zip(shapes).map(|((f, local), shape)| {
            let (key, reader) = (&f.name, shape.reader());
            quote!(#key => #local = ::core::option::Option::Some(json.value::<#db, #reader>(#key)?))
        });
        let held = fields.iter().zip(&locals).zip(idents).map(|((f, local), field)| {
            let key = &f.name;
            if f.optional { quote!(#field: #local) } else { quote!(#field: json.held(#local, #key)?) }
        });
        quote! {
            impl ::reylo::__private::document::Object<#db> for #ident {
                fn read<'de, __Map: ::reylo::serde::de::MapAccess<'de>>(mut json: ::reylo::__private::document::Fields<'_, 'de, __Map>) -> ::core::result::Result<Self, __Map::Error> {
                    #(let mut #locals = ::core::option::Option::None;)*
                    while let ::core::option::Option::Some(key) = json.key()? {
                        match ::core::convert::AsRef::<str>::as_ref(&key) {
                            #(#reads,)*
                            _ => json.skip()?,
                        }
                    }
                    ::core::result::Result::Ok(#ident { #(#held,)* })
                }
            }
        }
    }

    /// A place several types may stand at, as the arms of a `case` give. JSON doesn't say which of them
    /// a value came from, so each key and each item is read as the type that holds every one that may
    /// stand there: the widest number, and the text itself where several types write text. Where no one
    /// type does, the place is any JSON.
    fn one_of(&mut self, members: &[Type], t: &Type, place: &Place) -> syn::Result<Shape> {
        if let Some(lists) = members.iter().map(|m| self.positions(m)).collect::<Option<Vec<_>>>() {
            // Lists of as many positions keep each one's own.
            let width = lists[0].len();
            if members.iter().all(|m| matches!(&m.kind, Kind::Tuple(t) if t.rest.is_none() && t.optional_elements.is_empty())) && lists.iter().all(|l| l.len() == width) {
                let elements = (0..width).map(|i| merged(lists.iter().map(|l| &l[i]))).collect();
                return self.value(&Kind::Tuple(TupleType { elements, optional_elements: vec![], rest: None }).into(), place, Use::Inside);
            }
            let Slot { ty, nullable } = merged(lists.iter().flatten());
            let element = Box::new(self.slot(&ty, nullable, &place.item())?);
            return Ok(if members.iter().all(|m| self.nests(m) && !self.of_whole_arrays(m)) { Shape::Nested(element) } else { Shape::Vec(element) });
        }
        if let Some(objects) = members.iter().map(|m| self.fields(m)).collect::<Option<Vec<_>>>() {
            let mut fields: Vec<Field> = Vec::new();
            for f in objects.iter().flat_map(|s| &s.fields) {
                if fields.iter().any(|known| known.name == f.name) {
                    continue;
                }
                let each: Vec<_> = objects.iter().filter_map(|s| s.fields.iter().find(|other| other.name == f.name)).collect();
                let Slot { ty, nullable } = merged(each.iter().map(|f| Slot::new(f.ty.clone(), f.nullable)).collect::<Vec<_>>().iter());
                fields.push(Field { ty, nullable, optional: each.len() < objects.len() || each.iter().any(|f| f.optional), ..f.clone() });
            }
            return self.value(&Kind::Struct(StructType { fields, patterns: vec![], extra: None }).into(), place, Use::Inside);
        }
        if let Some(numbers) = members.iter().map(|m| self.number(m)).collect::<Option<Vec<_>>>() {
            return self.widest(&numbers, place);
        }
        if members.iter().all(|m| self.is_truth(m.base())) {
            return self.value(&members[0], place, Use::Inside);
        }
        if members.iter().all(|m| self.is_text(m)) {
            let labelled = members.iter().any(|m| m.list().is_some());
            let shapes = if labelled { vec![] } else { members.iter().map(|m| self.value(m, place, Use::Inside)).collect::<syn::Result<Vec<_>>>()? };
            return match shapes.split_first() {
                Some((first, rest)) if rest.iter().all(|s| s.reader().to_string() == first.reader().to_string()) => Ok(first.clone()),
                _ => Ok(read(quote!(::std::string::String), Reader::Text(quote!(::std::string::String)))),
            };
        }
        self.any(t, place)
    }

    /// What a list holds, by position where each has a type of its own.
    fn positions(&self, t: &Type) -> Option<Vec<Slot>> {
        match &t.kind {
            Kind::Array(a) if self.plain_array(t) => Some(vec![(*a.element).clone()]),
            Kind::Tuple(t) => Some(t.elements.iter().chain(&t.optional_elements).chain(t.rest.as_deref()).cloned().collect()),
            _ => None,
        }
    }

    /// The fields of an object whose keys are all known.
    fn fields<'t>(&self, t: &'t Type) -> Option<&'t StructType> {
        match &t.kind {
            Kind::Struct(s) if s.patterns.is_empty() && s.extra.is_none() && !(self.dialect == Dialect::Postgres && postgres_text_in_json(t)) => Some(s),
            _ => None,
        }
    }

    /// The number a value of `t` is in JSON; none where it is text or a truth value there, or may be.
    fn number(&self, t: &Type) -> Option<Number> {
        let t = t.base();
        match (&t.kind, self.dialect) {
            _ if self.is_truth(t) || self.is_text(t) => None,
            (Kind::Integer(_), Dialect::Sqlite) => Some(Number::Integer { bits: 64, unsigned: false }),
            (Kind::Integer(i), _) => Some(Number::Integer { bits: i.bits.unwrap_or(64), unsigned: i.unsigned }),
            (Kind::Float(f), _) => Some(Number::Float { bits: if f.exponent_bits <= 8 { 32 } else { 64 } }),
            (Kind::Decimal(_), _) => Some(Number::Decimal),
            (Kind::Union(_), Dialect::Sqlite) => match affinity(t.label.as_deref()?) {
                Affinity::Integer => Some(Number::Integer { bits: 64, unsigned: false }),
                Affinity::Real => Some(Number::Float { bits: 64 }),
                _ => None,
            },
            _ => None,
        }
    }

    /// The number that holds every one of `numbers`: an integer as wide as the widest, a decimal beside
    /// integers, a float beside floats, and serde_json's Number, an integer or a float as it is written,
    /// where both may stand.
    fn widest(&mut self, numbers: &[Number], place: &Place) -> syn::Result<Shape> {
        let floats: Vec<u32> = numbers.iter().filter_map(|n| if let Number::Float { bits } = n { Some(*bits) } else { None }).collect();
        let integers: Vec<(u32, bool)> = numbers.iter().filter_map(|n| if let Number::Integer { bits, unsigned } = n { Some((*bits, *unsigned)) } else { None }).collect();
        let decimal = floats.len() + integers.len() < numbers.len();
        let number = read(quote!(::reylo::serde_json::Number), Reader::Text(quote!(::reylo::serde_json::Number)));
        let kind = match (floats.is_empty(), integers.is_empty()) {
            (false, _) if decimal => return Err(self.rounded(place)),
            (false, false) => return Ok(number),
            (false, true) => {
                let (exponent_bits, mantissa_bits) = if floats.contains(&64) { (11, 52) } else { (8, 23) };
                Kind::Float(FloatType { exponent_bits, mantissa_bits, ..FloatType::default() })
            }
            (true, _) if decimal => Kind::Decimal(DecimalType::default()),
            _ => {
                let Some(holds) = holding(integers.iter().copied()) else { return Ok(number) };
                Kind::Integer(holds)
            }
        };
        self.value(&kind.into(), place, Use::Inside)
    }

    /// Whether a value of `t` is a truth value as a column.
    fn is_truth(&self, t: &Type) -> bool {
        let name = t.label.as_deref().unwrap_or_default();
        match (&t.kind, self.dialect) {
            (Kind::Boolean(_), _) => true,
            (Kind::Integer(_), Dialect::Mysql) => name == "tinyint(1)",
            (Kind::Union(_), Dialect::Sqlite) => is_bool(name),
            _ => false,
        }
    }

    /// Whether a value of `t` is always text in JSON.
    fn is_text(&self, t: &Type) -> bool {
        let t = t.base();
        match &t.kind {
            Kind::String(_) | Kind::Uuid(_) | Kind::Date(_) | Kind::Time(_) | Kind::DateTime(_) | Kind::Instant(_) | Kind::Duration(_) | Kind::Bytes(_) | Kind::Xml(_) | Kind::Range(_) | Kind::Multirange(_) => true,
            Kind::Array(_) if self.dialect == Dialect::Mysql => t.label.is_some(),
            Kind::Union(_) if self.dialect == Dialect::Sqlite => t.label.as_deref().is_some_and(|name| !is_bool(name) && affinity(name) == Affinity::Text),
            _ => self.dialect == Dialect::Postgres && postgres_text_in_json(t),
        }
    }
}

/// The type of a place any of `slots` may stand at.
fn merged<'s>(slots: impl Iterator<Item = &'s Slot> + Clone) -> Slot {
    let types = slots.clone().filter(|s| !matches!(s.ty.kind, Kind::Null | Kind::Never)).map(|s| s.ty.clone()).collect();
    Slot::new(Type::union(types), slots.clone().any(|s| s.nullable))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Rust type of a built document's value, what reads it, and the items the module gains.
    fn built(dialect: Dialect, options: Options, value: Slot) -> Result<(String, String, String), String> {
        let mut types = Types::new(dialect, options, Span::call_site(), false);
        let shape = types.column(&Type::json_of(value), false, "docs").map_err(|e| e.to_string())?;
        let finished = types.finish(&BTreeSet::new()).map_err(|e| e.to_string())?;
        let short = |t: TokenStream2| {
            let text = finished.named(t).to_string().replace(' ', "");
            ["::reylo::__private::document::", "::reylo::sqlx::postgres::types::", "::reylo::sqlx::types::", "::reylo::", "::std::string::", "::std::vec::", "::core::option::", "::std::collections::"].iter().fold(text, |text, path| text.replace(path, ""))
        };
        let items = finished.items.iter().cloned().map(short).collect();
        Ok((short(shape.ty()), short(shape.decode_ty()), items))
    }

    /// The Rust type and the reader of a value of `t`, inside a document of `dialect`.
    fn value(dialect: Dialect, t: Type) -> Result<(String, String), String> {
        let options = Options { dates: Some(Dates::Chrono), decimals: Some(Decimals::RustDecimal), uuid: true, pgvector: true, ..Options::default() };
        let (ty, read, _) = built(dialect, options, Slot::non_null(t))?;
        let inner = |text: &str, open: &str| text.strip_prefix(open).and_then(|text| text.strip_suffix('>')).map(String::from);
        let reader = ["Document<Postgres,", "Document<MySql,", "Document<Sqlite,"].iter().find_map(|open| inner(&read, open));
        Ok((inner(&ty, "Json<").unwrap_or(ty), reader.unwrap_or_default()))
    }

    fn pair(ty: &str, reader: &str) -> Result<(String, String), String> {
        Ok((ty.into(), reader.into()))
    }

    fn object(fields: &[(&str, Type, bool)]) -> Type {
        Type::structure(fields.iter().map(|(name, ty, nullable)| Field::new(*name, ty.clone(), *nullable)).collect())
    }

    #[test]
    fn a_value_is_read_as_its_columns_type() {
        let point = || object(&[("x", Type::double(), false), ("y", Type::double(), false)]);
        let instant = || Type::new(Kind::Instant(Default::default()));
        for (t, ty, reader) in [
            (Type::integer(16), "i16", "Scalar<i16>"),
            (Type::unsigned(32).named("oid"), "Oid", "Scalar<Oid>"),
            (Type::decimal(Default::default()), "Decimal", "Scalar<Decimal>"),
            (instant(), "chrono::DateTime<chrono::Utc>", "Scalar<chrono::DateTime<chrono::Utc>>"),
            (Type::string().named("public.citext"), "String", "Scalar<String>"),
            (Type::new(Kind::Bytes(Default::default())).named("bytea"), "Vec<u8>", "Scalar<Vec<u8>>"),
            (point().named("point"), "PgPoint", "Scalar<PgPoint>"),
            (Type::opaque("xid8"), "u64", "Scalar<u64>"),
            // An oid as a column, and its name in JSON; a type a column has no Rust type for, an extension's or the user's.
            (Type::opaque("regclass"), "String", "Scalar<String>"),
            (Type::opaque("public.box2d"), "String", "Scalar<String>"),
            (Type::opaque("public.thing"), "String", "Scalar<String>"),
            (Type::array(Slot::nullable(instant())).named("_timestamptz"), "Vec<Option<chrono::DateTime<chrono::Utc>>>", "List<Maybe<Scalar<chrono::DateTime<chrono::Utc>>>>"),
            (Type::array(Slot::non_null(Type::never())), "Vec<serde_json::Value>", "List<Any>"),
            (Type::null(), "serde_json::Value", ""),
        ] {
            assert_eq!(value(Dialect::Postgres, t.clone()), pair(ty, reader), "{t:?}");
        }
        let bits = Type::array(Slot::non_null(Type::boolean())).named("bit");
        assert_eq!(value(Dialect::Mysql, bits), pair("u64", "Scalar<u64>"));
        assert_eq!(value(Dialect::Mysql, Type::integer(8).named("tinyint(1)")), pair("bool", "Scalar<bool>"));
        let set = |label| Type::array(Slot::non_null(label)).named("set");
        assert_eq!(value(Dialect::Mysql, set(Type::string_of(vec!["a".into(), "b".into()]))), pair("Vec<Doc>", "Scalar<Set<Labelled<Doc>>>"));
        // One whose labels the statement or the catalog hides.
        assert_eq!(value(Dialect::Mysql, set(Type::string())), pair("Vec<String>", "Scalar<Set<String>>"));
        // A type of the schema's own that has a built-in's name is a struct of its fields.
        assert_eq!(value(Dialect::Postgres, point().named("public.point")), pair("Point", "Built<Point>"));
    }

    #[test]
    fn a_range_is_read_by_its_bounds() {
        let range = |kind: fn(reylo_engine_core::types::RangeType) -> Kind, of: Type| Type::new(kind(reylo_engine_core::types::RangeType { subtype: Box::new(of) }));
        let day = || Type::new(Kind::Date(Default::default()));
        assert_eq!(value(Dialect::Postgres, range(Kind::Range, day())), pair("PgRange<chrono::NaiveDate>", "Scalar<Range<PgRange<chrono::NaiveDate>,chrono::NaiveDate>>"));
        // sqlx takes no multirange column, and a document holds one as text.
        assert_eq!(value(Dialect::Postgres, range(Kind::Multirange, day())), pair("Vec<PgRange<chrono::NaiveDate>>", "Scalar<Multirange<PgRange<chrono::NaiveDate>,chrono::NaiveDate>>"));
        assert!(value(Dialect::Postgres, range(Kind::Range, object(&[("a", Type::string(), false)]))).unwrap_err().contains("cast it to text"));
    }

    #[test]
    fn an_object_is_a_struct_and_a_list_of_types_a_tuple() {
        let post = object(&[("id", Type::integer(64), false), ("at-utc", Type::new(Kind::Date(Default::default())), true)]);
        let options = Options { dates: Some(Dates::Chrono), ..Options::default() };
        let (ty, read, items) = built(Dialect::Postgres, options.clone(), Slot::nullable(Type::array(Slot::non_null(post)))).unwrap();
        assert_eq!((ty.as_str(), read.as_str()), ("Json<Option<Vec<Doc>>>", "Document<Postgres,Maybe<List<Built<Doc>>>>"));
        assert!(items.contains(r#"pubstructDoc{#[serde(rename="id")]pubid:i64,#[serde(rename="at-utc")]pubat_utc:Option<chrono::NaiveDate>,}"#), "{items}");
        assert!(items.contains(r#""at-utc"=>__f_1=Option::Some(json.value::<Postgres,Maybe<Scalar<chrono::NaiveDate>>>("at-utc")?)"#), "{items}");
        assert!(items.contains(r#"Ok(Doc{id:json.held(__f_0,"id")?,at_utc:json.held(__f_1,"at-utc")?,})"#), "{items}");
        assert!(items.contains("#[derive(::core::cmp::PartialEq)]"), "{items}");
        // One that may be left out is an Option, of an Option where it may be null too.
        let mut fields = vec![Field::new("a", Type::string(), false), Field::new("b", Type::string(), true)];
        fields.iter_mut().for_each(|f| f.optional = true);
        fields[0].comment = Some("As the database has it.".into());
        let (_, _, items) = built(Dialect::Mysql, options.clone(), Slot::non_null(Type::structure(fields))).unwrap();
        assert!(items.contains(r#"skip_serializing_if="Option::is_none")]puba:Option<String>"#) && items.contains(r#"skip_serializing_if="Option::is_none")]pubb:Option<Option<String>>"#), "{items}");
        assert!(items.contains("Ok(Docs{a:__f_0,b:__f_1,})"), "{items}");
        assert!(items.contains("#[doc=\"Asthedatabasehasit.\"]#[serde(rename=\"a\""), "{items}");
        let tuple = |n: u32| Type::new(Kind::Tuple(TupleType { elements: (0..n).map(|i| Slot::new(Type::integer(32), i == 1)).collect(), optional_elements: vec![], rest: None }));
        assert_eq!(value(Dialect::Sqlite, tuple(2)), pair("(i64,Option<i64>,)", "(Scalar<i64>,Maybe<Scalar<i64>>,)"));
        assert_eq!(value(Dialect::Postgres, tuple(13)), pair("Vec<Option<i32>>", "List<Maybe<Scalar<i32>>>"));
        let map = Type::new(Kind::Map(reylo_engine_core::types::MapType { key: Box::new(Slot::non_null(Type::string())), value: Box::new(Slot::non_null(Type::decimal(Default::default()))), size: None }));
        assert_eq!(value(Dialect::Mysql, map), pair("BTreeMap<String,Decimal>", "Keyed<Scalar<Decimal>>"));
        // A key that is no Rust name leaves the object any JSON, which holds no decimal.
        assert_eq!(value(Dialect::Postgres, object(&[("--", Type::string(), false)])), pair("serde_json::Value", ""));
        assert!(value(Dialect::Postgres, object(&[("--", Type::decimal(Default::default()), false)])).unwrap_err().contains("docs holds a decimal inside JSON"));
    }

    #[test]
    fn a_composite_is_the_struct_its_column_is() {
        let address = |t: Type| object(&[("street", Type::string(), false), ("place", t, false)]).named("public.address");
        let mut types = Types::new(Dialect::Postgres, Options::default(), Span::call_site(), false);
        let column = types.column(&address(Type::integer(32)), false, "home").unwrap();
        for label in ["doc", "docs"] {
            let document = types.column(&Type::json_of(Slot::non_null(address(Type::integer(32)))), false, label).unwrap();
            let ty = column.ty();
            assert_eq!(document.ty().to_string(), quote!(::reylo::sqlx::types::Json<#ty>).to_string());
        }
        let readers = types.items.iter().filter(|i| i.to_string().contains("document :: Object")).count();
        assert_eq!(readers, 1);
        // Where JSON holds a field another way than a column does, the document's struct is its own.
        let named = types.column(&Type::json_of(Slot::non_null(address(Type::opaque("regclass")))), false, "other").unwrap();
        assert_ne!(named.ty().to_string(), document_of(&column).to_string());
        fn document_of(shape: &Shape) -> TokenStream2 {
            let ty = shape.ty();
            quote!(::reylo::sqlx::types::Json<#ty>)
        }
    }

    #[test]
    fn rows_of_two_tables_name_their_columns_types_apart() {
        let options = Options::default();
        let schema = serde_json::json!({ "type": "object", "properties": { "theme": { "type": "string" } }, "required": ["theme"], "additionalProperties": false });
        let json = |schema| Type::new(Kind::Json(reylo_engine_core::types::JsonType { schema }));
        let listed = |values: &[&str]| Type::string_of(values.iter().map(|v| v.to_string()).collect());
        let row = |table: &str, values: &[&str], more: &[(&str, Type, bool)]| object(&[&[("status", listed(values), false), ("meta", json(None), true)], more].concat()).named(table);
        // The same row twice, one of them of a left join, and another table's with columns of the same names.
        let (users, posts) = (row("public.users", &["new", "gone"], &[]), row("public.posts", &["draft", "live"], &[]));
        let document = object(&[("a", users.clone(), false), ("b", users, true), ("c", posts, false)]);
        let (_, _, items) = built(Dialect::Postgres, options, Slot::non_null(document)).unwrap();
        for item in ["pubenumUsersStatus{", "pubenumPostsStatus{", "pubmeta:serde_json::Value", "puba:Users,", "pubb:Option<Users>,", "pubc:Posts,"] {
            assert!(items.contains(item), "{item}: {items}");
        }
        // Tables of one name in two schemas, whose types number the names they share.
        let (first, second) = (row("s1.things", &["new", "gone"], &[]), row("s2.things", &["draft", "live"], &[]));
        let (_, _, items) = built(Dialect::Postgres, options, Slot::non_null(object(&[("a", first, false), ("b", second, false)]))).unwrap();
        assert!(items.contains("pubenumThingsStatusValues{") && items.contains("pubenumThingsStatusValues2{"), "{items}");
        // One whose nulls are stripped is no column's row, whose fields are all there.
        let mut stripped = row("public.users", &["new", "gone"], &[]);
        if let Kind::Struct(s) = &mut stripped.kind {
            s.fields[1].optional = true;
        }
        let (ty, _, items) = built(Dialect::Postgres, options, Slot::non_null(stripped)).unwrap();
        assert!(ty == "Json<Docs>" && items.contains("pubmeta:Option<serde_json::Value>") && !items.contains("PgBinary"), "{ty}: {items}");
        // A checked JSON column is the value alone inside a document, so its row is a struct of the document's own.
        let prefs = [("prefs", json(Some(schema.clone())), true)];
        let (users, posts) = (row("public.users", &["new", "gone"], &prefs), row("public.posts", &["draft", "live"], &prefs));
        let document = object(&[("a", users.clone(), false), ("b", users.clone(), true), ("c", posts, false)]);
        let (_, _, items) = built(Dialect::Postgres, options, Slot::non_null(document)).unwrap();
        for item in ["pubprefs:Option<DocsAPrefs>", "pubprefs:Option<DocsBPrefs>", "pubprefs:Option<DocsCPrefs>"] {
            assert!(items.contains(item), "{item}: {items}");
        }
        assert!(!items.contains("PgBinary"), "{items}");
        // As two columns, a row that differs in what may be null alone is two structs of one object.
        let mut left = users.clone();
        if let Kind::Struct(s) = &mut left.kind {
            s.fields[0].nullable = true;
        }
        let mut types = Types::new(Dialect::Postgres, options, Span::call_site(), false);
        types.column(&users, false, "a").unwrap();
        types.column(&left, true, "b").unwrap();
        types.finish(&BTreeSet::new()).unwrap();
        // An object named as the reader's own parameters might be.
        let mut types = Types::new(Dialect::Sqlite, options, Span::call_site(), false);
        types.column(&Type::json_of(Slot::non_null(object(&[("x", Type::integer(64), false)]))), false, "a").unwrap();
        let items = types.finish(&BTreeSet::new()).unwrap().items.iter().map(|i| i.to_string().replace(' ', "")).collect::<String>();
        assert!(items.contains("Objectfor") || items.contains("forA{"), "{items}");
        assert!(!items.contains("<A:") && !items.contains("A:::"), "{items}");
    }

    #[test]
    fn a_place_of_several_types_is_read_as_the_one_that_holds_them() {
        let of = |types: Vec<Type>| Type::new(Kind::Union(reylo_engine_core::types::UnionType { members: types }));
        let either = |dialect, types: Vec<Type>| value(dialect, of(types));
        let (int4, int8, uint8) = (|| Type::integer(32), || Type::integer(64), || Type::unsigned(64));
        assert_eq!(either(Dialect::Postgres, vec![int4(), int8()]), pair("i64", "Scalar<i64>"));
        assert_eq!(either(Dialect::Mysql, vec![int4(), Type::unsigned(32)]), pair("i64", "Scalar<i64>"));
        assert_eq!(either(Dialect::Mysql, vec![int4(), uint8()]), pair("serde_json::Number", "Scalar<serde_json::Number>"));
        assert_eq!(either(Dialect::Sqlite, vec![int8(), Type::double()]), pair("serde_json::Number", "Scalar<serde_json::Number>"));
        assert_eq!(either(Dialect::Postgres, vec![int4(), Type::decimal(Default::default())]), pair("Decimal", "Scalar<Decimal>"));
        assert!(either(Dialect::Postgres, vec![Type::double(), Type::decimal(Default::default())]).unwrap_err().contains("holds a decimal inside JSON"));
        // Text of one type is that type's, and of several the text itself.
        let day = |infinity: bool| Type::new(Kind::Date(reylo_engine_core::types::DateType { infinity, ..Default::default() }));
        assert_eq!(either(Dialect::Postgres, vec![day(true), day(false)]), pair("chrono::NaiveDate", "Scalar<chrono::NaiveDate>"));
        assert_eq!(either(Dialect::Postgres, vec![Type::string(), day(false)]), pair("String", "Scalar<String>"));
        assert_eq!(either(Dialect::Postgres, vec![Type::string(), int4()]), pair("serde_json::Value", ""));
        // Beside JSON of no known type, which keeps an integer's digits and rounds a decimal's.
        let json = || Type::new(Kind::Json(Default::default()));
        assert_eq!(either(Dialect::Postgres, vec![int8(), json()]), pair("serde_json::Value", ""));
        assert!(either(Dialect::Postgres, vec![Type::decimal(Default::default()), json()]).unwrap_err().contains("holds a decimal inside JSON"));
        // An INTEGER column may hold a REAL, which its own type refuses; a NUMERIC one has no type of its own.
        let declared = |name: &str| Type::union(vec![int8(), Type::double(), Type::string()]).named(name);
        assert_eq!(value(Dialect::Sqlite, declared("INTEGER")), pair("i64", "Scalar<i64>"));
        assert_eq!(value(Dialect::Sqlite, declared("BOOLEAN")), pair("bool", "Scalar<bool>"));
        assert_eq!(value(Dialect::Sqlite, declared("DECIMAL(10,2)")), pair("serde_json::Value", ""));
        // Objects are one struct of every key, a key one of them lacks being left out, and lists one list, each place by the same rule.
        let comment = object(&[("kind", Type::string(), false), ("n", int4(), false), ("body", Type::string(), true)]);
        let follow = object(&[("kind", Type::string(), false), ("n", int8(), false)]);
        let list = |t: Type| Type::array(Slot::non_null(t));
        let (ty, _, items) = built(Dialect::Postgres, Options::default(), Slot::non_null(of(vec![list(comment), list(follow)]))).unwrap();
        assert_eq!(ty, "Json<Vec<Doc>>");
        for field in ["pubkind:String,", "pubn:i64,", "pubbody:Option<Option<String>>,"] {
            assert!(items.contains(field), "{field}: {items}");
        }
    }
}
