// The values rust/matrix/matrix.ts sends through Reylo's Rust: for each type, the ones at its edges and the
// ones a Rust type is known to lack, each as the database's own text or SQL.

/** How the Rust value `v` a column gave goes into a parameter of its type, where that isn't `v.clone()`, and into
 * one a condition compares with the column (`where`), where that is of another type. */
export type Pass = { param?: string; member?: string; element?: string; built?: string; where?: string };
/**
 * A type and its values. `check` is its column's, `text` the text MySQL compares two values of it by, and
 * `without` the places SQLite takes the value as plain text, which says nothing of its type, and `shown` what each
 * Rust value prints where that is every place. `through` is an expression over the column `v` that Rust has a type
 * for where it has none for the column. A `schemaless` one is JSON of no known shape, whose numbers serde_json
 * reads as an `f64` and whose text it writes its own way. One with `from` is read from a column of that wider type
 * and written where the statement says `type`: `within` is what each value is there, or nothing where it is refused.
 *
 * Inside JSON the statement builds, a value is the column's, but where `built` says it is its name (`text`) or its
 * GeoJSON (`geojson`), and `kept` is SQL over the column for a value the
 * database itself writes otherwise there, `{json}` the kind of JSON.
 */
export type Case = { type: string; values: string[]; pass?: Pass; check?: string; text?: string; without?: ("param" | "member" | "cast")[]; shown?: string[]; through?: string; schemaless?: true; from?: string; within?: string[]; built?: "text" | "geojson"; kept?: string };

const everyByte = Array.from({ length: 256 }, (_, i) => i.toString(16).padStart(2, "0")).join("");
/** Text is borrowed in a parameter, and owned in a row. */
const text: Pass = { param: "&v" };
/** Each statement has an enum of its own. */
const cast: Pass = { param: "Enum::cast(v)", member: "Enum::cast(v)", element: "Enum::cast(v)" };
/** A set is a list of them. */
const casts: Pass = { param: "v.iter().map(|&v| Enum::cast(v)).collect()", member: "v.iter().map(|&v| Enum::cast(v)).collect()" };
/** A set whose labels MySQL's catalog hides is a list of text, and a parameter of it text. A row's column list says them. */
const hidden: Pass = { param: '&v.join(",")', member: "v.iter().map(|v| Enum::from_label(v).unwrap()).collect()" };
/** The statement reads the parameter as text, whatever the column it came from lists. */
const label: Pass = { param: "Enum::label(v)", member: "Enum::label(v).to_string()" };

