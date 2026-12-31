//! MySQL's types as the format describes them (`spec/index.ts`): what a prepare's protocol
//! type code, flags, character set and display length say of a value, under MySQL's own name for
//! the type (`bigint`, `tinyint(1)`, `datetime`).

use crate::api::MysqlColumn;
use crate::types::{ArrayType, BytesType, Bounds, DateTimeType, DateType, DecimalType, DurationType, EnumType, GeometrySubtype, GeometryType, InstantType, IntegerType, Kind, Slot, Size, StringType, Type, MICROSECOND};

/// The protocol's flag for an UNSIGNED integer column.
const UNSIGNED: u32 = 32;
/// The protocol's flags for an ENUM and a SET column, which come as strings.
const ENUM: u32 = 256;
const SET: u32 = 2048;
/// The character set of binary strings.
pub(crate) const BINARY: u32 = 63;

/// Whether a protocol type code is a string's: a CHAR, a VARCHAR, a TEXT or a BLOB, and the ENUM
/// and SET an expression of one is ([`of`]), each text or bytes by its character set.
pub(crate) fn string(code: u32) -> bool {
    matches!(code, 15 | 247..=254)
}

/// A whole number of `bits`, unsigned where the flags say so.
fn integer(bits: u32, flags: u32, name: &str) -> Type {
    Type::new(Kind::Integer(IntegerType { bits: Some(bits), unsigned: flags & UNSIGNED != 0, ..IntegerType::default() })).named(name)
}

/// MySQL's `SET`: each of its members once, as text.
pub(crate) fn set() -> Type {
    set_of(None)
}

/// MySQL's `ENUM`: one of its labels, where they are known, else text.
pub(crate) fn enumeration(labels: Option<Vec<String>>) -> Type {
    labels.map_or_else(Type::string, Type::string_of).named("enum")
}

/// A spatial column's type as `information_schema.columns` declares it, which the prepare leaves
/// out: the shape its `data_type` names and the SRID its `SRID` attribute fixes (`srs_id`), each
/// of which MySQL holds every value the column stores to. A `GEOMETRY` column holds any shape, and
/// so does a `GEOMCOLLECTION`, which stores a MultiPoint, a MultiLineString or a MultiPolygon as
/// it is. None for a `data_type` that is no spatial type.
pub(crate) fn spatial(data_type: &str, srid: Option<i64>) -> Option<Type> {
    let subtype = match data_type {
        "geometry" | "geomcollection" | "geometrycollection" => None,
        "point" => Some(GeometrySubtype::Point),
        "linestring" => Some(GeometrySubtype::Linestring),
        "polygon" => Some(GeometrySubtype::Polygon),
        "multipoint" => Some(GeometrySubtype::Multipoint),
        "multilinestring" => Some(GeometrySubtype::Multilinestring),
        "multipolygon" => Some(GeometrySubtype::Multipolygon),
        _ => return None,
    };
    Some(Type::new(Kind::Geometry(GeometryType { srid, subtype, ..GeometryType::default() })).named(data_type))
}

/// MySQL's `SET`: each of its members once, one of its labels where they are known.
pub(crate) fn set_of(labels: Option<Vec<String>>) -> Type {
    let member = labels.map_or_else(Type::string, Type::string_of);
    Type::new(Kind::Array(ArrayType { distinct: true, ..ArrayType::of(Slot::non_null(member)) })).named("set")
}

/// The labels of an `ENUM` or a `SET` column as `information_schema.columns` writes its
/// `column_type`: `enum('it''s','a\\b','x\ny')`, each label quoted, a quote inside it doubled, and
/// a backslash, a line feed, a carriage return and a NUL written as a backslash and `\`, `n`, `r`
/// or `0` (and `Z` for 0x1A, as a MySQL string reads it, which the server does not write there).
/// None for text of any other form, and where a label holds a `?`: the catalog is utf8mb3, which has no
/// character past U+FFFF and writes one so (`enum('👍','👎')` as `enum('?','?')`), and nothing tells the two apart.
pub(crate) fn labels(column_type: &str) -> Option<Vec<String>> {
    let open = column_type.find('(')?;
    let body = column_type[open + 1..].strip_suffix(')')?;
    let mut labels = Vec::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {}
            ',' => continue,
            _ => return None,
        }
        let mut label = String::new();
        loop {
            match chars.next()? {
                '\'' if chars.peek() == Some(&'\'') => {
                    chars.next();
                    label.push('\'');
                }
                '\'' => break,
                '\\' => label.push(match chars.next()? {
                    'n' => '\n',
                    'r' => '\r',
                    '0' => '\0',
                    'Z' => '\u{1a}',
                    c => c,
                }),
                c => label.push(c),
            }
        }
        labels.push(label);
    }
    (!labels.iter().any(|label| label.contains('?'))).then_some(labels)
}

