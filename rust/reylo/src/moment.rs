//! A date or a time from the parts of its text, in each crate's types: what a SQLite column declared a
//! date and a value inside a JSON document are read by. The text is read into [`Parts`] by the form its
//! database writes, and [`Moment`] makes the crate's value of them, or none where it holds no such value.

/// The parts of a date's or a time's text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Parts {
    /// The year, with 0 the one before 1, the month and the day.
    pub(crate) date: Option<(i32, u8, u8)>,
    /// The hour, minute, second and nanosecond.
    pub(crate) clock: Option<(u8, u8, u8, u32)>,
    /// The seconds its zone is east of UTC.
    pub(crate) east: Option<i32>,
}

/// A crate's date or time, made of exactly the parts it has.
pub(crate) trait Moment: Sized {
    fn of(parts: Parts) -> Option<Self>;
}

/// The number `text` writes in `width` digits.
pub(crate) fn number(text: &str, width: usize) -> Option<u32> {
    let digits = text.len() == width && text.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| text.parse().ok())?
}

/// A date's or a time's text as Postgres, MySQL and SQL Server write one: `2026-10-20`, `10:00:00.123456`, both with a
/// space or a `T` between, a year of more digits, ` BC` after one before the year 1, and an offset of
/// hours, minutes and seconds.
#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlserver"))]
pub(crate) fn iso(text: &str) -> Option<Parts> {
    let (text, bc) = text.strip_suffix(" BC").map_or((text, false), |text| (text, true));
    let (date, clock) = match text.split_once([' ', 'T']) {
        Some((date, clock)) => (Some(date), Some(clock)),
        // A time's offset may have a `-` too, after its `:`.
        None if text.find(['-', ':']).is_some_and(|at| text.as_bytes()[at] == b'-') => (Some(text), None),
        None => (None, Some(text)),
    };
    let mut parts = Parts::default();
    if let Some(date) = date {
        let mut fields = date.splitn(3, '-');
        let year = fields.next()?;
        let (year, month, day) = (number(year, year.len().clamp(4, 7))? as i32, number(fields.next()?, 2)?, number(fields.next()?, 2)?);
        parts.date = Some((if bc { 1 - year } else { year }, month as u8, day as u8));
    } else if bc {
        return None;
    }
    if let Some(clock) = clock {
        let (clock, offset) = clock.find(['+', '-']).map_or((clock, None), |at| (&clock[..at], Some(&clock[at..])));
        let (whole, fraction) = clock.split_once('.').map_or((clock, "0"), |(whole, fraction)| (whole, fraction));
        let nanos = number(fraction, fraction.len().clamp(1, 9))? * 10_u32.pow(9 - fraction.len() as u32);
        let mut fields = whole.splitn(3, ':');
        let (hour, minute, second) = (number(fields.next()?, 2)?, number(fields.next()?, 2)?, number(fields.next()?, 2)?);
        parts.clock = Some((hour as u8, minute as u8, second as u8, nanos));
        if let Some(offset) = offset {
            let mut fields = offset[1..].splitn(3, ':');
            let hours = fields.next()?;
            let mut seconds = number(hours, hours.len().clamp(2, 3))? * 3600;
            for unit in [60, 1] {
                seconds += fields.next().map_or(Some(0), |field| number(field, 2))? * unit;
            }
            parts.east = Some(if offset.starts_with('-') { -(seconds as i32) } else { seconds as i32 });
        }
    }
    Some(parts)
}

#[cfg(feature = "chrono")]
mod chrono {
    use super::{Moment, Parts};
    use ::chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Utc};

    impl Moment for NaiveDate {
        fn of(parts: Parts) -> Option<Self> {
            let Parts { date: Some((year, month, day)), clock: None, east: None } = parts else { return None };
            NaiveDate::from_ymd_opt(year, month.into(), day.into())
        }
    }

    impl Moment for NaiveTime {
        fn of(parts: Parts) -> Option<Self> {
            let Parts { date: None, clock: Some((hour, minute, second, nanos)), east: None } = parts else { return None };
            NaiveTime::from_hms_nano_opt(hour.into(), minute.into(), second.into(), nanos)
        }
    }

    impl Moment for NaiveDateTime {
        fn of(Parts { date, clock, east }: Parts) -> Option<Self> {
            Some(NaiveDate::of(Parts { date, ..Parts::default() })?.and_time(NaiveTime::of(Parts { clock, east, ..Parts::default() })?))
        }
    }

    impl Moment for DateTime<Utc> {
        fn of(parts: Parts) -> Option<Self> {
            let local = NaiveDateTime::of(Parts { east: None, ..parts })?;
            Some(local.checked_sub_signed(TimeDelta::seconds(parts.east?.into()))?.and_utc())
        }
    }

    #[cfg(feature = "postgres")]
    macro_rules! with_offset {
        ($ty:ty) => {
            impl Moment for $ty {
                fn of(parts: Parts) -> Option<Self> {
                    Some(Self { time: NaiveTime::of(Parts { east: None, ..parts })?, offset: ::chrono::FixedOffset::east_opt(parts.east?)? })
                }
            }
        };
    }
    #[cfg(feature = "postgres")]
    with_offset!(crate::pg_types::PgTimeTz<NaiveTime, ::chrono::FixedOffset>);
    #[cfg(all(feature = "postgres", feature = "_sqlx"))]
    with_offset!(crate::sqlx::postgres::types::PgTimeTz<NaiveTime, ::chrono::FixedOffset>);
}