export const postgres: Record<string, Case> = {
  numeric: { type: "numeric", values: ["0", "-0.10", "1234567890123456.123456789012", "79228162514264337593543950335", "79228162514264337593543950336", "1e-28", "1e-29", "0.1234567890123456789012345678", "0.12345678901234567890123456789", "1.500", "NaN", "Infinity", "-Infinity", "1e400"] },
  numeric_10_2: { type: "numeric(10,2)", values: ["0.10", "-99999999.99"] },
  money: { type: "money", values: ["0", "-92233720368547758.08", "92233720368547758.07", "12.34"] },
  uuid: { type: "uuid", values: ["00000000-0000-0000-0000-000000000000", "ffffffff-ffff-ffff-ffff-ffffffffffff"] },
  date: { type: "date", values: ["2026-12-29", "0001-01-01", "0001-12-31 BC", "9999-12-31", "10000-01-01", "5874897-12-31", "4713-01-01 BC", "infinity", "-infinity"] },
  time: { type: "time", values: ["00:00", "23:59:59.999999", "24:00:00", "12:34:56.000001"] },
  time_3: { type: "time(3)", values: ["23:59:59.999"] },
  timetz: { type: "timetz", values: ["12:00+02", "00:00+15:59:59", "23:59:59.999999-15:59", "24:00:00+00"] },
  timestamp: { type: "timestamp", values: ["2026-12-29 12:00:00.000001", "2026-03-08 02:30:00", "1999-12-31 23:59:59.999999", "0001-01-01 00:00:00 BC", "9999-12-31 23:59:59.999999", "10000-01-01", "294276-12-31 23:59:59.999999", "4713-01-01 BC", "infinity", "-infinity"] },
  timestamptz: { type: "timestamptz", values: ["2026-12-29 12:00:00.000001+05:30", "2026-11-01 01:30:00-04", "2026-11-01 01:30:00-05", "1999-12-31 23:59:59.999999+00", "0001-01-01 00:00:00+00 BC", "9999-12-30 21:59:59.999999+00", "9999-12-31 23:59:59.999999+00", "10000-01-01+00", "294276-12-31 23:59:59.999999+00", "infinity", "-infinity"] },
  interval: { type: "interval", values: ["0", "1 mon -1 day", "-1 day +01:00", "1 year 2 mons 3 days 04:05:06.789", "-00:00:00.000001", "178000000 years", "-178000000 years", "1 mon", "30 days", "720:00:00", "2562047788:00:54.775807", "infinity", "-infinity"] },
  bytea: { type: "bytea", values: ["\\x", "\\x00ff", `\\x${everyByte}`] },
  inet: { type: "inet", values: ["10.0.0.1", "10.0.0.1/8", "::1", "fe80::1/64", "0.0.0.0/0", "255.255.255.255", "::ffff:10.0.0.1"] },
  cidr: { type: "cidr", values: ["10.0.0.0/8", "2001:db8::/32", "0.0.0.0/0", "::/0", "10.0.0.1/32"] },
  macaddr: { type: "macaddr", values: ["08:00:2b:01:02:03", "ff:ff:ff:ff:ff:ff"] },
  macaddr8: { type: "macaddr8", values: ["08:00:2b:01:02:03:04:05"] },
  vector: { type: "vector", values: ["[1]", "[1,2,3,4,5,6,7,8,9]"] },
  vector_3: { type: "vector(3)", values: ["[1,2.5,-3]", "[0,0,0]", "[3.4028235e+38,1e-45,-0]"] },
  halfvec: { type: "halfvec(3)", values: ["[1,2.5,-3]", "[65504,5.9604645e-08,-0]"] },
  sparsevec: { type: "sparsevec(5)", values: ["{1:1.5,3:-2.5}/5", "{}/5"] },
  bit: { type: "bit(3)", values: ["101", "000"] },
  varbit: { type: "varbit", values: ["", "1", "10101010101", "1111111100000000"] },
  // A jsonb number has no negative zero.
  float4: { type: "float4", kept: "({json}_build_object('v', v)->>'v')::float4", values: ["0", "-0", "NaN", "Infinity", "-Infinity", "1.17549435e-38", "3.4028235e38", "0.1", "1e-45"] },
  float8: { type: "float8", kept: "({json}_build_object('v', v)->>'v')::float8", values: ["0", "-0", "NaN", "Infinity", "-Infinity", "2.2250738585072014e-308", "1.7976931348623157e308", "0.1", "5e-324"] },
  bool: { type: "bool", values: ["true", "false"] },
  int2: { type: "int2", values: ["-32768", "32767"] },
  int4: { type: "int4", values: ["-2147483648", "2147483647"] },
  int8: { type: "int8", values: ["-9223372036854775808", "9223372036854775807"] },
  text: { type: "text", values: ["", "é😀", 'a\nb"c\\d'], pass: text },
  varchar: { type: "varchar(5)", values: ["ab ", ""], pass: text },
  char: { type: "char(5)", values: ["ab", ""], pass: text },
  name: { type: "name", values: ["pg_type", ""], pass: text },
  citext: { type: "citext", values: ["Ada", ""] },
  one_char: { type: '"char"', values: ["a", "", "\\200"] },
  json: { type: "json", values: ["null", '{"a": 1.0}', '{"b":1,"a":2,"a":3}', "12345678901234567890.123", "1e400", '"\\u0000"'], schemaless: true },
  jsonb: { type: "jsonb", values: ["null", '{"a": 1.0}', "12345678901234567890.123", "1e400", "18446744073709551616", '[1,"é"]'], schemaless: true },
  xml: { type: "xml", values: ["<a>é</a>", ""] },
  oid: { type: "oid", values: ["0", "4294967295"] },
  regclass: { type: "regclass", values: ["pg_class"], built: "text" },
  xid: { type: "xid", values: ["4294967295"] },
  xid8: { type: "xid8", values: ["18446744073709551615"] },
  pg_lsn: { type: "pg_lsn", values: ["16/B374D848", "FFFFFFFF/FFFFFFFF"] },
  tid: { type: "tid", values: ["(0,1)", "(4294967295,65535)"] },
  tsvector: { type: "tsvector", values: ["'a':1A 'b':2", ""] },
  tsquery: { type: "tsquery", values: ["'a' & !'b'", ""] },
  jsonpath: { type: "jsonpath", values: ['$."a"[*]'] },
  point: { type: "point", values: ["(1.5,-2)", "(NaN,Infinity)", "(0,-0)"] },
  line: { type: "line", values: ["{1,-1,0}"] },
  lseg: { type: "lseg", values: ["[(0,0),(2,2)]"] },
  box: { type: "box", values: ["(3,4),(1,2)"] },
  path: { type: "path", values: ["[(0,0),(1,1)]", "((0,0),(1,1))"] },
  polygon: { type: "polygon", values: ["((0,0),(1,0),(0,1))"] },
  circle: { type: "circle", values: ["<(1,2),3>"] },
  hstore: { type: "hstore", values: ['"a"=>"1", "b"=>NULL', ""] },
  ltree: { type: "ltree", values: ["Top.Science", ""] },
  lquery: { type: "lquery", values: ["*.a.*"] },
  ltxtquery: { type: "ltxtquery", values: ["a & b"] },
  cube: { type: "cube", values: ["(1, 2),(3, 4)", "(1)", "(1, 2)", "(0),(1)"] },
  geometry: { type: "geometry(Point,4326)", values: ["SRID=4326;POINT(1 2)", "SRID=4326;POINT EMPTY"], built: "geojson" },
  geography: { type: "geography(Point)", values: ["SRID=4326;POINT(1 2)"] },
  int4range: { type: "int4range", values: ["[1,5)", "empty", "(,)", "[,5)", "[1,)"] },
  int8range: { type: "int8range", values: ["[-9223372036854775808,9223372036854775807)"] },
  numrange: { type: "numrange", values: ["[1.5,2.5]", "(0.1,)", "empty", "[1.10,2)"] },
  daterange: { type: "daterange", values: ["[2026-01-01,2026-02-01)", "(,)", "[2026-01-01,infinity)", "empty"] },
  tsrange: { type: "tsrange", values: ["[2026-01-01,2026-02-01]", "[-infinity,infinity]"] },
  tstzrange: { type: "tstzrange", values: ["[2026-01-01 00:00+00,2026-02-01 00:00+00)", "(,2026-01-01 00:00+00)", "empty"] },
  int4multirange: { type: "int4multirange", values: ["{[1,3),[5,8)}", "{}"], through: "array(select unnest(v))", pass: { member: "v.clone().into_iter().flatten().collect()", built: "v.clone()" } },
  tstzmultirange: { type: "tstzmultirange", values: ["{[2026-01-01 00:00+00,2026-02-01 00:00+00),[2027-01-01 00:00+00,)}"], through: "array(select unnest(v))", pass: { member: "v.clone().into_iter().flatten().collect()", built: "v.clone()" } },
  nummultirange: { type: "nummultirange", values: ["{[1.50,2.25],(3,)}"], through: "array(select unnest(v))", pass: { member: "v.clone().into_iter().flatten().collect()", built: "v.clone()" } },
  numeric_domain: { type: "price", values: ["1.50"] },
  timestamptz_domain: { type: "stamp", values: ["2026-02-03 04:05:06+00", "infinity"] },
  interval_domain: { type: "span", values: ["1 day"] },
  inet_domain: { type: "addr", values: ["10.0.0.1/8"] },
  vector_domain: { type: "emb", values: ["[1,2,3]"] },
  int4range_domain: { type: "slot", values: ["[1,3)", "empty"] },
  enum: { type: "mood", values: ["ok", "not ok"], pass: cast },
  text_list: { type: "text", check: "v in ('draft', 'live')", values: ["draft", "live"], pass: label },
  varchar_4: { type: "varchar(4)", from: "text", values: ["ABCD", "ABCD ", "é😀éé", "ABCDE"], within: ["ABCD", "", "é😀éé", ""] },
  char_4: { type: "char(4)", from: "text", values: ["ABCD", "ABCD ", "ABCDE"], within: ["ABCD", "", ""] },
  short_name: { type: "short_name", from: "text", values: ["n".repeat(63), "n".repeat(64)], within: ["n".repeat(63), ""] },
  code_domain: { type: "code", from: "text", values: ["ABCD", "ABCD "], within: ["ABCD", ""] },
  name_63: { type: "name", from: "text", values: ["n".repeat(63), "n".repeat(64), `${"n".repeat(62)}é`], within: ["n".repeat(63), "", ""] },
  one_char_1: { type: '"char"', from: "text", values: ["a", "ab", "é"], within: ["a", "", ""] },
  varbit_3: { type: "varbit(3)", from: "varbit", values: ["101", "1010"], within: ["101", ""] },
  bit_3: { type: "bit(3)", from: "varbit", values: ["101", "1010"], within: ["101", ""] },
  numeric_6_2: { type: "numeric(6,2)", from: "numeric", values: ["1.500", "-9999.99", "1.505", "-0.001", "10000", "9999.995"], within: ["1.50", "-9999.99", "", "", "", ""] },
  numeric_3_0: { type: "numeric(3)", from: "numeric", values: ["999", "0.5", "1000"], within: ["999", "", ""] },
  numeric_2_4: { type: "numeric(2,4)", from: "numeric", values: ["0.0099", "0.01"], within: ["0.0099", ""] },
  cents_domain: { type: "cents", from: "numeric", values: ["1.5", "1.505"], within: ["1.50", ""] },
  time_0: { type: "time(0)", from: "time", values: ["23:59:59.999999", "12:34:56"], within: ["23:59:59", "12:34:56"] },
  timetz_3: { type: "timetz(3)", from: "timetz", values: ["23:59:59.9996-15:59"], within: ["23:59:59.999-15:59"] },
  timestamp_3: { type: "timestamp(3)", from: "timestamp", values: ["2026-12-31 23:59:59.9996", "1999-12-31 23:59:59.999999", "2026-12-31 23:59:59.5"], within: ["2026-12-31 23:59:59.999", "1999-12-31 23:59:59.999", "2026-12-31 23:59:59.5"] },
  timestamptz_0: { type: "timestamptz(0)", from: "timestamptz", values: ["2026-12-31 23:59:59.5-05", "1969-12-31 18:59:59.999999-05"], within: ["2026-12-31 23:59:59-05", "1969-12-31 18:59:59-05"] },
  interval_3: { type: "interval(3)", from: "interval", values: ["-1 mon -00:00:01.9996", "00:59:59.9996"], within: ["-1 mons -00:00:01.999", "00:59:59.999"] },
  interval_minutes: { type: "interval hour to minute", from: "interval", values: ["01:59:59.9996"], within: ["01:59:00"] },
  second_domain: { type: "second", from: "timestamptz", values: ["2026-12-31 23:59:59.5-05"], within: ["2026-12-31 23:59:59-05"] },
};