/// The type MySQL gives a column declared as a structured parameter's member is written, where the
/// prepare's describe of the expansion's JSON_TABLE column says less: a BIT, of no known type where
/// a derived table computes it ([`crate::mysql`]), a truth value (`bool`, `boolean`, `tinyint(1)`),
/// which it describes as a TINYINT, an ENUM and a SET, which it describes as text without their
/// labels, a VECTOR and a geometry, which JSON_TABLE has no column of, and a decimal's precision and
/// scale and the digits a time keeps after its seconds, which it leaves out. A cast's type is read by
/// the same names, since the prepare says a DATETIME of the parameter of one to a TIME, and a DOUBLE of one
/// to a FLOAT. None for every other type.
pub(crate) fn member_type(written: &str) -> Option<Type> {
    let named = crate::structured::mysql_type(written);
    let (base, limits) = named.split_once('(').unwrap_or((&named, ""));
    let limits: Vec<u32> = limits.split([',', ')']).map_while(|n| n.parse().ok()).collect();
    let kept = limits.first().copied().unwrap_or(0);
    match (base, limits.as_slice()) {
        ("decimal", &[precision, scale]) => return Some(decimal().with_scale(precision, scale as i32)),
        ("datetime", _) => return Some(datetime().with_digits(kept)),
        ("timestamp", _) => return Some(of(7, 0, 0, None).with_digits(kept)),
        ("time", _) => return Some(time().with_digits(kept)),
        // The prepare says a DOUBLE of the parameter of a cast to it.
        ("float", []) => return Some(Type::single().named("float")),
        _ => {}
    }
    let t: String = written.chars().filter(|c| !c.is_ascii_whitespace()).collect::<String>().to_ascii_lowercase();
    if t == "bit" {
        return Some(bits(Some(1)));
    }
    if let Some(n) = t.strip_prefix("bit(").and_then(|r| r.strip_suffix(')')).and_then(|n| n.parse().ok()) {
        return Some(bits(Some(n)));
    }
    if matches!(t.as_str(), "bool" | "boolean" | "tinyint(1)") {
        return Some(of(1, 0, 0, Some(1)));
    }
    if t == "vector" || t.starts_with("vector(") {
        return Some(of(242, 0, 0, None));
    }
    if let Some(geometry) = spatial(&t, None) {
        return Some(geometry);
    }
    literal_labels(written, "enum").map(|labels| enumeration(Some(labels))).or_else(|| literal_labels(written, "set").map(|labels| set_of(Some(labels))))
}

/// The labels of an `enum('a', 'b', …)`, or of a `set(…)`, as a statement writes them: each a string literal with a
/// quote doubled, its trailing spaces dropped as MySQL drops them from a label; what follows the
/// list, as a character set does, leaves them as they are. One that holds a backslash names
/// no label known here, since the session's escape mode decides how MySQL reads it.
fn literal_labels(written: &str, of: &str) -> Option<Vec<String>> {
    let s = written.trim();
    if !s.get(..of.len())?.eq_ignore_ascii_case(of) {
        return None;
    }
    let rest = s[of.len()..].trim_start().strip_prefix('(')?;
    let mut chars = rest.chars().peekable();
    let mut labels = Vec::new();
    loop {
        while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            chars.next();
        }
        let quote = match chars.next()? {
            q @ ('\'' | '"') => q,
            _ => return None,
        };
        let mut label = String::new();
        loop {
            match chars.next()? {
                c if c == quote && chars.peek() == Some(&quote) => {
                    chars.next();
                    label.push(quote);
                }
                c if c == quote => break,
                '\\' => return None,
                c => label.push(c),
            }
        }
        labels.push(label.trim_end_matches(' ').to_string());
        while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            chars.next();
        }
        match chars.next()? {
            ',' => continue,
            ')' => break,
            _ => return None,
        }
    }
    (!labels.is_empty()).then_some(labels)
}

/// MySQL's `BIT(n)`, a string of `n` bits: exactly `n` where the length is known.
pub(crate) fn bits(length: Option<u32>) -> Type {
    Type::new(Kind::Array(ArrayType { size: length.map(|n| Size::exact(n.into())), ..ArrayType::of(Slot::non_null(Type::boolean())) })).named("bit")
}

/// The earliest day a `DATE` or a `DATETIME` holds: MySQL's default `sql_mode` refuses a zero
/// date and a partial one, not a day of year 0000, which date arithmetic also reaches
/// (`last_day('0000-02-01')`).
const EARLIEST: &str = "0000-01-01";

/// A `DATETIME`: wall-clock time with no zone.
pub(crate) fn datetime() -> Type {
    let bounds = Bounds { min: Some(format!("{EARLIEST}T00:00:00")), ..Bounds::default() };
    Type::new(Kind::DateTime(DateTimeType { tick: Some(MICROSECOND.into()), bounds, ..DateTimeType::default() })).named("datetime")
}

pub(crate) fn date() -> Type {
    Type::new(Kind::Date(DateType { bounds: Bounds { min: Some(EARLIEST.into()), ..Bounds::default() }, ..DateType::default() })).named("date")
}

/// A `TIME`, which is a length of time, up to 838:59:59 either way.
pub(crate) fn time() -> Type {
    Type::new(Kind::Duration(DurationType { max: Some("PT838H59M59S".into()), tick: Some(MICROSECOND.into()), infinity: false })).named("time")
}

pub(crate) fn bigint() -> Type {
    integer(64, 0, "bigint")
}

pub(crate) fn double() -> Type {
    Type::double().named("double")
}

pub(crate) fn decimal() -> Type {
    Type::decimal(Default::default()).named("decimal")
}

