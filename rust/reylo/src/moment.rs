//! A date or a time from the parts of its text, in each crate's types: what a SQLite column declared a
//! date and a value inside a JSON document are read by. The text is read into [`Parts`] by the form its
//! database writes, and [`Moment`] makes the crate's value of them, or none where it holds no such value.
//! A field that is the text itself (`crate::text`) is written from them.

use std::fmt::Write as _;

/// The parts of a date's or a time's text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Parts {
    /// The year, with 0 the one before 1, the month and the day.
    pub date: Option<(i32, u8, u8)>,
    /// The hour, minute, second and nanosecond.
    pub clock: Option<(u8, u8, u8, u32)>,
    /// The seconds its zone is east of UTC.
    pub east: Option<i32>,
}

/// Days from 0001-01-01 to a date, in the calendar every database counts by, before its first year too.
pub(crate) fn days((year, month, day): (i32, u8, u8)) -> i64 {
    let (y, m) = (i64::from(year) - i64::from(month < 3), i64::from(month));
    let of_year = (153 * ((m + 9) % 12) + 2) / 5 + i64::from(day) - 1;
    y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + of_year - 306
}

/// The date `days` from 0001-01-01.
pub(crate) fn date_of(days: i64) -> (i32, u8, u8) {
    let days = days + 306;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    ((year + era * 400 + i64::from(month < 3)) as i32, month as u8, (of_year - (153 * shifted + 2) / 5 + 1) as u8)
}

/// The microseconds of a day.
pub(crate) const DAY: i64 = 86_400_000_000;

/// The time of day `micros` from midnight, up to 24:00:00 itself.
pub(crate) fn clock_of(micros: i64) -> (u8, u8, u8, u32) {
    ((micros / 3_600_000_000) as u8, (micros / 60_000_000 % 60) as u8, (micros / 1_000_000 % 60) as u8, (micros % 1_000_000) as u32 * 1000)
}

/// How many digits a fraction of a second has: no more than it needs.
pub(crate) const AS_NEEDED: u8 = u8::MAX;

/// `.5`, a fraction of a second after its point, of so many digits, or of as many as it needs.
pub(crate) fn fraction(nanos: u32, digits: u8) -> String {
    let all = format!(".{nanos:09}");
    let kept = if digits == AS_NEEDED { all.trim_end_matches('0') } else { &all[..=usize::from(digits.min(9))] };
    if kept == "." { String::new() } else { kept.to_owned() }
}

impl Parts {
    /// Whether they are a date and a time of day there are. A time of day alone may be 24:00:00, and where `zeros`, as
    /// in MySQL, a date's month or day may be none.
    pub(crate) fn exist(&self, zeros: bool) -> bool {
        let date = self.date.is_none_or(|(year, month, day)| {
            let first = u8::from(!zeros);
            let last = if (1..=12).contains(&month) { days(if month == 12 { (year + 1, 1, 1) } else { (year, month + 1, 1) }) - days((year, month, 1)) } else { 31 };
            (first..=12).contains(&month) && (i64::from(first)..=last).contains(&day.into())
        });
        let clock = self.clock.is_none_or(|clock| matches!(clock, (0..=23, 0..=59, 0..=59, 0..=999_999_999)) || self.date.is_none() && clock == (24, 0, 0, 0));
        date && clock && self.east.is_none_or(|east| east.abs() < 86_400)
    }

