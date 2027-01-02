package matrix

import (
	"cmp"
	"fmt"
	"math"
	"net/netip"
	"reflect"
	"strconv"
	"strings"
	"time"
)

var clickhouse = &Dialect{
	Name: "clickhouse", Written: "toString(%s)", Modes: []string{"native", "http"}, Tables: clickhouseTables, Own: clickhouseOwn,
	Cases: []Case{
		{"int8", "", "Int8", []string{"-128", "127", "0"}},
		{"int16", "", "Int16", []string{"-32768", "32767"}},
		{"int32", "", "Int32", []string{"-2147483648", "2147483647"}},
		{"int64", "", "Int64", []string{"'-9223372036854775808'", "'9223372036854775807'"}},
		{"int128", "", "Int128", []string{"'-170141183460469231731687303715884105728'", "'170141183460469231731687303715884105727'", "'-1'"}},
		{"int256", "", "Int256", []string{"'-57896044618658097711785492504343953926634992332820282019728792003956564819968'", "'57896044618658097711785492504343953926634992332820282019728792003956564819967'", "'0'"}},
		{"uint8", "", "UInt8", []string{"0", "255"}},
		{"uint16", "", "UInt16", []string{"65535"}},
		{"uint32", "", "UInt32", []string{"4294967295"}},
		{"uint64", "", "UInt64", []string{"18446744073709551615", "0"}},
		{"uint128", "", "UInt128", []string{"'340282366920938463463374607431768211455'", "'0'"}},
		{"uint256", "", "UInt256", []string{"'115792089237316195423570985008687907853269984665640564039457584007913129639935'", "'18446744073709551616'"}},
		{"float32", "float", "Float32", []string{"0.1", "3.4028235e38", "'-0'", "1e-45", "nan", "-inf"}},
		{"float64", "float", "Float64", []string{"0.1", "1.7976931348623157e308", "'-0'", "5e-324", "nan", "inf"}},
		{"bfloat16", "float", "BFloat16", []string{"0.1", "'-0'", "3e38", "nan"}},
		{"decimal32", "decimal", "Decimal(9, 2)", []string{"'0'", "'-9999999.99'", "'1.5'"}},
		{"decimal64", "decimal", "Decimal(18, 18)", []string{"'0.000000000000000001'", "'-0.999999999999999999'"}},
		{"decimal128", "decimal", "Decimal(38, 10)", []string{"'9999999999999999999999999999.9999999999'", "'-1.5'"}},
		{"decimal256", "decimal", "Decimal(76, 0)", []string{"'-9999999999999999999999999999999999999999999999999999999999999999999999999999'", "'100'"}},
		{"bools", "", "Bool", []string{"true", "false"}},
		{"strings", "", "String", []string{`'it\'s "\\N", \\ \t\n\r\0\b\f\x01\x7f{a}[b](c)'`, "''", "'NULL'", "'日本\u00a0'", `'\xff\xfe\x80'`, "' '"}},
		{"fixed", "", "FixedString(4)", []string{`'ab'`, `'\'\\\0\xff'`, `''`}},
		{"uuids", "", "UUID", []string{"'6f9619ff-8b86-d011-b42d-00c04fc964ff'", "'00000000-0000-0000-0000-000000000000'"}},
		{"ipv4", "", "IPv4", []string{"'203.0.113.7'", "'0.0.0.0'", "'255.255.255.255'"}},
		{"ipv6", "", "IPv6", []string{"'2001:db8::1'", "'::ffff:1.2.3.4'", "'::'", "'::1.2.3.4'"}},
		{"dates", "", "Date", []string{"'2026-03-08'", "'1970-01-01'", "'2149-06-06'"}},
		{"date32", "", "Date32", []string{"'2026-11-01'", "'1900-01-01'", "'2299-12-31'", "'0001-01-01'", "'9999-12-31'", "'1969-12-31'", "'1883-11-18'"}},
		{"datetime", "", "DateTime('UTC')", []string{"0", "4294967295", "1793511000"}},
		{"newyork", "", "DateTime('America/New_York')", []string{"1793511000", "1793514600", "1"}},
		{"session", "", "DateTime", []string{"1793511000", "99"}},
		{"datetime64_0", "", "DateTime64(0, 'UTC')", []string{"'2026-02-03 04:05:06'", "'1969-12-31 23:59:59'", "'1900-01-01 00:00:00'", "'2299-12-31 23:59:59'", "'9999-12-31 23:59:59'"}},
		{"datetime64_3", "", "DateTime64(3, 'UTC')", []string{"'2026-02-03 04:05:06.123'", "'1969-12-31 23:59:59.001'", "'1969-12-31 23:59:58.999'", "'1900-01-01 00:00:00.000'", "'2299-12-31 23:59:59.999'", "'0001-01-01 00:00:00.001'", "'9999-12-31 23:59:59.999'", "'1677-09-21 00:12:43.144'", "'1970-01-01 00:33:44.126'"}},
		{"datetime64_1", "", "DateTime64(1, 'UTC')", []string{"'1970-01-01 00:33:44.5'", "'1970-01-01 00:00:00.1'"}},
		{"datetime64_5", "", "DateTime64(5, 'UTC')", []string{"'1970-01-01 00:33:44.12625'", "'1969-12-31 23:26:15.87375'", "'2026-02-03 04:05:06.12345'"}},
		{"datetime64_6", "", "DateTime64(6, 'America/New_York')", []string{"'2026-02-03 04:05:06.123456'", "'1969-12-31 18:59:59.500000'", "'2299-12-31 18:59:59.999999'"}},
		{"datetime64_7", "", "DateTime64(7, 'UTC')", []string{"'2026-02-03 04:05:06.1234567'", "'1900-01-01 00:00:00.0000001'", "'2299-12-31 23:59:59.9999999'"}},
		{"datetime64_8", "", "DateTime64(8, 'UTC')", []string{"'2026-02-03 04:05:06.12345678'", "'2299-12-31 23:59:59.99999999'", "'1969-07-20 20:17:40.00000001'"}},
		{"datetime64_9", "", "DateTime64(9, 'UTC')", []string{"'2026-02-03 04:05:06.123456789'", "'1969-12-31 23:59:59.999999999'", "'2262-04-11 23:47:16.854775807'", "'1900-01-01 00:00:00.000000001'"}},
		{"times", "", "DateTime64(3)", []string{"'2026-02-03 04:05:06.123'"}},
		{"enum8", "", `Enum8('it\'s "a", \\b' = -128, 'NULL' = 0, '' = 1, 'é' = 127)`, []string{`'it\'s "a", \\b'`, "'NULL'", "''", "'é'"}},
		{"enum16", "", "Enum16('a' = -32768, '1' = 32767)", []string{"'a'", "'1'"}},
		{"point", "geometry", "Point", []string{"(0.1, -1e300)", "(-0., 0)"}},
		{"ring", "geometry", "Ring", []string{"[(1, 2), (3, 4)]", "[]"}},
		{"line", "geometry", "LineString", []string{"[(1, 2), (3, 4)]", "[]"}},
		{"lines", "geometry", "MultiLineString", []string{"[[(1, 2), (3, 4)], []]", "[]"}},
		{"polygon", "geometry", "Polygon", []string{"[[(1, 2), (3, 4)], [(5, 6)]]", "[]"}},
		{"polygons", "geometry", "MultiPolygon", []string{"[[[(1, 2), (3, 4)]], [], [[]]]", "[]"}},
	},
	Codecs: []Codecs{
		{Name: "defaults"},
		{"library", map[string]string{"decimal": "string", "uuid": "uuid.UUID", "date": civil + "Date"}, ""},
		{"plain", map[string]string{"decimal": "float64", "date": "string", "instant": "string"}, ""},
	},
	Literal: written,
	Text: func(_ Case, column string) string {
		if column == "vr" {
			column = "vr, variantType(vr)"
		}
		if slot := clickhouseSlots[column]; slot != "" {
			column = slot
		}
		return "toString(tuple(" + column + "))"
	},
	Places: func(c Case) []Place {
		var places []Place
		for _, p := range clickhousePlaces(c) {
			given, stored := "{v:"+p.typ+"}", "out_"+c.Name+"."+p.column
			if p.given != "" {
				given = p.given
			}
			places = append(places, Place{p.name, fmt.Sprintf("select id, %s as v from in_%s where id = {id:UInt32} limit 1", cmp.Or(clickhouseRead[p.column], p.column), c.Name),
				fmt.Sprintf("insert into out_%s (id, %s) select {id:UInt32}, %s", c.Name, p.column, given), p.column, stored, ""})
		}
		n := c.Name
		values := fmt.Sprintf("insert into out_%s (id, v) values ({id:UInt32}, {v:%s})", n, c.Type)
		equal, among := fmt.Sprintf("v = {v:%s}", c.Type), fmt.Sprintf("v in {v:Array(%s)}", c.Type)
		if c.Kind == "float" {
			// No NaN equals itself.
			equal, among = fmt.Sprintf("(v = {v:%s} or isNaN({v:%[1]s}) and isNaN(v))", c.Type), "("+among+" or isNaN(v))"
		}
		read := places[0].Read
		places = append(places, Place{"values", read, values, "v", "out_" + n + ".v", ""},
			Place{"rows", fmt.Sprintf("select id, v, a from in_%s where id = {id:UInt32} limit 1", n), fmt.Sprintf("insert into out_%s (id, v, a) select r.id, r.v, r.a from (select arrayJoin({p:Array(Tuple(id UInt32, v %s, a Array(%[2]s)))}) as r)", n, c.Type), "v, a", "out_" + n + ".v, a", ""},
			Place{"compared", read, fmt.Sprintf("insert into out_%s (id, v) select id, v from in_%[1]s where id = {id:UInt32} and %s", n, equal), "v", "out_" + n + ".v", ""},
			Place{"any", fmt.Sprintf("select id, a as v from in_%s where id = {id:UInt32} limit 1", n), fmt.Sprintf("insert into out_%s (id, v) select id, v from in_%[1]s where id = {id:UInt32} and %s", n, among), "v", "out_" + n + ".v", ""})
		return places
	},
}