/// The value a protocol type code describes, with the flags, the character set and the display
/// length beside it. A `TINYINT` one digit wide is `tinyint(1)`, MySQL's `BOOLEAN`: an integer
/// still, which a client may read as a truth value by its name. MySQL refuses NaN and the
/// infinities in a float, and a `TIMESTAMP` is an instant from 1970 to 2038.
pub(crate) fn of(code: u32, flags: u32, charset: u32, length: Option<u32>) -> Type {
    match code {
        1 => integer(8, flags, if length == Some(1) { "tinyint(1)" } else { "tinyint" }),
        2 => integer(16, flags, "smallint"),
        9 => integer(24, flags, "mediumint"),
        3 => integer(32, flags, "int"),
        8 => integer(64, flags, "bigint"),
        // A YEAR column holds 0 and 1901 to 2155 ([`declared`]), but the protocol's YEAR is any
        // value of its type: `year(d)` is up to 9999.
        13 => Type::new(Kind::Integer(IntegerType { bits: Some(16), ..IntegerType::default() })).named("year"),
        4 => Type::single().named("float"),
        5 => double(),
        0 | 246 => decimal(),
        7 => Type::new(Kind::Instant(InstantType { tick: Some(MICROSECOND.into()), bounds: Bounds::between("1970-01-01T00:00:01Z", "2038-01-19T03:14:07.999999Z"), infinity: false })).named("timestamp"),
        12 => datetime(),
        10 | 14 => date(),
        11 => time(),
        245 => Type::json().named("json"),
        // MySQL 9's VECTOR: 32-bit floats, none of them NULL.
        242 => Type::array(Slot::non_null(Type::single())).named("vector"),
        16 => bits(length),
        249..=252 if charset == BINARY => Type::bytes().named("blob"),
        // An ENUM or a SET of a binary character set is its label's bytes, or its members', at
        // most as many as its longest label, or all its members joined, which its length counts.
        247 | 248 if charset == BINARY => Type::bytes().named("varbinary"),
        254 if charset == BINARY && flags & (ENUM | SET) != 0 => Type::bytes().named("varbinary"),
        254 if charset == BINARY => Type::bytes().named("binary"),
        253 | 15 if charset == BINARY => Type::bytes().named("varbinary"),
        254 if flags & ENUM != 0 => Type::string().named("enum"),
        254 if flags & SET != 0 => set(),
        // The protocol's own ENUM and SET, which a prepare reports for an expression of one (a
        // CASE whose results are one ENUM's, LAG and LEAD of a column): one label, or members.
        247 => Type::string().named("enum"),
        248 => set(),
        254 => Type::string().named("char"),
        253 | 15 => Type::string().named("varchar"),
        249..=252 => Type::string().named("text"),
        255 => Type::new(Kind::Geometry(Default::default())).named("geometry"),
        _ => Type::unknown(),
    }
}

/// What a table's own column's definition narrows its type to, as the prepare reports it: a
/// string's length, a DECIMAL's precision and scale, and what [`timed`] narrows. Only a column read
/// straight from a table holds to a length and a precision: MySQL reports them for an expression
/// too, which may be a display width rather than a bound
/// on its values (`group_concat` under the session's `group_concat_max_len`, a placeholder's
/// text), so the caller passes a table's column alone, with the character set it stores its
/// values in ([`character_set`]), which narrows its characters and says what a `TEXT`'s bytes are.
///
///   - `CHAR(n)` and `VARCHAR(n)` hold at most n code points: the protocol counts n characters
///     of the character set the column is sent in at its widest (`varchar(20)` sent as utf8mb4
///     is 80), and MySQL strips the spaces a `CHAR` pads with as it reads one, so neither is
///     exactly n.
///   - A `TEXT` holds at most its capacity in bytes (255, 65535, 16777215, 4294967295), so as
///     many code points, and as many bytes of the character set it stores. Sent in another
///     character set than it is stored in, a `TEXT` reports
///     its capacity over its narrowest character times the widest of the one it is sent in, which
///     tells the four capacities apart whatever the two are.
///   - `BINARY(n)` is exactly n bytes, which MySQL pads with zero bytes and keeps; `VARBINARY(n)`
///     at most n; a `BLOB` at most its capacity.
///   - `DECIMAL(p,s)` has precision p and scale s: the length counts p digits, the point where s
///     is above 0, and the sign unless UNSIGNED.
///   - A `YEAR` holds 0 and 1901 to 2155, which an expression of its protocol type need not
///     (`year(d)`).
pub(crate) fn declared(ty: Type, c: &MysqlColumn, charset: Option<&str>) -> Type {
    let ty = timed(ty, c);
    let (length, decimals) = (c.length, c.decimals.filter(|&d| d <= 30));
    let kind = match (ty.kind, ty.label.as_deref()) {
        (Kind::String(text), Some("char" | "varchar")) => {
            let per = max_bytes(c.charset);
            let n = length.zip(per).filter(|(length, per)| length % per == 0).map(|(length, per)| u64::from(length / per));
            Kind::String(stored_text(StringType { size: n.map(Size::at_most), ..text }, charset, None))
        }
        (Kind::String(text), Some("text")) => Kind::String(stored_text(text, charset, length.and_then(capacity))),
        (Kind::Bytes(_), Some("binary")) => Kind::Bytes(BytesType { size: length.map(|n| Size::exact(n.into())), ..BytesType::default() }),
        (Kind::Bytes(_), Some("varbinary")) => Kind::Bytes(BytesType { size: length.map(|n| Size::at_most(n.into())), ..BytesType::default() }),
        (Kind::Bytes(_), Some("blob")) => Kind::Bytes(BytesType { size: length.and_then(capacity).map(Size::at_most), ..BytesType::default() }),
        (Kind::Decimal(decimal), _) => {
            let signed = c.flags & UNSIGNED == 0;
            let precision = length.zip(decimals).and_then(|(length, scale)| length.checked_sub(u32::from(scale > 0) + u32::from(signed)).filter(|&p| p >= scale.max(1) && p <= 65).map(|p| (p, scale)));
            match precision {
                Some((precision, scale)) => Kind::Decimal(DecimalType { precision: Some(precision), min_scale: Some(scale as i32), max_scale: Some(scale as i32), ..decimal }),
                None => Kind::Decimal(decimal),
            }
        }
        (Kind::Integer(integer), Some("year")) => Kind::Integer(IntegerType { bounds: Bounds::between("0", "2155"), ..integer }),
        (kind, _) => kind,
    };
    Type { kind, ..ty }
}