    /// Microseconds from midnight, of a date alone none.
    pub(crate) fn micros(&self) -> i64 {
        let (hour, minute, second, nanos) = self.clock.unwrap_or_default();
        (i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)) * 1_000_000 + i64::from(nanos / 1000)
    }

    /// The same instant in UTC, to the microsecond where its zone has moved it.
    pub(crate) fn utc(self) -> Parts {
        let (Some(date), Some(clock), Some(east @ (..=-1 | 1..))) = (self.date, self.clock, self.east) else { return self };
        let seconds = days(date) * 86_400 + self.micros().div_euclid(1_000_000) - i64::from(east);
        let (hour, minute, second, _) = clock_of(seconds.rem_euclid(86_400) * 1_000_000);
        Parts { date: Some(date_of(seconds.div_euclid(86_400))), clock: Some((hour, minute, second, clock.3)), east: Some(0) }
    }

    /// Their text in ISO 8601: `2026-10-20T10:00:00.5+02:00`, its fraction of `digits` digits ([`fraction`]), and a year
    /// outside 0 to 9999 with its sign and six digits. An instant in UTC ends with `z`, as `Z`.
    pub(crate) fn iso(&self, z: &str, digits: u8) -> String {
        let mut out = String::with_capacity(32);
        if let Some((year, month, day)) = self.date {
            let _ = if (0..=9999).contains(&year) { write!(out, "{year:04}") } else { write!(out, "{year:+07}") };
            let _ = write!(out, "-{month:02}-{day:02}");
        }
        if self.clock.is_some() {
            out.push_str(if self.date.is_some() { "T" } else { "" });
            self.push_clock(&mut out, digits);
        }
        match self.east {
            Some(0) => out.push_str(z),
            _ => self.push_offset(&mut out),
        }
        out
    }

    /// Their text as Postgres and MySQL read it back, its fraction cut to the microsecond, where either would round one:
    /// `2026-10-20 10:00:00.5+02:00`, a year of more digits as it is, and one before 1 with ` BC` after it.
    #[cfg(feature = "postgres")]
    pub(crate) fn sql(mut self) -> String {
        let mut out = String::with_capacity(32);
        self.clock = self.clock.map(|(hour, minute, second, nanos)| (hour, minute, second, nanos / 1000 * 1000));
        let before = self.date.is_some_and(|(year, _, _)| year < 1);
        if let Some((year, month, day)) = self.date {
            let _ = write!(out, "{:04}-{month:02}-{day:02}", if before { 1 - year } else { year });
        }
        if self.clock.is_some() {
            out.push_str(if self.date.is_some() { " " } else { "" });
            self.push_clock(&mut out, AS_NEEDED);
        }
        self.push_offset(&mut out);
        out.push_str(if before { " BC" } else { "" });
        out
    }

    fn push_clock(&self, out: &mut String, digits: u8) {
        let (hour, minute, second, nanos) = self.clock.unwrap_or_default();
        let _ = write!(out, "{hour:02}:{minute:02}:{second:02}{}", fraction(nanos, digits));
    }

    fn push_offset(&self, out: &mut String) {
        let Some(east) = self.east else { return };
        let (sign, offset) = (if east < 0 { '-' } else { '+' }, east.unsigned_abs());
        let _ = write!(out, "{sign}{:02}:{:02}", offset / 3600, offset / 60 % 60);
        if offset % 60 != 0 {
            let _ = write!(out, ":{:02}", offset % 60);
        }
    }
}

/// A crate's date or time, made of exactly the parts it has.
#[cfg_attr(not(any(feature = "chrono", feature = "_time")), allow(dead_code))]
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
/// hours, minutes and seconds. An app's own may leave the seconds out, have more digits of one than nine, which are
/// cut, name UTC as `Z`, and have a year of ISO 8601's six digits, with its sign.
pub(crate) fn iso(text: &str) -> Option<Parts> {
    let (text, bc) = text.strip_suffix(" BC").map_or((text, false), |text| (text, true));
    let (date, clock) = match text.split_once([' ', 'T']) {
        Some((date, clock)) => (Some(date), Some(clock)),
        // A time's offset may have a `-` too, after its `:`.
        None if text.find(['-', ':']).is_some_and(|at| text.as_bytes()[at] == b'-') || text.starts_with('+') => (Some(text), None),
        None => (None, Some(text)),
    };
    let mut parts = Parts::default();
    if let Some(date) = date {
        let (sign, date) = match date.as_bytes().first()? {
            b'+' => (1, &date[1..]),
            b'-' => (-1, &date[1..]),
            _ => (0, date),
        };
        let mut fields = date.splitn(3, '-');
        let year = fields.next()?;
        if sign != 0 && (bc || year.len() < 6) {
            return None;
        }
        let (year, month, day) = (number(year, year.len().clamp(4, 7))? as i32, number(fields.next()?, 2)?, number(fields.next()?, 2)?);
        // The year before 1 is 1 BC.
        if bc && year == 0 {
            return None;
        }
        parts.date = Some((if bc { 1 - year } else if sign < 0 { -year } else { year }, month as u8, day as u8));
    } else if bc {
        return None;
    }
    if let Some(clock) = clock {
        let (clock, zulu) = clock.strip_suffix('Z').map_or((clock, false), |clock| (clock, true));
        // The `time` crate's own text has a space before its offset.
        let (clock, offset) = clock.find(['+', '-']).map_or((clock, None), |at| (clock[..at].strip_suffix(' ').unwrap_or(&clock[..at]), Some(&clock[at..])));
        let (whole, fraction) = clock.split_once('.').unwrap_or((clock, "0"));
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if digits < fraction.len() {
            return None;
        }
        let fraction = &fraction[..digits.min(9)];
        let nanos = number(fraction, fraction.len().max(1))? * 10_u32.pow(9 - fraction.len() as u32);
        let mut fields = whole.splitn(3, ':');
        let (hour, minute, second) = (number(fields.next()?, 2)?, number(fields.next()?, 2)?, fields.next());
        // A fraction is of a second.
        let second = match second {
            Some(second) => number(second, 2)?,
            None if whole.len() == clock.len() => 0,
            None => return None,
        };
        parts.clock = Some((hour as u8, minute as u8, second as u8, nanos));
        if let Some(offset) = offset.filter(|_| !zulu) {
            let mut fields = offset[1..].splitn(3, ':');
            // Three digits are hours past 99, as a POSIX zone may have, and not `+020`, twenty minutes to Postgres.
            let hours = fields.next().filter(|hours| hours.len() < 3 || !hours.starts_with('0'))?;
            let mut seconds = number(hours, hours.len().clamp(2, 3))? * 3600;
            for unit in [60, 1] {
                seconds += fields.next().map_or(Some(0), |field| number(field, 2).filter(|n| *n < 60))? * unit;
            }
            parts.east = Some(if offset.starts_with('-') { -(seconds as i32) } else { seconds as i32 });
        } else if offset.is_some() {
            return None;
        } else if zulu {
            parts.east = Some(0);
        }
    }
    Some(parts)
}

