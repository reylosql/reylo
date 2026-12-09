//! A cidr parameter on the sqlx the queries run on. sqlx declares an `IpNetwork` or an `IpNet` an
//! inet, whatever the parameter is, and the server casts an inet into a cidr by zeroing the bits past
//! its prefix, so `10.0.0.5/8` would be stored as `10.0.0.0/8`. [`PgCidr`] declares the value a cidr,
//! which the server refuses with any of those bits set.

use crate::sqlx::encode::IsNull;
use crate::sqlx::error::BoxDynError;
use crate::sqlx::postgres::types::Oid;
use crate::sqlx::postgres::{PgArgumentBuffer, PgHasArrayType, PgTypeInfo, Postgres};
use crate::sqlx::{Encode, Type};

/// A network address bound as a cidr: the crate's own type, encoded as its sqlx impl encodes it.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct PgCidr<T>(pub T);

impl<T> Type<Postgres> for PgCidr<T> {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_oid(Oid(650))
    }
}

impl<T> PgHasArrayType for PgCidr<T> {
    fn array_type_info() -> PgTypeInfo {
        PgTypeInfo::with_oid(Oid(651))
    }
}

/// The types a cidr parameter takes, so that a field of another type the crate declares for one is
/// a compile error rather than bytes the server can't read.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "a cidr parameter takes an `ipnetwork::IpNetwork` or an `ipnet::IpNet`, not `{Self}`")]
pub trait Network {}

#[cfg(feature = "ipnetwork")]
impl Network for crate::sqlx::types::ipnetwork::IpNetwork {}

#[cfg(feature = "ipnet")]
impl Network for crate::sqlx::types::ipnet::IpNet {}

// An address alone, which sqlx writes with its full prefix, always a cidr.
impl Network for std::net::IpAddr {}

impl<T: Network + ?Sized> Network for &T {}

impl<T: Network> Network for Option<T> {}

impl<'q, T: Encode<'q, Postgres> + Network> Encode<'q, Postgres> for PgCidr<T> {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        self.0.encode_by_ref(buf)
    }

    fn size_hint(&self) -> usize {
        self.0.size_hint()
    }
}