/** What the types above need beside the extensions. */
export const postgresTypes = [
  "create type mood as enum ('ok', 'not ok')",
  "create domain price as numeric check (value > 0)",
  "create domain stamp as timestamptz",
  "create domain span as interval",
  "create domain addr as inet",
  "create domain emb as vector(3)",
  "create domain slot as int4range",
  "create domain cents as numeric(6,2)",
  "create domain code as varchar(4)",
  "create domain short_name as name",
  "create domain second as timestamptz(0)",
];

const hex = "hex(v)", number = "v + 0";
export const mysql: Record<string, Case> = {
  decimal: { type: "decimal(65,30)", values: ["'0'", "'-0.1'", "'12345678901234567890123456789012345.123456789012345678901234567890'", "'0.0000000000000000000000000001'", "'0.00000000000000000000000000001'", "'79228162514264337593543950335'"] },
  decimal_10_2: { type: "decimal(10,2)", values: ["'99999999.99'", "'-0.10'"] },
  decimal_unsigned: { type: "decimal(10,2) unsigned", values: ["'0.10'"] },
  date: { type: "date", values: ["'2026-12-29'", "'1000-01-01'", "'9999-12-31'", "'0000-00-00'", "'2026-00-00'", "'0001-01-01'"] },
  datetime: { type: "datetime", values: ["'2026-12-29 12:00:00'"] },
  datetime_6: { type: "datetime(6)", values: ["'2026-12-29 12:00:00.000001'", "'1000-01-01'", "'9999-12-31 23:59:59.999999'", "'0000-00-00 00:00:00'"] },
  timestamp_6: { type: "timestamp(6)", values: ["'1970-01-02 00:00:01'", "'2026-06-15 12:00:00.5'", "'2038-01-18 03:14:07.999999'", "'0000-00-00 00:00:00'"] },
  time: { type: "time", values: ["'-01:02:03'"] },
  // MySQL before 9.5 writes a TIME's hours modulo 32 inside JSON.
  time_6: { type: "time(6)", kept: "cast(json_unquote(json_extract(json_object('v', v), '$.v')) as time(6))", values: ["'838:59:59'", "'-838:59:59'", "'-00:00:00.000001'", "'00:00:00'", "'24:00:00'", "'12:34:56.789012'"] },
  year: { type: "year", values: ["'1901'", "'2155'", "0"], text: number },
  bit_1: { type: "bit(1)", values: ["b'1'", "b'0'"], text: number },
  bit_3: { type: "bit(3)", values: ["b'101'"], text: number },
  bit_64: { type: "bit(64)", values: ["18446744073709551615", "1", "0"], text: number },
  binary: { type: "binary(4)", values: ["x'00ff'", "x'00000000'", "x'deadbeef'"], text: hex },
  varbinary: { type: "varbinary(300)", values: ["x''", "x'00ff10'", `x'${everyByte}'`], text: hex },
  blob: { type: "blob", values: ["x''", "x'ff'"], text: hex },
  set: { type: "set('a','b','c d')", values: ["''", "'a'", "'a,b,c d'"], text: number, pass: casts },
  set_hidden: { type: "set('a','b?')", values: ["''", "'b?'", "'a,b?'"], text: number, pass: hidden },
  enum: { type: "enum('x','y z','')", values: ["'x'", "'y z'", "''"], text: number, pass: cast },
  geometry: { type: "geometry", values: ["st_geomfromtext('POINT(1 2)')", "st_geomfromtext('POINT(1 2)', 4326)"], text: hex, built: "geojson" },
  point: { type: "point", values: ["st_geomfromtext('POINT(1 2)')"], text: hex, built: "geojson" },
  json: { type: "json", values: ["'null'", `'{"a": 1.0}'`, "'12345678901234567890.123'", "'18446744073709551615'", "'1e308'", "json_object('d', cast('1.10' as decimal(10,2)))"], schemaless: true },
  tinyint_1: { type: "tinyint(1)", values: ["0", "1", "5"] },
  tinyint: { type: "tinyint", values: ["-128", "127"] },
  tinyint_unsigned: { type: "tinyint unsigned", values: ["255"] },
  smallint_unsigned: { type: "smallint unsigned", values: ["65535"] },
  mediumint: { type: "mediumint", values: ["-8388608"] },
  mediumint_unsigned: { type: "mediumint unsigned", values: ["16777215"] },
  int_unsigned: { type: "int unsigned", values: ["4294967295"] },
  bigint: { type: "bigint", values: ["-9223372036854775808"] },
  bigint_unsigned: { type: "bigint unsigned", values: ["18446744073709551615"] },
  float: { type: "float", values: ["0.1", "3.4028234663852886e38", "-0e0", "1.1754943508222875e-38", "16777217", "0.90730383", "1.2345679e-9"], text: "cast(v as double)", pass: { where: "f64::from(v)" } },
  double: { type: "double", values: ["0.1", "1.7976931348623157e308", "-0e0", "2.2250738585072014e-308", "0.9073038322028689", "1.2345678901234567e-9", "123456789.12345679"] },
  varchar: { type: "varchar(20)", values: ["''", "'é😀'", "'ab '"], text: hex, pass: text },
  char: { type: "char(5)", values: ["'ab'"], text: hex, pass: text },
  varchar_bin: { type: "varchar(20) collate utf8mb4_bin", values: ["'Ab'"], text: hex, pass: text },
  varchar_latin1: { type: "varchar(20) character set latin1", values: ["'é'"], text: hex, pass: text },
  text_ascii: { type: "text character set ascii", values: ["'ab'"], text: hex, pass: text },
  varchar_4: { type: "varchar(4)", from: "varchar(20)", text: hex, pass: text, values: ["'ABCD'", "'ABCD '", "'é😀éé'", "'ABCDE'"], within: ["41424344", "", "C3A9F09F9880C3A9C3A9", ""] },
  char_4: { type: "char(4)", from: "varchar(20)", text: hex, pass: text, values: ["'ABCD'", "'ABCD '", "'ABCDE'"], within: ["41424344", "", ""] },
  tinytext: { type: "tinytext", from: "text", text: hex, values: ["repeat('a', 255)", "repeat('a', 256)"], within: ["61".repeat(255), ""], without: ["cast"] },
  nvarchar_4: { type: "nvarchar(4)", from: "varchar(20)", text: hex, pass: text, values: ["'ABCD'", "'ABCD '"], within: ["41424344", ""], without: ["cast"] },
  year_any: { type: "year", from: "smallint unsigned", text: number, values: ["1901", "2155", "0", "26", "100", "1900", "2156"], within: ["1901", "2155", "0", "", "", "", ""], without: ["cast"] },
  varbinary_2: { type: "varbinary(2)", from: "varbinary(10)", text: hex, values: ["0x0102", "0x010203", "0x01"], within: ["0102", "", "01"] },
  binary_2: { type: "binary(2)", from: "varbinary(10)", text: hex, values: ["0x0102", "0x010203", "0x01"], within: ["0102", "", ""] },
  decimal_6_2: { type: "decimal(6,2)", from: "decimal(65,30)", values: ["'1.5'", "'-9999.99'", "'1.505'", "'10000'"], within: ["1.50", "-9999.99", "", ""] },
  decimal_bare: { type: "decimal", from: "decimal(65,30)", values: ["'9999999999'", "'0.5'"], within: ["9999999999", ""] },
  datetime_3: { type: "datetime(3)", from: "datetime(6)", values: ["'2026-12-31 23:59:59.9996'", "'1999-12-31 23:59:59.999999'"], within: ["2026-12-31 23:59:59.999", "1999-12-31 23:59:59.999"] },
  // As a member it keeps whole seconds, and as a cast all six digits.
  datetime_bare: { type: "datetime", from: "datetime(6)", values: ["'2026-12-31 23:59:59.9996'"], within: ["2026-12-31 23:59:59"], without: ["cast"] },
  timestamp_3: { type: "timestamp(3)", from: "timestamp(6)", values: ["'2026-12-31 23:59:59.9996'"], within: ["2026-12-31 23:59:59.999"], without: ["cast"] },
  // MySQL reads the text 10:05:20 as a date where it takes it for one.
  time_3: { type: "time(3)", from: "time(6)", values: ["'-23:59:59.9996'", "'-00:00:00.0009'", "'10:05:20'"], within: ["-23:59:59.999", "00:00:00.000", "10:05:20.000"] },
  time_bare: { type: "time", from: "time(6)", values: ["'10:05:20.9'"], within: ["10:05:20"] },
};