/// An interval's months, days and microseconds from its text, as Postgres writes one in the session's `intervalstyle`, of
/// the two that it and other clients read: `postgres`, as `1 year 2 mons -3 days +04:05:06.789`, and `iso_8601`, as
/// `P1Y2M-3DT4H5M6.789S`. ISO 8601's may have weeks too, and one sign for all of it in front of parts that have none.
/// A number alone is one of seconds, as it is to Postgres. A finer fraction is cut.
#[cfg(feature = "postgres")]
pub(crate) fn interval(text: &str) -> Option<(i32, i32, i64)> {
    let (mut months, mut days, mut micros) = (0i64, 0i64, 0i128);
    // Seconds with a fraction, as microseconds, whose sign a `-0.5` has and its `0` doesn't.
    let seconds = |text: &str| -> Option<i128> {
        let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
        let (minus, whole) = (whole.starts_with('-'), whole.strip_prefix(['-', '+']).unwrap_or(whole));
        if fraction.is_empty() || !fraction.bytes().chain(whole.bytes()).all(|b| b.is_ascii_digit()) {
            return None;
        }
        let micros = whole.parse::<i128>().ok()?.checked_mul(1_000_000)?.checked_add(number(&format!("{fraction:0<6}")[..6], 6)?.into())?;
        Some(if minus { -micros } else { micros })
    };
    match text {
        "infinity" => return Some((i32::MAX, i32::MAX, i64::MAX)),
        "-infinity" => return Some((i32::MIN, i32::MIN, i64::MIN)),
        _ => {}
    }
    if let Some(micros) = seconds(text) {
        return Some((0, 0, micros.try_into().ok()?));
    }
    let (sign, iso) = match text.strip_prefix(['-', '+']).filter(|iso| iso.starts_with('P')) {
        Some(iso) => (if text.starts_with('-') { -1 } else { 1 }, iso),
        None => (1, text),
    };
    if let Some(iso) = iso.strip_prefix('P') {
        if iso.is_empty() || iso.ends_with('T') || iso.len() + 1 < text.len() && iso.contains(['-', '+']) {
            return None;
        }
        let (date, clock) = iso.split_once('T').unwrap_or((iso, ""));
        for (part, clock) in [(date, false), (clock, true)] {
            for field in part.split_inclusive(|c: char| c.is_ascii_uppercase()) {
                let (number, unit) = field.split_at_checked(field.len() - 1)?;
                match (unit, clock) {
                    ("Y", false) => months = months.checked_add(number.parse::<i64>().ok()?.checked_mul(12)?)?,
                    ("M", false) => months = months.checked_add(number.parse::<i64>().ok()?)?,
                    ("W", false) => days = days.checked_add(number.parse::<i64>().ok()?.checked_mul(7)?)?,
                    ("D", false) => days = days.checked_add(number.parse::<i64>().ok()?)?,
                    ("H", true) => micros = micros.checked_add(number.parse::<i128>().ok()?.checked_mul(3_600_000_000)?)?,
                    ("M", true) => micros = micros.checked_add(number.parse::<i128>().ok()?.checked_mul(60_000_000)?)?,
                    ("S", true) => micros = micros.checked_add(seconds(number)?)?,
                    _ => return None,
                }
            }
        }
    } else {
        let mut fields = text.split(' ');
        while let Some(field) = fields.next() {
            if let Some((hours, rest)) = field.split_once(':') {
                let (minutes, rest) = rest.split_once(':')?;
                let whole = hours.strip_prefix(['+', '-']).unwrap_or(hours);
                let hour = number(whole, whole.len().max(1)).map(i128::from)?;
                let second = number(rest.split('.').next()?, 2)?;
                let minute = number(minutes, 2).filter(|minute| *minute < 60 && second < 60)?;
                let clock = hour * 3_600_000_000 + i128::from(minute) * 60_000_000 + seconds(rest)?;
                micros += if hours.starts_with('-') { -clock } else { clock };
                continue;
            }
            let number = field.parse::<i64>().ok()?;
            match fields.next()? {
                "year" | "years" => months = months.checked_add(number.checked_mul(12)?)?,
                "mon" | "mons" => months = months.checked_add(number)?,
                "day" | "days" => days = days.checked_add(number)?,
                _ => return None,
            }
        }
    }
    Some(((months * sign).try_into().ok()?, (days * sign).try_into().ok()?, (micros * i128::from(sign)).try_into().ok()?))
}