/// A DATETIME, a TIMESTAMP or a TIME with the fractional digits the prepare reports, a stored column's or an
/// expression's alike, since the server writes a value's text with as many.
pub(crate) fn timed(ty: Type, c: &MysqlColumn) -> Type {
    match c.decimals.filter(|&d| d <= 6) {
        Some(digits) => ty.with_digits(digits),
        None => ty,
    }
}

/// The bytes a `TEXT` or a `BLOB` holds by the length the protocol reports for it: a `BLOB`'s is
/// its capacity, and a `TEXT`'s its capacity over the narrowest character of the character set it
/// is stored in times the widest of the one it is sent in, each 1 to 4 bytes, which keeps the
/// four apart. `None` for a length none of them reports.
fn capacity(length: u32) -> Option<u64> {
    match length {
        63..=1020 => Some(255),
        16_383..=262_140 => Some(65_535),
        4_194_303..=67_108_860 => Some(16_777_215),
        1_073_741_823..=u32::MAX => Some(4_294_967_295),
        _ => None,
    }
}

/// A MySQL character set as the format names it: the character set its values are held in, how
/// many bytes a character takes at most, and the code points it narrows them to beyond that set.
/// `utf8mb3` and `ucs2` hold the Basic Multilingual Plane alone, in UTF-8 and UTF-16 bytes (a
/// client reads a `ucs2` column's lone surrogate converted, never as it is); `latin1` is
/// windows-1252 as the WHATWG table maps it, its five undefined bytes control characters. `None`
/// for a set the format names no character set for (`armscii8`, `geostd8`, `keybcs2`, `macce`,
/// `eucjpms`) and for `binary`.
pub(crate) fn character_set(name: &str) -> Option<(&'static str, u32, Option<Vec<[u32; 2]>>)> {
    let bmp = || Some(vec![[0, 0xFFFF]]);
    Some(match name.to_ascii_lowercase().as_str() {
        "utf8mb4" | "utf8mb4_bin" => ("UTF-8", 4, None),
        "utf8mb3" | "utf8" => ("UTF-8", 3, bmp()),
        "utf16" | "utf16le" => ("UTF-16", 4, None),
        "ucs2" => ("UTF-16", 2, bmp()),
        "utf32" => ("UTF-32", 4, None),
        "gb18030" => ("GB18030", 4, None),
        "ascii" => ("US-ASCII", 1, None),
        "latin1" => ("windows-1252", 1, None),
        "latin2" => ("ISO-8859-2", 1, None),
        "latin5" => ("ISO-8859-9", 1, None),
        "latin7" => ("ISO-8859-13", 1, None),
        "greek" => ("ISO-8859-7", 1, None),
        "hebrew" => ("ISO-8859-8", 1, None),
        "cp1250" => ("windows-1250", 1, None),
        "cp1251" => ("windows-1251", 1, None),
        "cp1256" => ("windows-1256", 1, None),
        "cp1257" => ("windows-1257", 1, None),
        "cp850" => ("IBM850", 1, None),
        "cp852" => ("IBM852", 1, None),
        "cp866" => ("IBM866", 1, None),
        "koi8r" => ("KOI8-R", 1, None),
        "koi8u" => ("KOI8-U", 1, None),
        "macroman" => ("macintosh", 1, None),
        "tis620" => ("TIS-620", 1, None),
        "dec8" => ("DEC-MCS", 1, None),
        "hp8" => ("hp-roman8", 1, None),
        "swe7" => ("SEN_850200_B", 1, None),
        "big5" => ("Big5", 2, None),
        "sjis" => ("Shift_JIS", 2, None),
        "cp932" => ("Windows-31J", 2, None),
        "ujis" => ("EUC-JP", 3, None),
        "euckr" => ("EUC-KR", 2, None),
        "gb2312" => ("GB2312", 2, None),
        "gbk" => ("GBK", 2, None),
        _ => return None,
    })
}

/// The encoding MySQL writes a string of the collation into a JSON document in, as its bytes,
/// unconverted, which a client then reads as UTF-8: a set whose every character takes two bytes or
/// more (`ucs2`, `utf16`, `utf16le`, `utf32`), by its collations' numbers in MySQL 8.4. It converts a
/// string of every other set (8.4.13, through `json_object`, `json_array` and their aggregates).
/// `None` for every other collation.
pub(crate) fn unconverted_in_json(collation: u32) -> Option<&'static str> {
    match collation {
        35 | 90 | 128..=151 | 159 | 54 | 55 | 101..=124 | 56 | 62 => Some("UTF-16"),
        60 | 61 | 160..=183 => Some("UTF-32"),
        _ => None,
    }
}

/// A string column's type inside a document, whose text, an `ENUM`'s or a `SET`'s members among
/// it, MySQL writes there as its bytes in `encoding` ([`unconverted_in_json`]): the encoding marks
/// it for core's table of JSON writers, which refuses it. No analysis carries the type itself.
pub(crate) fn in_encoding(ty: Type, encoding: &str) -> Type {
    let kind = match ty.kind {
        Kind::String(text) => Kind::String(StringType { encoding: Some(encoding.to_string()), ..text }),
        Kind::Enum(e) => Kind::Enum(EnumType { ty: Box::new(in_encoding(*e.ty, encoding)), ..e }),
        Kind::Literal(e) => Kind::Literal(EnumType { ty: Box::new(in_encoding(*e.ty, encoding)), ..e }),
        Kind::Array(a) => Kind::Array(ArrayType { element: Box::new(Slot { ty: in_encoding(a.element.ty, encoding), ..*a.element }), ..a }),
        other => other,
    };
    Type { kind, ..ty }
}