export const sqlite: Record<string, Case> = {
  integer: { type: "integer", values: ["-9223372036854775808", "9223372036854775807"] },
  // SQLite before 3.53 writes a REAL's first 15 digits inside JSON.
  real: { type: "real", kept: "json_extract(json_object('v', v), '$.v')", values: ["0.1", "1.7976931348623157e308", "9e999", "-0.0"] },
  text: { type: "text", values: ["''", "'é😀'"], pass: text },
  blob: { type: "blob", values: ["x''", "x'00ff'"] },
  boolean: { type: "boolean", values: ["1", "0", "5", "0.5", "'yes'", "9007199254740993", "1e25"] },
  date: { type: "date", values: ["'2026-12-29'", "'0001-01-01'", "20000", "'nope'"], without: ["param", "member"], shown: ["2026-12-29", "0001-01-01", "", ""] },
  time: { type: "time", values: ["'12:34'", "'23:59:59.999999'", "'24:00:00'"], without: ["param", "member"], shown: ["12:34:00", "23:59:59.999999", ""] },
  datetime: { type: "datetime", values: ["'2026-12-29 12:00:00'", "'2026-12-29T12:00:00.123456Z'", "1797843600"], without: ["param", "member"], shown: ["2026-12-29T12:00:00", "2026-12-29T12:00:00.123456", ""] },
  timestamp: { type: "timestamp", values: ["'2026-12-29 12:00:00'"], without: ["param", "member"], shown: ["2026-12-29T12:00:00"] },
  timestamptz: { type: "timestamptz", values: ["'2026-12-29T18:37:47+01:00'", "'2026-12-29 12:00:00'"], without: ["param", "member"], shown: ["2026-12-29T17:37:47Z", "2026-12-29T12:00:00Z"] },
  uuid_bytes: { type: "uuid", check: "typeof(v) = 'blob'", values: ["x'019a6b2c3d4e7f809a1b2c3d4e5f6071'"], without: ["member"] },
  uuid_text: { type: "uuid", check: "typeof(v) = 'text'", values: ["'019a6b2c-3d4e-7f80-9a1b-2c3d4e5f6071'"], without: ["param", "member"], shown: ["019a6b2c-3d4e-7f80-9a1b-2c3d4e5f6071"] },
  text_list: { type: "text", check: "v in ('a', 'b')", values: ["'a'"], pass: { ...label, param: cast.param } },
  json: { type: "text", check: "json_valid(v)", values: [`'{"a": 1.0}'`], pass: text },
};