#[cfg(feature = "_time")]
mod time {
    use super::{Moment, Parts};
    use ::time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime, Time};

    impl Moment for Date {
        fn of(parts: Parts) -> Option<Self> {
            let Parts { date: Some((year, month, day)), clock: None, east: None } = parts else { return None };
            Date::from_calendar_date(year, Month::try_from(month).ok()?, day).ok()
        }
    }

    impl Moment for Time {
        fn of(parts: Parts) -> Option<Self> {
            let Parts { date: None, clock: Some((hour, minute, second, nanos)), east: None } = parts else { return None };
            Time::from_hms_nano(hour, minute, second, nanos).ok()
        }
    }

    impl Moment for PrimitiveDateTime {
        fn of(Parts { date, clock, east }: Parts) -> Option<Self> {
            Some(PrimitiveDateTime::new(Date::of(Parts { date, ..Parts::default() })?, Time::of(Parts { clock, east, ..Parts::default() })?))
        }
    }

    impl Moment for OffsetDateTime {
        fn of(parts: Parts) -> Option<Self> {
            let local = PrimitiveDateTime::of(Parts { east: None, ..parts })?;
            Some(local.checked_sub(Duration::seconds(parts.east?.into()))?.assume_utc())
        }
    }

    #[cfg(feature = "postgres")]
    macro_rules! with_offset {
        ($ty:ty) => {
            impl Moment for $ty {
                fn of(parts: Parts) -> Option<Self> {
                    Some(Self { time: Time::of(Parts { east: None, ..parts })?, offset: ::time::UtcOffset::from_whole_seconds(parts.east?).ok()? })
                }
            }
        };
    }
    #[cfg(feature = "postgres")]
    with_offset!(crate::pg_types::PgTimeTz<Time, ::time::UtcOffset>);
    #[cfg(all(feature = "postgres", feature = "_sqlx"))]
    with_offset!(crate::sqlx::postgres::types::PgTimeTz<Time, ::time::UtcOffset>);
}

#[cfg(all(test, any(feature = "postgres", feature = "mysql")))]
mod tests {
    use super::{iso, Parts};

    #[test]
    fn each_form_postgres_and_mysql_write_is_its_parts() {
        let date = |date| Parts { date: Some(date), ..Parts::default() };
        let read = |text| iso(text).unwrap_or_else(|| panic!("{text}"));
        assert_eq!(read("2026-10-20"), date((2026, 10, 20)));
        assert_eq!(read("0044-03-15 BC"), date((-43, 3, 15)));
        assert_eq!(read("5874897-12-31"), date((5_874_897, 12, 31)));
        assert_eq!(read("23:59:59.999999"), Parts { clock: Some((23, 59, 59, 999_999_000)), ..Parts::default() });
        assert_eq!(read("10:00:00.5-03:30"), Parts { clock: Some((10, 0, 0, 500_000_000)), east: Some(-12_600), ..Parts::default() });
        assert_eq!(read("2026-10-20T10:00:00+02:00"), Parts { clock: Some((10, 0, 0, 0)), east: Some(7200), ..date((2026, 10, 20)) });
        assert_eq!(read("2026-10-20 10:00:00+02"), read("2026-10-20T10:00:00+02:00"));
        assert_eq!(read("1879-12-31T16:07:02-07:52:58"), Parts { clock: Some((16, 7, 2, 0)), east: Some(-28_378), ..date((1879, 12, 31)) });
        assert_eq!(read("0044-03-15T12:00:00+168:59 BC").east, Some(608_340));
        assert_eq!(read("2026-10-20 10:00:00.123456"), Parts { clock: Some((10, 0, 0, 123_456_000)), ..date((2026, 10, 20)) });
        for text in ["", "infinity", "-infinity", "20/10/2026", "2026-10", "26-10-20", "2026-10-20T", "10:00", "10:00:00 BC", "99999999-01-01", "10:00:00.1234567890", "2026-10-20T10:00:00Zulu", "é"] {
            assert_eq!(iso(text), None, "{text}");
        }
    }
}
