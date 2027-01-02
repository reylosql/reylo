//! ClickHouse's types: the Rust type of each, and the struct of a Tuple whose elements have names and the enum
//! of a Variant, each with its reader and its writer (`reylo::__private::ch`).

use super::*;
use crate::clickhouse::{reads, Reads};
use reylo_engine_core::types::{StructType, UnionType};

/// Whether a value of `t` may hold a Variant's.
fn holds_variant(t: &Type) -> bool {
    match &t.kind {
        Kind::Union(_) => true,
        Kind::Array(a) => holds_variant(&a.element.ty),
        Kind::Struct(s) => s.fields.iter().any(|f| holds_variant(&f.ty)),
        Kind::Tuple(t) => t.elements.iter().any(|e| holds_variant(&e.ty)),
        _ => false,
    }
}

fn plain(ty: TokenStream2) -> Shape {
    Shape::Leaf { ty, leaf: Leaf::Plain, enumeration: None }
}

impl Types {
    /// A ClickHouse type's Rust type, as `reylo::__private::ch` reads and writes one.
    pub(super) fn clickhouse(&mut self, t: &Type, place: &Place, at: Use) -> syn::Result<Shape> {
        let label = place.path.as_str();
        let crates = quote!(::reylo::clickhouse::types);
        // A `String` reads and writes each of them itself.
        if self.text_kind(t).is_some() {
            return Ok(plain(quote!(::std::string::String)));
        }
        Ok(plain(match &t.kind {
            Kind::Boolean(_) => quote!(bool),
            Kind::Integer(i) => match (i.bits, i.unsigned) {
                (Some(256), true) | (Some(256), false) => {
                    // Its serde form is for the crate's own writers alone.
                    self.serialize = false;
                    if i.unsigned { quote!(#crates::UInt256) } else { quote!(#crates::Int256) }
                }
                (Some(bits @ (8 | 16 | 32 | 64 | 128)), unsigned) => {
                    let name = format_ident!("{}{bits}", if unsigned { "u" } else { "i" });
                    quote!(#name)
                }
                _ => return Err(self.unsupported(label, t, "")),
            },
            // A BFloat16 too, whose every value an f32 holds.
            Kind::Float(f) => if f.mantissa_bits <= 23 { quote!(f32) } else { quote!(f64) },
            Kind::Decimal(_) => self.decimal(label)?,
            Kind::Uuid(_) => self.uuid(label)?,
            Kind::String(s) => match (t.label.as_deref(), s.size.as_ref().and_then(|size| size.exact)) {
                (Some("IPv4"), _) => quote!(::std::net::Ipv4Addr),
                (Some("IPv6"), _) => quote!(::std::net::Ipv6Addr),
                (Some("FixedString"), Some(size)) => {
                    // serde has no form for a longer array.
                    self.serialize &= size <= 32;
                    let size = proc_macro2::Literal::u64_unsuffixed(size);
                    quote!([u8; #size])
                }
                _ => quote!(::std::string::String),
            },
            Kind::Enum(e) => {
                let values: Vec<String> = e.texts().map(String::from).collect();
                let reference: EnumRef = self.list_enum(&values, place);
                let ident = &reference.ident;
                return Ok(Shape::Leaf { ty: quote!(#ident), leaf: Leaf::Label, enumeration: Some(reference.clone()) });
            }
            Kind::Literal(e) => return self.clickhouse(&e.ty, place, at),
            Kind::Date(_) => self.date_type(label, quote!(NaiveDate), quote!(Date), quote!(civil::Date), Leaf::Plain)?.0,
            Kind::Instant(_) => {
                let utc = quote!(DateTime<#crates::chrono::Utc>);
                self.date_type(label, utc, quote!(OffsetDateTime), quote!(Timestamp), Leaf::Plain)?.0
            }
            Kind::Array(a) if t.label.as_deref() == Some("Map") => {
                let Kind::Struct(entry) = &a.element.ty.kind else { return Err(self.unsupported(label, t, "")) };
                // A list of its entries, since a Map may hold a key twice.
                let parts = entry.fields.iter().map(|f| self.clickhouse_slot(&f.ty, f.nullable, &place.inside(&f.name), at)).collect::<syn::Result<Vec<_>>>()?;
                quote!(::std::vec::Vec<(#(#parts),*)>)
            }
            Kind::Array(a) => {
                let element = self.clickhouse(&a.element.ty, &place.item(), at)?;
                return Ok(Shape::Vec(Box::new(if a.element.nullable { Shape::Option(Box::new(element)) } else { element })));
            }
            Kind::Tuple(tuple) => {
                let elements = &tuple.elements;
                if elements.is_empty() || elements.len() > 12 {
                    return Err(syn::Error::new(self.span(), format!("{label} is a Tuple of {} elements with no names, and Rust's own tuples end at 12: name them in the statement, as `x::Tuple(a UInt8, b String)`", elements.len())));
                }
                let parts = elements.iter().enumerate().map(|(i, e)| self.clickhouse_slot(&e.ty, e.nullable, &place.inside(&(i + 1).to_string()), at)).collect::<syn::Result<Vec<_>>>()?;
                quote!((#(#parts,)*))
            }
            Kind::Struct(s) => {
                let ident = self.clickhouse_tuple(t, s, place, at)?;
                quote!(#ident)
            }
            Kind::Union(_) if at == Use::Param => return Err(syn::Error::new(self.span(), format!("{label} is a Variant, whose text ClickHouse reads as the first of its types that takes it: declare the parameter as the type it holds"))),
            Kind::Union(u) => {
                let ident = self.clickhouse_variant(u, place, at)?;
                quote!(#ident)
            }
            Kind::Null => return Err(syn::Error::new(self.span(), format!("{label} is NULL alone, which has no Rust type: give it one in the statement, as `null::Nullable(String)`"))),
            _ => return Err(self.unsupported(label, t, "select it as text, as `toString(x)`")),
        }))
    }

    fn clickhouse_slot(&mut self, t: &Type, nullable: bool, place: &Place, at: Use) -> syn::Result<TokenStream2> {
        let ty = self.clickhouse(t, place, at)?.ty();
        Ok(if nullable { quote!(::core::option::Option<#ty>) } else { ty })
    }

    /// A Tuple whose elements have names, as a struct of them.
    fn clickhouse_tuple(&mut self, t: &Type, s: &StructType, place: &Place, at: Use) -> syn::Result<Ident> {
        let key = Self::composite_key(t, s);
        if let Some(made) = self.composites.get(&key) {
            (self.serialize, self.compares) = (self.serialize && made.serialize, self.compares && made.compares);
            return Ok(made.ident.clone());
        }
        let outer = (self.serialize, self.compares);
        (self.serialize, self.compares) = (true, true);
        let mut seen: HashMap<String, &str> = HashMap::new();
        let mut fields = Vec::with_capacity(s.fields.len());
        for f in &s.fields {
            let field = json_key_ident(&f.name).ok_or_else(|| syn::Error::new(self.span(), format!("{place}'s element {:?} is no Rust field name: rename it in the statement, as `x::Tuple(a UInt8)`", f.name)))?;
            if let Some(other) = seen.insert(field.to_string(), &f.name) {
                return Err(syn::Error::new(self.span(), format!("{place}'s elements {other:?} and {:?} are both the Rust field {field}: rename one in the statement, as `x::Tuple(a UInt8, b UInt8)`", f.name)));
            }
            let ty = self.clickhouse_slot(&f.ty, f.nullable, &place.inside(&f.name), at)?;
            fields.push((f.name.clone(), field, ty));
        }
        let ident = self.name_at(place, "Tuple");
        let declared = fields.iter().map(|(key, field, ty)| {
            let rename = self.serialize.then(|| quote!(#[serde(rename = #key)]));
            quote!(#rename pub #field: #ty)
        });
        let derives = self.derives();
        let ch = quote!(::reylo::__private::ch);
        let names: Vec<_> = fields.iter().map(|(name, _, _)| name).collect();
        let idents: Vec<_> = fields.iter().map(|(_, field, _)| field).collect();
        let types: Vec<_> = fields.iter().map(|(_, _, ty)| ty).collect();
        let Reads { lets, arms, helds } = reads(&types, quote!(members));
        // A Variant is no parameter's, and so neither is a Tuple of one.
        let written = (!s.fields.iter().any(|f| holds_variant(&f.ty))).then(|| {
            quote! {
                impl #ch::ChWrite for #ident {
                    fn write(&self, ty: &#ch::Ty, out: &mut #ch::Text) -> ::core::result::Result<(), ::reylo::__private::BoxError> {
                        #ch::write(ty, &[#((#names, &self.#idents)),*], out)
                    }
                }
            }
        });
        self.items.push(quote! {
            #derives
            pub struct #ident { #(#declared,)* }
            impl #ident {
                #[doc(hidden)]
                const __REYLO_FIELDS: &'static [#ch::Field] = &[#((#names, <#types as #ch::ChRead>::takes)),*];
            }
            impl #ch::ChRead for #ident {
                fn takes(ty: &#ch::Ty) -> bool {
                    #ch::takes(ty, Self::__REYLO_FIELDS)
                }
                fn read(ty: &#ch::Ty, input: &mut #ch::Input<'_>) -> ::core::result::Result<Self, #ch::Stop> {
                    #ch::read(ty, input, Self::__REYLO_FIELDS, |members| {
                        #lets
                        while let ::core::option::Option::Some(place) = members.next() {
                            match place { #arms }
                        }
                        ::core::result::Result::Ok(Self { #(#idents: #helds),* })
                    })
                }
            }
            #written
        });
        let (serialize, compares) = (self.serialize, self.compares);
        self.composites.insert(key, Composite { ident: ident.clone(), serialize, compares, fields, wired: false, read: false });
        (self.serialize, self.compares) = (outer.0 && serialize, outer.1 && compares);
        Ok(ident)
    }

    /// A Variant, as an enum of the types it may hold, each named after its type.
    fn clickhouse_variant(&mut self, u: &UnionType, place: &Place, at: Use) -> syn::Result<Ident> {
        let outer = (self.serialize, self.compares);
        (self.serialize, self.compares) = (true, true);
        let mut variants: Vec<Ident> = Vec::new();
        let (mut types, mut labels) = (Vec::new(), Vec::new());
        for member in &u.members {
            // By which the server's own types are told apart, whatever their order.
            labels.push(reylo_engine_core::declared::ty(reylo_engine_core::dialect::Dialect::Clickhouse, member));
            let base = match (member.label.as_deref(), &member.kind) {
                (Some(label), _) => label.to_string(),
                (None, Kind::Array(_)) => "Array".to_string(),
                _ => "Tuple".to_string(),
            };
            let name = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}{n}") }).find(|name| !variants.iter().any(|v| v == name)).expect("a number no variant has");
            types.push(self.clickhouse_slot(member, false, &place.inside(&names::type_name(&name)), at)?);
            variants.push(format_ident!("{name}"));
        }
        let ident = self.name_at(place, "Variant");
        let derives = self.derives();
        let untagged = self.serialize.then(|| quote!(#[serde(untagged)]));
        let ch = quote!(::reylo::__private::ch);
        let at = (0..variants.len()).map(proc_macro2::Literal::usize_unsuffixed);
        self.items.push(quote! {
            #derives
            #untagged
            pub enum #ident { #(#variants(#types),)* }
            impl #ident {
                #[doc(hidden)]
                const __REYLO_MEMBERS: &'static [#ch::Field] = &[#((#labels, <#types as #ch::ChRead>::takes)),*];
            }
            impl #ch::ChRead for #ident {
                const VARIANT: bool = true;
                fn takes(ty: &#ch::Ty) -> bool {
                    #ch::takes_variant(ty, Self::__REYLO_MEMBERS)
                }
                fn read(ty: &#ch::Ty, input: &mut #ch::Input<'_>) -> ::core::result::Result<Self, #ch::Stop> {
                    let (which, ty) = #ch::variant(ty, input, Self::__REYLO_MEMBERS)?;
                    match which {
                        #(#at => <#types as #ch::ChRead>::read(ty, input).map(Self::#variants),)*
                        _ => ::core::result::Result::Err(#ch::other_member()),
                    }
                }
            }
        });
        (self.serialize, self.compares) = (outer.0 && self.serialize, outer.1 && self.compares);
        Ok(ident)
    }

    fn derives(&self) -> TokenStream2 {
        let compares = self.compares.then(|| quote!(#[derive(::core::cmp::PartialEq)]));
        let serialize = self.serialize.then(|| quote!(#[derive(::reylo::serde::Serialize)] #[serde(crate = "::reylo::serde")]));
        quote!(#[derive(::core::fmt::Debug, ::core::clone::Clone)] #compares #serialize)
    }
}