/// Text stored in `charset`, holding a string column's capacity in bytes (`bytes`, a `TEXT`'s): its
/// encoding where that says more than any Unicode text would (a Unicode encoding only beside a
/// size it counts), its code points, and the capacity in its bytes, or in code points where each
/// takes one byte or the set has no name the format gives it.
fn stored_text(text: StringType, charset: Option<&str>, bytes: Option<u64>) -> StringType {
    const UNICODE: &[&str] = &["UTF-8", "UTF-16", "UTF-32", "GB18030"];
    let Some((encoding, width, code_points)) = charset.and_then(character_set) else {
        return StringType { size: bytes.map(Size::at_most).or(text.size), ..text };
    };
    let size = match bytes {
        Some(n) if width == 1 => Some(Size::at_most(n)),
        Some(n) => Some(Size::bytes_at_most(n)),
        None => text.size,
    };
    let counts_bytes = size.as_ref().is_some_and(|s| s.unit.is_some());
    let encoding = (!UNICODE.contains(&encoding) || counts_bytes).then(|| encoding.to_string());
    StringType { encoding, code_points, size, ..text }
}

/// The most bytes one character takes in the character set a collation number names, as MySQL
/// 8.4.11 numbers them (`information_schema.collations`, with each one's `character_sets.maxlen`):
/// what a string column's length is counted in. `None` for a number MySQL 8.4 does not give.
pub(crate) fn max_bytes(collation: u32) -> Option<u32> {
    Some(match collation {
        // utf8mb4, utf16, utf16le, utf32 and gb18030.
        45 | 46 | 224..=247 | 255..=271 | 273..=275 | 277..=294 | 296..=298 | 300 | 303..=323 | 54..=56 | 62 | 101..=124 | 60 | 61 | 160..=183 | 248..=250 => 4,
        // utf8mb3, ujis and eucjpms.
        33 | 76 | 83 | 192..=215 | 223 | 12 | 91 | 97 | 98 => 3,
        // ucs2, big5, sjis, euckr, gb2312, gbk and cp932.
        35 | 90 | 128..=151 | 159 | 1 | 84 | 13 | 88 | 19 | 85 | 24 | 86 | 28 | 87 | 95 | 96 => 2,
        // binary, latin1, ascii and every other single-byte set.
        2..=11 | 14..=16 | 18 | 20..=23 | 25..=27 | 29..=32 | 34 | 36..=44 | 47..=53 | 57..=59 | 63..=75 | 77..=82 | 89 | 92..=94 | 99 => 1,
        _ => return None,
    })
}

/// A value one digit or one bit wide that is not a table's own column: an expression's or a view's
/// width says nothing of its values, so a `tinyint(1)` is a TINYINT and a `BIT(1)` bits of no
/// known number.
pub(crate) fn unflagged(ty: Type) -> Type {
    match (&ty.kind, ty.label.as_deref()) {
        (Kind::Integer(_), Some("tinyint(1)")) => Type { label: Some("tinyint".into()), ..ty },
        (Kind::Array(_), Some("bit")) => bits(None),
        _ => ty,
    }
}

/// The types a value of type `ty` may also have where a placeholder reaches it, as the execution
/// decides: a number is a `BIGINT`, a `DOUBLE` or a `DECIMAL` by what is bound, and a date a
/// `DATE`, a `DATETIME`, a `TIME` or, from a string, a string. `string`: a placeholder that takes a
/// string may be handed back as it is. `None` where nothing else is possible.
pub(crate) fn widened(ty: &Type, string: bool) -> Option<Type> {
    let others = match &ty.kind {
        Kind::Date(_) | Kind::DateTime(_) | Kind::Instant(_) => vec![date(), datetime(), time(), Type::string()],
        Kind::Integer(_) | Kind::Decimal(_) | Kind::Float(_) => {
            let mut numbers = vec![bigint(), double(), decimal()];
            if string {
                numbers.push(Type::string());
            }
            numbers
        }
        _ => return None,
    };
    let mut members = vec![ty.clone()];
    members.extend(others.into_iter().filter(|o| o != ty));
    let either = Type::union(members);
    (either != *ty).then_some(either)
}