/// An interval's text as an ISO 8601 duration, `P1Y2M3DT4H5M6.789S`: one sign in front of a negative one, and where its
/// months, its days and its time have signs of their own, each in front of its own.
#[cfg(feature = "postgres")]
pub(crate) fn duration((months, days, micros): (i32, i32, i64)) -> String {
    match (months, days, micros) {
        (i32::MAX, i32::MAX, i64::MAX) => return "infinity".into(),
        (i32::MIN, i32::MIN, i64::MIN) => return "-infinity".into(),
        (0, 0, 0) => return "PT0S".into(),
        _ => {}
    }
    let negative = months <= 0 && days <= 0 && micros <= 0;
    let of = |value: i64| if negative { i128::from(value).unsigned_abs() as i128 } else { value.into() };
    let (months, days, micros) = (of(months.into()), of(days.into()), of(micros));
    let mut out = String::from(if negative { "-P" } else { "P" });
    let push = |out: &mut String, value: i128, unit: char| if value != 0 { let _ = write!(out, "{value}{unit}"); };
    push(&mut out, months / 12, 'Y');
    push(&mut out, months % 12, 'M');
    push(&mut out, days, 'D');
    if micros != 0 {
        out.push('T');
        push(&mut out, micros / 3_600_000_000, 'H');
        push(&mut out, micros / 60_000_000 % 60, 'M');
        let seconds = micros % 60_000_000;
        if seconds != 0 {
            let fraction = format!("{:06}", seconds.unsigned_abs() % 1_000_000);
            let fraction = fraction.trim_end_matches('0');
            let _ = write!(out, "{}{}{}{fraction}S", if seconds < 0 { "-" } else { "" }, seconds.unsigned_abs() / 1_000_000, if fraction.is_empty() { "" } else { "." });
        }
    }
    out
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

#[cfg(test)]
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
        for text in ["", "infinity", "-infinity", "20/10/2026", "2026-10", "26-10-20", "2026-10-20T", "10:00:00 BC", "99999999-01-01", "2026-10-20T10:00:00Zulu", "10:00.5", "10:00:00+02Z", "10:00:00.", "10:00:00+020", "10:00:00+02:60", "10:00:00+02:00:99", "0000-02-28 BC", "+2026-10-20", "-000043-03-15 BC", "é", "10:00:00.é"] {
            assert_eq!(iso(text), None, "{text}");
        }
    }

    #[test]
    fn an_apps_own_text_is_its_parts() {
        let read = |text| iso(text).unwrap_or_else(|| panic!("{text}"));
        assert_eq!(read("2026-10-20T10:00Z"), read("2026-10-20 10:00:00+00"));
        assert_eq!(read("2026-10-20 10:00:00.5 +02:00:00"), read("2026-10-20T10:00:00.5+02:00"));
        assert_eq!(read("10:00:00.1234567899").clock, Some((10, 0, 0, 123_456_789)));
        assert_eq!((read("-000043-03-15"), read("+010000-01-01").date), (read("0044-03-15 BC"), Some((10_000, 1, 1))));
    }

    #[test]
    fn parts_are_written_as_they_are_read() {
        for text in ["2026-10-20", "-000043-03-15", "+5874897-12-31", "0000-01-01", "23:59:59.999999", "24:00:00", "10:00:00.5-03:30", "2026-10-20T10:00:00", "1879-12-31T16:07:02-07:52:58"] {
            let parts = iso(text).unwrap();
            assert_eq!(parts.iso("Z", super::AS_NEEDED), text);
            assert!(parts.exist(false), "{text}");
            #[cfg(feature = "postgres")]
            assert_eq!(iso(&parts.sql()), Some(parts), "{}", parts.sql());
        }
        let parts = iso("0044-03-15T00:30:00.1234567+01:00 BC").unwrap();
        assert_eq!((parts.utc().iso("Z", 9), parts.utc().iso("Z", 0)), ("-000043-03-14T23:30:00.123456700Z".into(), "-000043-03-14T23:30:00Z".into()));
        #[cfg(feature = "postgres")]
        assert_eq!(parts.sql(), "0044-03-15 00:30:00.123456+01:00 BC");
        for text in ["2026-02-29", "2026-00-10", "2026-13-01", "24:00:01", "10:60:00", "2026-10-20T24:00:00", "10:00:00+24:00"] {
            assert!(!iso(text).unwrap().exist(false), "{text}");
        }
        assert!(iso("2024-02-29").unwrap().exist(false) && iso("0000-00-00 00:00:00").unwrap().exist(true) && iso("2026-02-00").unwrap().exist(true) && !iso("2026-02-30").unwrap().exist(true));
    }

    #[test]
    fn a_date_is_its_days_from_the_first() {
        for (date, days) in [((1, 1, 1), 0), ((1970, 1, 1), 719_162), ((2000, 2, 29), 730_178), ((0, 12, 31), -1), ((-4713, 11, 24), -1_721_426), ((5_874_897, 12, 31), 2_145_762_067)] {
            assert_eq!((super::days(date), super::date_of(days)), (days, date));
        }
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn an_interval_is_written_as_an_iso_duration() {
        use super::{duration, interval};
        for (parts, text) in [
            ((14, 3, 14_706_789_000), "P1Y2M3DT4H5M6.789S"),
            ((-1, -2, -3_600_000_000), "-P1M2DT1H"),
            ((0, 0, -1), "-PT0.000001S"),
            ((1, -1, 0), "P1M-1D"),
            ((-14, 0, 90_000_000), "P-1Y-2MT1M30S"),
            ((0, 1, -1), "P1DT-0.000001S"),
            ((0, 0, 0), "PT0S"),
            ((0, 0, i64::MIN), "-PT2562047788H54.775808S"),
            ((i32::MAX, i32::MAX, i64::MAX), "infinity"),
            ((i32::MIN, i32::MIN, i64::MIN), "-infinity"),
        ] {
            assert_eq!((duration(parts).as_str(), interval(text)), (text, Some(parts)));
        }
        assert_eq!((interval("P2W"), interval("PT1.9999999S"), interval("+P1D")), (Some((0, 14, 0)), Some((0, 0, 1_999_999)), Some((0, 1, 0))));
        assert_eq!((interval("-90.500000000"), interval("90"), interval("9223372036854.775808")), (Some((0, 0, -90_500_000)), Some((0, 0, 90_000_000)), None));
        for text in ["PT1.S", "PT1.é12345S", "P1.5D", "PT99999999999999999999H", "PT170141183460469231731687303715884.999999S", "--P1D", "1 day 1:2:03", "", "P", "PT", "P1DT", "04:60:00", "04:05:61", "04:05:6", "--1:02:03", "+-1:02:03", "PT--5S", "-P1M-1D", "-P+1D"] {
            assert_eq!(interval(text), None, "{text}");
        }
    }
}