// clickhouseSlots are the columns whose text is taken in one order, whatever order a Map's entries were given in.
var clickhouseSlots = map[string]string{"m": "mapSort(m)", "ma": "mapSort(ma)", "ml": "mapSort(ml)", "mt": "mapSort(mt)", "k": "mapSort(k)"}

// clickhousePlace is a column of a case's tables: its type, what a row holds in it, of the row's own value x and of the
// first row's, f, and how a parameter is given to it where that isn't as its own type.
type clickhousePlace struct{ name, column, typ, holds, given string }

// clickhouseRead is what a read selects of a column that can't be read as it is.
var clickhouseRead = map[string]string{"nt": "assumeNotNull(nt)"}

func clickhousePlaces(c Case) []clickhousePlace {
	t, null, none := c.Type, "Nullable("+c.Type+")", "null"
	if c.Kind == "geometry" {
		// Which no Nullable holds.
		null, none = t, "f"
	}
	places := []clickhousePlace{
		{"column", "v", t, "x", ""},
		{"nullable", "w", null, "if(i = 1, " + none + ", x)", ""},
		{"array", "a", "Array(" + t + ")", "[x, f]", ""},
		{"nulls", "an", "Array(" + null + ")", "[x, " + none + ", f]", ""},
		{"dimensions", "d", "Array(Array(" + t + "))", "[[x, f], [], [f]]", ""},
		{"tuple", "t", "Tuple(x " + t + ", n " + null + ", `y z` Array(" + null + "))", "(x, " + none + ", [x, " + none + "])", ""},
		{"tuples", "ta", "Array(Tuple(x " + t + ", y Array(" + t + "), z Tuple(q " + null + ")))", "[(x, [f, x], tuple(x)), (f, [], tuple(" + none + "))]", ""},
		{"unnamed", "u", "Tuple(" + t + ", " + null + ", Array(" + t + "))", "(x, x, [f, x])", ""},
		{"unnameds", "ua", "Array(Tuple(" + t + ", " + null + "))", "[(x, f), (f, " + none + ")]", ""},
		{"map", "m", "Map(String, " + t + ")", "map('k', x, '', f)", ""},
		{"maps", "ma", "Map(UInt8, Array(" + null + "))", "map(1, [x, " + none + "], 0, [])", ""},
		{"maplists", "ml", "Map(String, Array(Array(" + t + ")))", "map('k', [[x, f], []])", ""},
		{"unnamedlists", "ul", "Tuple(UInt8, Array(Array(" + t + ")))", "(1, [[x, f], []])", ""},
		{"maptuples", "mt", "Map(String, Tuple(x " + t + ", n " + null + "))", "map('k', (x, x), '', (f, " + none + "))", ""},
	}
	if c.Kind == "geometry" {
		return places
	}
	other := "UUID"
	if t == other {
		other = "String"
	}
	places = append(places,
		clickhousePlace{"key", "k", "Map(" + t + ", UInt8)", "map(x, 1)", ""},
		clickhousePlace{"variant", "vr", "Variant(" + t + ", " + other + ")", "x::Variant(" + t + ")", "{v:" + t + "}::Variant(" + t + ")::Variant(" + t + ", " + other + ")"},
		clickhousePlace{"simple", "sa", "SimpleAggregateFunction(any, " + t + ")", "x", "{v:" + t + "}"},
		clickhousePlace{"variants", "va", "Array(Variant(" + t + ", " + other + "))", "[x::Variant(" + t + "), null]", "arrayMap(e -> e::Variant(" + t + ")::Variant(" + t + ", " + other + "), {v:Array(" + null + ")})"},
		clickhousePlace{"nulltuple", "nt", "Nullable(Tuple(x " + t + "))", "tuple(x)", ""})
	if !strings.HasPrefix(t, "Decimal") && !strings.HasPrefix(t, "DateTime64") && !strings.HasPrefix(t, "Enum") {
		places = append(places,
			clickhousePlace{"low", "l", "LowCardinality(" + t + ")", "x", "{v:" + t + "}"},
			clickhousePlace{"lows", "la", "Array(LowCardinality(" + null + "))", "[x, null, f]", "{v:Array(" + null + ")}"})
	}
	return places
}