pub(crate) use reylo_engine_core::shape::{content, document};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_structured_member_is_typed_as_a_column_declared_as_it_is_written() {
        let label = |t: Option<Type>| t.map(|t| t.label.clone().unwrap_or_default());
        assert_eq!(member_type("bit"), Some(bits(Some(1))));
        assert_eq!(member_type("BIT (64)"), Some(bits(Some(64))));
        for truth in ["bool", "BOOLEAN", "tinyint(1)", "tinyint ( 1 )"] {
            assert_eq!(member_type(truth), Some(of(1, 0, 0, Some(1))), "{truth}");
        }
        assert_eq!(member_type(r#"enum('new', 'it''s', "say ""hi""", 'gone  ')"#), Some(enumeration(Some(vec!["new".into(), "it's".into(), r#"say "hi""#.into(), "gone".into()]))));
        assert_eq!(label(member_type("ENUM('a')")), Some("enum".into()));
        assert_eq!(member_type("enum('new','done') character set utf8mb4"), Some(enumeration(Some(vec!["new".into(), "done".into()]))));
        assert_eq!(member_type("SET('a', 'b') collate utf8mb4_bin"), Some(set_of(Some(vec!["a".into(), "b".into()]))));
        // A decimal's precision and scale, and a time's digits, as a column of the type has them.
        let states = |written: &str| {
            let t = serde_json::to_value(member_type(written).unwrap()).unwrap();
            (t["label"].as_str().unwrap().to_string(), ["precision", "max_scale", "tick", "max"].iter().filter_map(|k| t.get(*k)).map(|v| v.to_string().replace('"', "")).collect::<Vec<_>>().join(" "))
        };
        for (written, label, limits) in [
            ("DECIMAL(12, 2)", "decimal", "12 2"),
            ("numeric(5) unsigned", "decimal", "5 0"),
            ("dec", "decimal", "10 0"),
            ("datetime", "datetime", "1"),
            ("DATETIME (3)", "datetime", "1/1000"),
            ("timestamp(6)", "timestamp", "1/1000000 2038-01-19T03:14:07.999999Z"),
            ("timestamp(3)", "timestamp", "1/1000 2038-01-19T03:14:07.999Z"),
            ("timestamp", "timestamp", "1 2038-01-19T03:14:07Z"),
            ("time(1)", "time", "1/10 PT838H59M59S"),
        ] {
            assert_eq!(states(written), (label.to_string(), limits.to_string()), "{written}");
        }
        for vector in ["vector", "VECTOR (3)"] {
            assert_eq!(member_type(vector), Some(Type::array(Slot::non_null(Type::single())).named("vector")), "{vector}");
        }
        assert_eq!(member_type("Point"), spatial("point", None));
        assert_eq!((member_type("FLOAT"), member_type("float(7,3)"), member_type("double")), (Some(Type::single().named("float")), None, None));
        assert_eq!(label(member_type("geomcollection")), Some("geomcollection".into()));
        // A backslash reads one way or another as the session's escape mode says.
        for other in ["tinyint", "tinyint(1) unsigned", "int", "varchar(8)", "enum()", "enum('a'", "set()", r"set('a\b')", "bit(x)", r"enum('C:\temp')", r"enum('a\%b')", "日期", "e日"] {
            assert_eq!(member_type(other), None, "{other}");
        }
    }

    #[test]
    fn each_protocol_type_is_its_values_under_mysqls_name() {
        assert_eq!(of(8, UNSIGNED, 0, Some(20)).short(), "bigint");
        assert_eq!(serde_json::to_value(of(8, UNSIGNED, 0, Some(20))).unwrap(), serde_json::json!({"kind": "integer", "bits": 64, "unsigned": true, "label": "bigint"}));
        assert_eq!(of(1, 0, 0, Some(1)).short(), "tinyint(1)");
        assert_eq!(of(1, 0, 0, Some(4)).short(), "tinyint");
        assert_eq!(of(13, 0, 0, None).short(), "year");
        assert_eq!(of(254, ENUM, 255, None).short(), "enum");
        assert_eq!(of(254, SET, 255, None).short(), "set{string}");
        assert_eq!(serde_json::to_value(enumeration(labels("enum('x','y')"))).unwrap(), serde_json::json!({"kind": "enum", "type": {"kind": "string"}, "values": [{"value": "x"}, {"value": "y"}], "label": "enum"}));
        assert_eq!(serde_json::to_value(set_of(labels("set('a','b')"))).unwrap(), serde_json::json!({"kind": "array", "distinct": true, "element": {"type": {"kind": "enum", "type": {"kind": "string"}, "values": [{"value": "a"}, {"value": "b"}]}}, "label": "set"}));
        assert_eq!(of(253, 0, BINARY, None).short(), "varbinary");
        assert_eq!(of(16, 0, 0, Some(7)).short(), "bit(boolean[7])");
        assert_eq!(unflagged(of(1, UNSIGNED, 0, Some(1))).short(), "tinyint");
        assert_eq!(unflagged(of(16, 0, 0, Some(1))).short(), "bit(boolean[])");
        assert_eq!(of(7, 0, 0, None).kind.name(), "instant");
        assert_eq!(of(12, 0, 0, None).kind.name(), "datetime");
        // A DATE and a DATETIME hold year 0000, which the default sql_mode takes.
        assert_eq!(serde_json::to_value(of(10, 0, 0, None)).unwrap(), serde_json::json!({"kind": "date", "min": "0000-01-01", "label": "date"}));
        assert_eq!(serde_json::to_value(of(12, 0, 0, None)).unwrap()["min"], "0000-01-01T00:00:00");
        assert_eq!(of(247, 0, 255, None).short(), "enum");
        assert_eq!(of(248, 0, 255, None).short(), "set{string}");
        assert_eq!(of(247, 0, BINARY, None).short(), "varbinary");
        assert_eq!(of(248, 0, BINARY, None).short(), "varbinary");
        assert_eq!(of(254, ENUM, BINARY, None).short(), "varbinary");
        assert_eq!(of(254, SET, BINARY, None).short(), "varbinary");
        assert_eq!(of(254, 0, BINARY, None).short(), "binary");
        // Every type code a server sends a client (`enum_field_types` in MySQL's
        // include/field_types.h, but for NULL's and those only the server and replication use) is
        // a type of its values, in a text and in a binary character set.
        for code in (0..=16).filter(|&c| c != 6).chain([242]).chain(245..=255) {
            for charset in [255, BINARY] {
                let ty = of(code, 0, charset, Some(5));
                assert!(!matches!(ty.kind, Kind::Unknown), "{code} in {charset} is unknown");
                ty.check().unwrap_or_else(|e| panic!("{code}: {e}"));
            }
        }
    }

    /// Each column as MySQL 8.4.11's prepare reports it, sent as utf8mb4 (collation 255): its
    /// protocol type, flags, character set, length and decimals.
    #[test]
    fn a_tables_column_is_narrowed_by_its_definition() {
        let column = |r#type: u32, flags: u32, charset: u32, length: u32, decimals: u32| MysqlColumn { name: "c".into(), r#type, flags, charset, length: Some(length), decimals: Some(decimals), schema: Some("app".into()), org_table: Some("t".into()), org_name: Some("c".into()) };
        let typed = |c: MysqlColumn, charset: Option<&str>| serde_json::to_value(declared(of(c.r#type, c.flags, c.charset, c.length), &c, charset)).unwrap();
        let (mb4, none) = (Some("utf8mb4"), None);
        // varchar(20) and char(5), whatever character set they are stored in; utf8mb3 and latin1 sent as themselves.
        assert_eq!(typed(column(253, 0, 255, 80, 0), mb4), serde_json::json!({"kind": "string", "size": {"max": 20}, "label": "varchar"}));
        assert_eq!(typed(column(254, 0, 255, 20, 0), mb4), serde_json::json!({"kind": "string", "size": {"max": 5}, "label": "char"}));
        assert_eq!(typed(column(253, 0, 33, 60, 0), none)["size"], serde_json::json!({"max": 20}));
        assert_eq!(typed(column(253, 0, 8, 20, 0), none)["size"], serde_json::json!({"max": 20}));
        // The character set a column stores names the characters it holds: ascii and latin1 by
        // their character sets, utf8mb3 by its code points, and a set the format names none for not at all.
        assert_eq!(typed(column(253, 0, 255, 80, 0), Some("ascii")), serde_json::json!({"kind": "string", "encoding": "US-ASCII", "size": {"max": 20}, "label": "varchar"}));
        assert_eq!(typed(column(253, 0, 255, 80, 0), Some("latin1"))["encoding"], "windows-1252");
        assert_eq!(typed(column(253, 0, 255, 80, 0), Some("utf8mb3")), serde_json::json!({"kind": "string", "code_points": [[0, 65535]], "size": {"max": 20}, "label": "varchar"}));
        assert_eq!(typed(column(253, 0, 255, 80, 0), Some("armscii8")), typed(column(253, 0, 255, 80, 0), mb4));
        // A length no character set's width divides, or a character set MySQL does not number, says nothing.
        assert_eq!(typed(column(253, 0, 255, 81, 0), mb4).get("size"), None);
        assert_eq!(typed(column(253, 0, 2047, 80, 0), mb4).get("size"), None);
        // TINYTEXT, TEXT, MEDIUMTEXT and LONGTEXT: bytes of the character set the column stores,
        // which a single-byte set counts in characters too, and code points where it is unknown.
        assert_eq!(typed(column(252, 16, 255, 262_140, 0), mb4), serde_json::json!({"kind": "string", "encoding": "UTF-8", "size": {"unit": "byte", "max": 65535}, "label": "text"}));
        assert_eq!(typed(column(252, 16, 255, 262_140, 0), Some("utf8mb3")), serde_json::json!({"kind": "string", "encoding": "UTF-8", "code_points": [[0, 65535]], "size": {"unit": "byte", "max": 65535}, "label": "text"}));
        assert_eq!(typed(column(252, 16, 255, 262_140, 0), Some("latin1")), serde_json::json!({"kind": "string", "encoding": "windows-1252", "size": {"max": 65535}, "label": "text"}));
        assert_eq!(typed(column(252, 16, 255, 262_140, 0), none)["size"], serde_json::json!({"max": 65535}));
        assert_eq!(typed(column(252, 16, 255, 1020, 0), mb4)["size"]["max"], 255);
        assert_eq!(typed(column(252, 16, 255, 67_108_860, 0), mb4)["size"]["max"], 16_777_215);
        assert_eq!(typed(column(252, 16, 255, u32::MAX, 0), none)["size"]["max"], 4_294_967_295u64);
        // A utf16 or utf32 TEXT sent as utf8mb4, and a TEXT sent as latin1.
        assert_eq!(typed(column(252, 16, 255, 131_068, 0), Some("utf16")), serde_json::json!({"kind": "string", "encoding": "UTF-16", "size": {"unit": "byte", "max": 65535}, "label": "text"}));
        assert_eq!(typed(column(252, 16, 255, 65_532, 0), Some("utf32"))["size"]["max"], 65535);
        assert_eq!(typed(column(252, 16, 8, 65_535, 0), Some("latin1"))["size"]["max"], 65535);
        // binary(3), varbinary(8), and the four BLOBs.
        assert_eq!(typed(column(254, 128, BINARY, 3, 0), None), serde_json::json!({"kind": "bytes", "size": {"exact": 3}, "label": "binary"}));
        assert_eq!(typed(column(253, 128, BINARY, 8, 0), None), serde_json::json!({"kind": "bytes", "size": {"max": 8}, "label": "varbinary"}));
        for (length, max) in [(255, 255u64), (65_535, 65_535), (16_777_215, 16_777_215), (u32::MAX, 4_294_967_295)] {
            assert_eq!(typed(column(252, 144, BINARY, length, 0), None)["size"], serde_json::json!({"max": max}));
        }
        // decimal(10,2), decimal(5,5), decimal(65,30), decimal(6,3) unsigned and decimal(1) unsigned.
        let decimal = |length: u32, decimals: u32, flags: u32| {
            let t = typed(column(246, flags, BINARY, length, decimals), None);
            (t["precision"].as_u64(), t["min_scale"].as_i64(), t["max_scale"].as_i64())
        };
        assert_eq!(decimal(12, 2, 0), (Some(10), Some(2), Some(2)));
        assert_eq!(decimal(7, 5, 0), (Some(5), Some(5), Some(5)));
        assert_eq!(decimal(67, 30, 0), (Some(65), Some(30), Some(30)));
        assert_eq!(decimal(7, 3, UNSIGNED), (Some(6), Some(3), Some(3)));
        assert_eq!(decimal(1, 0, UNSIGNED), (Some(1), Some(0), Some(0)));
        assert_eq!(typed(column(246, 0, BINARY, 12, 2), None), serde_json::json!({"kind": "decimal", "precision": 10, "min_scale": 2, "max_scale": 2, "label": "decimal"}));
        // datetime(3), datetime, timestamp(3), timestamp(0) and time(4).
        assert_eq!(typed(column(12, 128, BINARY, 23, 3), None), serde_json::json!({"kind": "datetime", "tick": "1/1000", "min": "0000-01-01T00:00:00", "label": "datetime"}));
        assert_eq!(typed(column(12, 128, BINARY, 19, 0), None)["tick"], "1");
        assert_eq!(typed(column(7, 128, BINARY, 23, 3), None), serde_json::json!({"kind": "instant", "tick": "1/1000", "min": "1970-01-01T00:00:01Z", "max": "2038-01-19T03:14:07.999Z", "label": "timestamp"}));
        assert_eq!(typed(column(7, 128, BINARY, 19, 0), None)["max"], "2038-01-19T03:14:07Z");
        assert_eq!(typed(column(11, 128, BINARY, 15, 4), None), serde_json::json!({"kind": "duration", "max": "PT838H59M59S", "tick": "1/10000", "label": "time"}));
        // An expression's time ticks as a column's does: greatest(at_ms, at), whose length is no bound, and one that may be text, whose decimals are none.
        let computed = |c: MysqlColumn| serde_json::to_value(timed(of(c.r#type, c.flags, c.charset, c.length), &c)).unwrap();
        assert_eq!(computed(column(12, 128, BINARY, 92, 3))["tick"], "1/1000");
        assert_eq!(computed(column(12, 128, BINARY, 92, 31))["tick"], "1/1000000");
        assert_eq!(computed(column(253, 0, 255, 80, 3)), serde_json::json!({"kind": "string", "label": "varchar"}));
        // A YEAR column holds 0 and 1901 to 2155.
        assert_eq!(typed(column(13, 96, BINARY, 4, 0), None), serde_json::json!({"kind": "integer", "bits": 16, "min": "0", "max": "2155", "label": "year"}));
        // A type that takes no modifier, an ENUM, a SET and a FLOAT(7,2) among them, keeps its type.
        for c in [column(3, 0, BINARY, 11, 0), column(254, 256, 255, 8, 0), column(254, 2048, 255, 16, 0), column(4, 0, BINARY, 7, 2), column(10, 128, BINARY, 10, 0)] {
            assert_eq!(declared(of(c.r#type, c.flags, c.charset, c.length), &c, None), of(c.r#type, c.flags, c.charset, c.length));
        }
        // A host that sends no length or no decimals leaves the type as the protocol's code says it.
        let bare = MysqlColumn { length: None, decimals: None, ..column(246, 0, BINARY, 12, 2) };
        assert_eq!(declared(decimal_type(), &bare, None), decimal_type());
        let bare = MysqlColumn { length: None, decimals: None, ..column(12, 0, BINARY, 23, 3) };
        assert_eq!(declared(datetime(), &bare, None), datetime());
        for c in [column(253, 0, 255, 80, 0), column(252, 16, 255, 262_140, 0), column(254, 128, BINARY, 3, 0), column(246, 0, BINARY, 12, 2), column(7, 0, BINARY, 23, 3), column(11, 0, BINARY, 15, 4)] {
            declared(of(c.r#type, c.flags, c.charset, c.length), &c, Some("utf8mb4")).check().unwrap();
        }
    }

    fn decimal_type() -> Type {
        decimal()
    }

    #[test]
    fn an_enums_and_a_sets_labels_are_read_from_the_column_type_the_catalog_writes() {
        assert_eq!(labels("enum('it''s','a\\\\b','x,y','\u{dc}n\u{ef}','')"), Some(vec!["it's".to_string(), "a\\b".into(), "x,y".into(), "\u{dc}n\u{ef}".into(), "".into()]));
        assert_eq!(labels("set('a','b c')"), Some(vec!["a".to_string(), "b c".into()]));
        // A line feed, a carriage return and a NUL as 8.4.11 writes them; a tab and 0x1A it writes as they are.
        assert_eq!(labels("enum('a\\nb','cr\\rx','n\\0ul','t\tab','z\u{1a}z')"), Some(vec!["a\nb".to_string(), "cr\rx".into(), "n\0ul".into(), "t\tab".into(), "z\u{1a}z".into()]));
        assert_eq!(labels("varchar(10)"), None);
        assert_eq!(labels("enum('a'"), None);
    }

    #[test]
    fn a_placeholder_widens_a_number_to_what_the_execution_binds() {
        assert_eq!(widened(&of(3, 0, 0, None), false).unwrap().short(), "int | bigint | double | decimal");
        assert_eq!(widened(&bigint(), true).unwrap().short(), "bigint | double | decimal | string");
        assert_eq!(widened(&date(), false).unwrap().short(), "string | date | datetime | time");
        assert!(widened(&Type::string(), false).is_none());
    }

    #[test]
    fn a_spatial_columns_shape_and_srid_are_read_from_its_definition() {
        let geometry = |data_type: &str, srid: Option<i64>| match spatial(data_type, srid).map(|t| (t.label, t.kind)) {
            Some((label, Kind::Geometry(g))) => Some((label.unwrap_or_default(), g.subtype, g.srid)),
            _ => None,
        };
        assert_eq!(geometry("point", Some(4326)), Some(("point".to_string(), Some(GeometrySubtype::Point), Some(4326))));
        assert_eq!(geometry("geometry", None), Some(("geometry".to_string(), None, None)));
        assert_eq!(geometry("geomcollection", Some(0)), Some(("geomcollection".to_string(), None, Some(0))));
        assert_eq!(geometry("multipolygon", None), Some(("multipolygon".to_string(), Some(GeometrySubtype::Multipolygon), None)));
        assert_eq!(geometry("varchar", None), None);
    }
}
