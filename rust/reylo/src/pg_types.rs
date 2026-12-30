//! Postgres's values that no Rust crate has a type for: an interval, a time with an offset, money, a
//! range and the geometric types. sqlx has a struct of its own for each, and tokio-postgres has none, so
//! these are its queries' (`reylo::tokio_postgres::types`), with sqlx's names and fields, and one body
//! reads and writes both ([`pg_values`]).

use std::ops::Bound;

/// An `interval`: months, days and microseconds, which Postgres keeps apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PgInterval {
    pub months: i32,
    pub days: i32,
    pub microseconds: i64,
}

/// A `timetz`: a time of day and its offset from UTC.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PgTimeTz<Time, Offset> {
    pub time: Time,
    pub offset: Offset,
}

/// A `money`, in the smallest unit of the database's currency (`lc_monetary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PgMoney(pub i64);

/// A range, as `int4range` or `tstzrange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PgRange<T> {
    pub start: Bound<T>,
    pub end: Bound<T>,
}

impl<T> From<(Bound<T>, Bound<T>)> for PgRange<T> {
    fn from((start, end): (Bound<T>, Bound<T>)) -> Self {
        PgRange { start, end }
    }
}

impl<T> From<std::ops::Range<T>> for PgRange<T> {
    fn from(range: std::ops::Range<T>) -> Self {
        PgRange { start: Bound::Included(range.start), end: Bound::Excluded(range.end) }
    }
}

impl<T> From<std::ops::RangeFrom<T>> for PgRange<T> {
    fn from(range: std::ops::RangeFrom<T>) -> Self {
        PgRange { start: Bound::Included(range.start), end: Bound::Unbounded }
    }
}

impl<T> From<std::ops::RangeInclusive<T>> for PgRange<T> {
    fn from(range: std::ops::RangeInclusive<T>) -> Self {
        let (start, end) = range.into_inner();
        PgRange { start: Bound::Included(start), end: Bound::Included(end) }
    }
}

impl<T> From<std::ops::RangeTo<T>> for PgRange<T> {
    fn from(range: std::ops::RangeTo<T>) -> Self {
        PgRange { start: Bound::Unbounded, end: Bound::Excluded(range.end) }
    }
}

impl<T> From<std::ops::RangeToInclusive<T>> for PgRange<T> {
    fn from(range: std::ops::RangeToInclusive<T>) -> Self {
        PgRange { start: Bound::Unbounded, end: Bound::Included(range.end) }
    }
}

/// A `point`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PgPoint {
    pub x: f64,
    pub y: f64,
}

/// A `line`, `ax + by + c = 0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PgLine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
}

/// An `lseg`, a segment between two points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PgLSeg {
    pub start_x: f64,
    pub start_y: f64,
    pub end_x: f64,
    pub end_y: f64,
}

/// A `box`, by two opposite corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PgBox {
    pub upper_right_x: f64,
    pub upper_right_y: f64,
    pub lower_left_x: f64,
    pub lower_left_y: f64,
}

/// A `path`, whose last point joins its first where it is closed.
#[derive(Debug, Clone, PartialEq)]
pub struct PgPath {
    pub closed: bool,
    pub points: Vec<PgPoint>,
}

/// A `polygon`.
#[derive(Debug, Clone, PartialEq)]
pub struct PgPolygon {
    pub points: Vec<PgPoint>,
}

/// A `circle`, by its center and its radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PgCircle {
    pub x: f64,
    pub y: f64,
    pub radius: f64,
}

/// A `cube`, of the extension of that name.
#[derive(Debug, Clone, PartialEq)]
pub enum PgCube {
    /// A point of one dimension.
    Point(f64),
    /// A point of several.
    ZeroVolume(Vec<f64>),
    /// Two points of one dimension.
    OneDimensionInterval(f64, f64),
    /// Two opposite corners, each a point of several dimensions.
    MultiDimension(Vec<Vec<f64>>),
}