// clickhouseTables makes a case's tables: in_ holds its values, each its own row, and the statements write to out_.
func clickhouseTables(c Case) []string {
	var columns, holds []string
	for _, p := range clickhousePlaces(c) {
		columns = append(columns, p.column+" "+p.typ)
		holds = append(holds, "cast("+p.holds+" as "+p.typ+")")
	}
	const settings = " settings allow_suspicious_low_cardinality_types = 1, allow_suspicious_variant_types = 1, allow_experimental_nullable_tuple_type = 1"
	var out []string
	for _, table := range []string{"in_", "out_"} {
		out = append(out, fmt.Sprintf("create table %s%s (id UInt32, %s) engine = Memory%s", table, c.Name, strings.Join(columns, ", "), settings))
	}
	for i, v := range c.Values {
		out = append(out, fmt.Sprintf("insert into in_%s with cast(%s as %s) as x, cast(%s as %[3]s) as f, %[5]d as i select %d, %s%s", c.Name, v, c.Type, c.Values[0], i, i+1, strings.Join(holds, ", "), settings))
	}
	return out
}

// clickhouseOwn says how a value read differs from its column's text.
func clickhouseOwn(c Case, v reflect.Value, text func(string) (string, error)) error {
	if c.Kind == "geometry" {
		return nil
	}
	column, own := "toString(tuple(v))", fmt.Sprint(v)
	x, ok := v.Interface().(time.Time)
	if strings.HasPrefix(c.Type, "DateTime") && !ok {
		// Its text in ISO 8601, in UTC.
		at, err := time.Parse("2006-01-02T15:04:05Z", own)
		if err != nil {
			return err
		}
		x, ok = at, true
	}
	if ok {
		own = x.Format(time.DateOnly)
		if strings.HasPrefix(c.Type, "DateTime") {
			// No text of the server's but one in UTC says the second before 1970 right.
			column, own = "toString(tuple(toTimeZone(v, 'UTC')))", x.Format("2006-01-02 15:04:05.999999999")
		}
		if x.Location() != time.UTC {
			own += " in " + x.Location().String()
		}
	}
	want, err := text(column)
	want = strings.TrimSuffix(strings.TrimPrefix(want, "("), ")")
	if strings.HasPrefix(want, "'") {
		want = clickhouseEscapes.Replace(want[1 : len(want)-1])
	}
	same := own == want || trimmed(own) == trimmed(want)
	switch x := v.Interface().(type) {
	case float32:
		f, _ := strconv.ParseFloat(want, 32)
		same = math.Float32bits(float32(f)) == math.Float32bits(x) || f != f && x != x
	case float64:
		f, _ := strconv.ParseFloat(want, 64)
		same = math.Float64bits(f) == math.Float64bits(x) || f != f && x != x
	case netip.Addr:
		same = netip.MustParseAddr(want) == x
	}
	if err != nil || !same {
		return fmt.Errorf("read as %s, not %s, %v", own, want, err)
	}
	return nil
}

var clickhouseEscapes = strings.NewReplacer(`\\`, `\`, `\'`, "'", `\t`, "\t", `\n`, "\n", `\r`, "\r", `\0`, "\x00", `\b`, "\b", `\f`, "\f")
