//! The limits a database's type is written with, stated on its type descriptor: a decimal's precision
//! and scale, and the digits a time keeps after its seconds. A column's, a structured parameter's
//! member's and a cast's are each said through these.
use crate::types::{DateTimeType, DurationType, InstantType, Kind, TimeType, Type, ZonedDateTimeType};

/// The smallest step of a time with `digits` digits after its seconds, in lowest terms: `"1/1000"`
/// for 3, `"1"` for none.
pub fn tick(digits: u32) -> String {
    match digits {
        0 => "1".into(),
        d => format!("1/{}", 10u64.pow(d.min(9))),
    }
}

/// A time's text with its fraction cut to `digits`: `2038-01-19T03:14:07.999999Z` is `…07.999Z` at 3
/// and `…07Z` at 0.
fn cut(text: String, digits: u32) -> String {
    let Some((whole, fraction)) = text.split_once('.') else { return text };
    let zone = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
    let kept = &fraction[..(digits as usize).min(fraction.len() - zone.len())];
    if kept.is_empty() { format!("{whole}{zone}") } else { format!("{whole}.{kept}{zone}") }
}

impl Type {
    /// A date with a time, a time of day or a duration that keeps `digits` digits after its seconds: its
    /// tick, and its latest moment cut to them. Any other type is as it was.
    pub fn with_digits(mut self, digits: u32) -> Type {
        let (at, bounds) = match &mut self.kind {
            Kind::Time(t) => (&mut t.tick, Some(&mut t.bounds)),
            Kind::DateTime(t) => (&mut t.tick, Some(&mut t.bounds)),
            Kind::Instant(t) => (&mut t.tick, Some(&mut t.bounds)),
            Kind::ZonedDateTime(t) => (&mut t.tick, Some(&mut t.bounds)),
            Kind::Duration(t) => (&mut t.tick, None),
            _ => return self,
        };
        *at = Some(tick(digits));
        if let Some(bounds) = bounds {
            bounds.max = bounds.max.take().map(|max| cut(max, digits));
        }
        self
    }

    /// The digits after its seconds a date with a time, a time of day or a duration keeps: 3 of SQL
    /// Server's `datetime`, each 300th of a second to the millisecond, and none of its `smalldatetime`.
    pub fn second_digits(&self) -> Option<u32> {
        let tick = match &self.kind {
            Kind::Time(TimeType { tick, .. }) | Kind::DateTime(DateTimeType { tick, .. }) | Kind::Instant(InstantType { tick, .. }) | Kind::ZonedDateTime(ZonedDateTimeType { tick, .. }) | Kind::Duration(DurationType { tick, .. }) => tick.as_deref()?,
            _ => return None,
        };
        match tick.strip_prefix("1/") {
            Some("300") => Some(3),
            Some(steps) => steps.strip_prefix('1').filter(|zeros| zeros.bytes().all(|b| b == b'0')).map(|zeros| zeros.len() as u32),
            None => Some(0),
        }
    }

    /// A decimal of `precision` digits, `scale` of them after the point. Any other type is as it was.
    pub fn with_scale(mut self, precision: u32, scale: i32) -> Type {
        if let Kind::Decimal(d) = &mut self.kind {
            (d.precision, d.min_scale, d.max_scale) = (Some(precision), Some(scale), Some(scale));
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Bounds, MICROSECOND};

    #[test]
    fn a_time_keeps_the_digits_it_is_held_to() {
        let at = |digits: u32| {
            let instant = InstantType { tick: Some(MICROSECOND.into()), bounds: Bounds::between("1970-01-01T00:00:01Z", "2038-01-19T03:14:07.999999Z"), infinity: false };
            let ty = Type::new(Kind::Instant(instant)).with_digits(digits);
            let Kind::Instant(held) = &ty.kind else { panic!() };
            (held.tick.clone().unwrap(), held.bounds.max.clone().unwrap(), ty.second_digits())
        };
        assert_eq!(at(3), ("1/1000".into(), "2038-01-19T03:14:07.999Z".into(), Some(3)));
        assert_eq!(at(0), ("1".into(), "2038-01-19T03:14:07Z".into(), Some(0)));
        let stepping = |tick: &str| Type::new(Kind::DateTime(DateTimeType { tick: Some(tick.into()), ..DateTimeType::default() })).second_digits();
        assert_eq!((stepping("1/300"), stepping("60"), stepping("1/7")), (Some(3), Some(0), None));
        assert_eq!(Type::string().with_digits(3).second_digits(), None);
    }
}
