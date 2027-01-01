// Package matrix holds every type of each database, with values that break a careless reader or writer, and
// every place a statement can hold one. matrix/write has reylo write the Go code for each, and Run reads each
// value through that code, writes back what it read, and has the database say what it stored: the same value,
// or, for one the Go type can't hold, nothing.
package matrix

import (
	"fmt"
	"reflect"
	"slices"
	"strings"
	"time"
)

// Case is a type and values of it.
type Case struct {
	Name string
	Kind string // decimal, whose text may lose a trailing zero, unequal, which = can't compare, padded, whose text loses its last spaces, or a kind a dialect's Text asks about
	Type string
	// Values are the values' text on Postgres, and SQL expressions elsewhere.
	Values []string
}

// Place is a place a value can be: a statement that returns it as v, and one that stores the v it is given, or
// none for a JSON document and for lists that hold a null, which no parameter takes.
type Place struct {
	Name, Read, Write string
	Want              string // the column of in_ that Read returns, or the document
	Got               string // where Write stores it, as table.column
	Only              string // the codecs it's in alone, where that isn't all of them
}

// Dialect is a database's types.
type Dialect struct {
	Name    string
	Modes   []string // the ways its drivers are run, each on a database of its own
	Before  string   // what the schema needs first
	Cases   []Case
	Codecs  []Codecs
	Literal func(Case, string) string
	Columns func(Case) string // the columns of a case's table beside its id
	Row     func(c Case, value string, null bool) string
	Places  func(Case) []Place
	Text    func(c Case, column string) string                                            // a column as text that tells one value from another
	Written string                                                                        // a column, %s, as the text a caller would write
	Finer   map[string]time.Duration                                                      // cases whose column keeps less than a time of their type, and what to add to a value for one it can't hold
	Tables  func(Case) []string                                                           // the statements that make a case's tables, where they aren't Schema's
	Own     func(c Case, v reflect.Value, text func(column string) (string, error)) error // how a value read differs from what its column holds, by the column's text
}

// Database is the name of a mode's database.
func Database(mode string) string { return "reylo_go_matrix_" + mode }

// Codecs are the Go types a project names, one name for the set, and its other settings.
type Codecs struct {
	Name     string
	Types    map[string]string
	Settings string
}

// In are the places of a case in a set of codecs.
func (d *Dialect) In(set string, c Case) []Place {
	return slices.DeleteFunc(d.Places(c), func(p Place) bool { return p.Only != "" && p.Only != set })
}

// Entry is a case in a place, with the queries generated for it: nil for one the generator refused.
type Entry struct {
	Codecs, Case, Place string
	Read, Write         any
}

// Dialects are the databases.
var Dialects = map[string]*Dialect{"postgres": postgres, "mysql": mysql, "sqlite": sqlite, "sqlserver": sqlserver, "clickhouse": clickhouse}

// Schema makes a case's tables: in_ holds its values, each its own row, and the statements write to
// nn_, whose v takes no null, and out_.
func (d *Dialect) Schema() string {
	var b strings.Builder
	b.WriteString(d.Before)
	for _, c := range d.Cases {
		strict := ""
		if d.Name == "sqlite" && c.Kind != "declared" && c.Kind != "number" {
			strict = " strict"
		}
		if d.Name == "postgres" {
			fmt.Fprintf(&b, "create type r_%s as (x %s, y %[2]s[], n int);\n", c.Name, c.Type)
		}
		fmt.Fprintf(&b, "create table in_%s (id integer primary key, v %s not null, w %[2]s%s)%s;\n", c.Name, c.Type, d.Columns(c), strict)
		fmt.Fprintf(&b, "create table nn_%s (id integer not null, v %s not null)%s;\n", c.Name, c.Type, strict)
		fmt.Fprintf(&b, "create table out_%s (id integer not null, v %s%s)%s;\n", c.Name, c.Type, strings.ReplaceAll(d.Columns(c), " not null", ""), strict)
		for i, v := range c.Values {
			// One row's nullable column is null.
			fmt.Fprintf(&b, "insert into in_%s values (%d, %s);\n", c.Name, i+1, d.Row(c, d.Literal(c, v), i == 1 || len(c.Values) == 1))
		}
	}
	return b.String()
}

func plainColumns(Case) string { return "" }

func plainRow(_ Case, v string, null bool) string {
	if null {
		return v + ", null"
	}
	return v + ", " + v
}

func written(_ Case, v string) string { return v }

// quoted is a value's text as Postgres's SQL has it.
func quoted(c Case, v string) string {
	v = "'" + strings.ReplaceAll(v, "'", "''") + "'"
	if c.Type == "money" {
		// Its text is read in the session's lc_monetary.
		v += "::numeric"
	}
	return v + "::" + c.Type
}

const (
	shopspring = "github.com/shopspring/decimal.Decimal"
	civil      = "cloud.google.com/go/civil."
	pgxTypes   = "github.com/jackc/pgx/v5/pgtype."
	goGeom     = "github.com/twpayne/go-geom.T"
)

var postgres = &Dialect{
	Name: "postgres", Finer: map[string]time.Duration{"seconds": time.Millisecond}, Written: "(%s)::text", Modes: []string{"cached", "described", "exec", "registered", "simple"},
	Before: `create extension if not exists vector;
create extension if not exists postgis;
create domain price as numeric check (value > 0);
create domain stamp as timestamptz;
create domain dday as date;
create domain host as inet;
create domain hw as macaddr;
create type mood as enum ('sad', 'ok, "fine"', 'NULL', '');
create type temps as range (subtype = float8, multirange_type_name = temps_set);
create type moneys as range (subtype = money);
create type spans as range (subtype = interval);
create type xids as range (subtype = xid8);
create domain dtemps as temps;
create domain reals as real[];
create domain "Flag" as boolean;
create domain "Score" as real;
create domain flags as varbit(9);
create domain embedding as vector(2);
create extension if not exists hstore;
create extension if not exists ltree;
create extension if not exists citext;
`,
	Cases: []Case{
		{"smallint", "", "smallint", []string{"0", "-32768", "32767"}},
		{"bigint", "", "bigint", []string{"0", "-9223372036854775808", "9223372036854775807"}},
		{"oid", "", "oid", []string{"0", "4294967295"}},
		{"real", "", "real", []string{"0.1", "-0", "3.4028235e38", "1e-45", "NaN", "-Infinity"}},
		{"double", "", "double precision", []string{"0.1", "-0", "1.7976931348623157e308", "5e-324", "NaN", "Infinity"}},
		{"bool", "", "boolean", []string{"true", "false"}},
		{"text", "", "text", []string{"", "NULL", `{"a", b\}`, "日本\n\t'\"\u00a0 "}},
		{"char", "padded", "char(3)", []string{"a", "abc"}},
		{"numeric", "decimal", "numeric", []string{"0", "-0.00", "1.50", "12345678901234567890.0123456789", "0.00000000000000000001", "99999999999999999999999999999999999999", "1e130", "NaN", "Infinity", "-Infinity", "100", "-7e20"}},
		{"cents", "decimal", "numeric(10,2)", []string{"0.10", "-99999999.99", "NaN"}},
		{"money", "decimal", "money", []string{"0", "1234.50", "-0.05", "92233720368547758.07", "-92233720368547758.08"}},
		{"uuid", "", "uuid", []string{"6f9619ff-8b86-d011-b42d-00c04fc964ff", "00000000-0000-0000-0000-000000000000", "ffffffff-ffff-ffff-ffff-ffffffffffff"}},
		{"date", "", "date", []string{"2026-02-03", "0001-01-01", "9999-12-31", "0044-03-15 BC", "5874897-12-31", "4713-01-01 BC", "infinity", "-infinity", "1883-11-18", "2026-03-08"}},
		{"time", "", "time", []string{"00:00:00", "10:00:00.123456", "23:59:59.999999", "24:00:00"}},
		{"timetz", "", "timetz", []string{"10:00:00+02", "23:59:59.999999-15:59", "24:00:00+00"}},
		{"timestamp", "", "timestamp", []string{"2026-02-03 04:05:06.123456", "0044-03-15 12:00:00 BC", "12345-01-01 00:00:00", "294276-12-31 23:59:59.999999", "infinity", "-infinity", "1969-12-31 23:59:59.999999", "2026-03-08 02:30:00", "0001-01-01 00:00:00"}},
		{"timestamptz", "", "timestamptz", []string{"2026-02-03 04:05:06.123456+00", "0044-03-15 12:00:00+00 BC", "12345-01-01 00:00:00+00", "294276-12-31 23:59:59.999999+00", "infinity", "-infinity", "1969-12-31 23:59:59.999999+00", "2026-03-08 07:30:00+00", "0001-01-01 00:00:00+00"}},
		{"seconds", "", "timestamptz(0)", []string{"2026-02-03 04:05:06+00"}},
		{"interval", "", "interval", []string{"0", "1 mon 2 days 03:04:05.5", "-1 mon 2 days", "1 mon -2 days -00:00:00.000001", "178000000 years", "26:04:05", "-00:00:00.000001", "2562047:47:16.854775", "2562048:00:00", "infinity", "-infinity"}},
		{"bytea", "", "bytea", []string{`\x`, `\x00ff10`, `\x5c5c27220a`}},
		{"macaddr", "", "macaddr", []string{"08:00:2b:01:02:03", "00:00:00:00:00:00"}},
		{"macaddr8", "", "macaddr8", []string{"08:00:2b:01:02:03:04:05"}},
		{"vector", "", "vector(3)", []string{"[0.1,1.5,-2]", "[1e-40,3.4e38,-0]"}},
		{"halfvec", "", "halfvec(3)", []string{"[0.1,65504,-0]", "[5.9604645e-08,1,2]"}},
		{"sparsevec", "", "sparsevec(5)", []string{"{1:1.5,3:2}/5", "{}/5"}},
		{"geometry", "geometry", "geometry", []string{"SRID=4326;POINT(1 2)", "POINT EMPTY", "POINT Z (1 2 3)", "LINESTRING M (1 2 3, 4 5 6)", "GEOMETRYCOLLECTION(POINT(1 2),POLYGON((0 0,1 0,1 1,0 0)))"}},
		{"geography", "geometry", "geography(Point)", []string{"SRID=4326;POINT(1 2)", "SRID=4326;POINT(-180 -90)"}},
		{"inet", "", "inet", []string{"10.1.2.3", "10.1.2.3/16", "::1", "2001:db8::1/64", "::ffff:10.1.2.3", "0.0.0.0/0", "::/0"}},
		{"cidr", "", "cidr", []string{"10.0.0.0/8", "2001:db8::/32", "10.1.2.3/32", "::/0", "::ffff:10.1.2.3/128"}},
		{"mood", "", "mood", []string{"sad", `ok, "fine"`, "NULL", ""}},
		{"price", "decimal", "price", []string{"1.50", "12345678901234567890.123"}},
		{"stamp", "", "stamp", []string{"2026-02-03 04:05:06+00"}},
		{"dday", "", "dday", []string{"2026-02-03", "0044-03-15 BC"}},
		{"host", "", "host", []string{"10.1.2.3/16"}},
		{"hw", "", "hw", []string{"08:00:2b:01:02:03"}},
		{"int4range", "", "int4range", []string{"[1,5)", "empty", "(,3)", "[-2147483648,2147483647)"}},
		{"numrange", "decimal", "numrange", []string{"[1.5,2.5)", "empty", "(,3]", "[NaN,NaN]"}},
		{"daterange", "", "daterange", []string{"[2026-01-01,2026-02-01)", "(,2026-01-01)", "[2026-01-01,infinity]"}},
		{"tsrange", "", "tsrange", []string{"[2026-01-01 00:00,2026-02-01 00:00)"}},
		{"tstzrange", "", "tstzrange", []string{"[2026-01-01 00:00+00,2026-02-01 00:00+00)", "[2026-01-01 00:00+00,)"}},
		{"nummultirange", "decimal", "nummultirange", []string{"{[1.5,2.5),[3,4)}", "{}"}},
		{"temps", "", "temps", []string{"[1.5,2.5)", "empty", "(,Infinity]"}},
		{"temps_set", "", "temps_set", []string{"{[1.5,2.5),[3,4)}", "{}"}},
		{"quoted_flag", "", `"Flag"`, []string{"true", "false"}},
		{"quoted_score", "", `"Score"`, []string{"0.1", "-2"}},
		{"moneys", "decimal", "moneys", []string{"[1.50,2)", "empty"}},
		{"spans", "", "spans", []string{"[01:00:00,)", "[1 day,1 mon 2 days)", "[-infinity,infinity]"}},
		{"xids", "", "xids", []string{"[5,18446744073709551615)"}},
		{"dtemps", "", "dtemps", []string{"[1.5,2.5)"}},
		{"reals", "", "reals", []string{"{0.1,-2}", "{}"}},
		{"flags", "", "flags", []string{"101", ""}},
		{"embedding", "", "embedding", []string{"[0.1,-2]"}},
		{"point", "unequal", "point", []string{"(1,2.5)", "(-1e-300,Infinity)"}},
		{"line", "unequal", "line", []string{"{1,2,3}"}},
		{"lseg", "unequal", "lseg", []string{"[(1,2),(3,4)]"}},
		{"box", "unequal", "box", []string{"(3,4),(1,2)"}},
		{"path", "unequal", "path", []string{"((1,2),(3,4))", "[(1,2),(3,4)]"}},
		{"polygon", "unequal", "polygon", []string{"((1,2),(3,4),(5,6))"}},
		{"circle", "unequal", "circle", []string{"<(1,2),3>"}},
		{"bits", "", "bit(3)", []string{"101"}},
		{"varbit", "", "varbit", []string{"1011011101", ""}},
		{"tsvector", "", "tsvector", []string{"'a':1 'b c':2A", `'a''b\\c':1`, ""}},
		{"tsquery", "", "tsquery", []string{"'a' & !'b'"}},
		{"xml", "unequal", "xml", []string{"<a b=\"1\">c, d</a>", "text"}},
		{"pg_lsn", "", "pg_lsn", []string{"16/B374D848"}},
		{"jsonpath", "unequal", "jsonpath", []string{"$.\"a\"[*]"}},
		{"hstore", "", "hstore", []string{`"a"=>"1", "b"=>NULL, "c \"d\""=>"e, f"`, ""}},
		{"ltree", "", "ltree", []string{"a.b.c", ""}},
		{"citext", "", "citext", []string{"Ab", ""}},
		{"xid8", "", "xid8", []string{"18446744073709551615"}},
		{"regclass", "", "regclass", []string{"pg_class"}},
		{"name", "", "name", []string{"a b"}},
		{"onechar", "", `"char"`, []string{"a", "", `\200`}},
		{"xid", "", "xid", []string{"4294967295"}},
		{"cid", "", "cid", []string{"7"}},
		{"tid", "", "tid", []string{"(1,2)"}},
	},
	Codecs: []Codecs{
		{Name: "defaults"},
		{"library", map[string]string{"decimal": shopspring, "uuid": "uuid.UUID", "date": civil + "Date", "time": civil + "Time", "datetime": civil + "DateTime", "instant": pgxTypes + "Timestamptz", "duration": "time.Duration", "inet": "net/netip.Addr"}, ""},
		{"exact", map[string]string{"decimal": "string", "date": pgxTypes + "Date", "datetime": pgxTypes + "Timestamp"}, ""},
		{"nested", nil, "allow_nested_arrays: true\n"},
		{"plain", map[string]string{"decimal": "float64", "date": "string", "datetime": "string", "instant": "string", "vector": "github.com/pgvector/pgvector-go.Vector", "geometry": goGeom}, ""},
	},
	Literal: quoted,
	Columns: func(c Case) string {
		return fmt.Sprintf(", a %s[] not null, d %[1]s[] not null, c r_%s not null, ca r_%[2]s[] not null", c.Type, c.Name)
	},
	Row: func(c Case, v string, null bool) string {
		// Beside its first value, so that an order changed is seen.
		first := quoted(c, c.Values[0])
		return fmt.Sprintf("%s, array[%s,%s]::%s[], array[array[%[2]s,%[3]s],array[%[3]s,%[2]s]]::%[4]s[], row(%[2]s, array[%[2]s,null]::%[4]s[], null)::r_%s, array[row(%[2]s, null, 1), row(%[3]s, array[null,%[2]s]::%[4]s[], 2)]::r_%[5]s[]", plainRow(c, v, null), v, first, c.Type, c.Name)
	},
	Text: func(_ Case, column string) string { return "(" + column + ")::text" },
	Places: func(c Case) []Place {
		n, in := c.Name, "in_"+c.Name
		read := func(column string) string {
			return fmt.Sprintf("select id, %s as v from %s where id = :id", column, in)
		}
		inside := func(own, document string) string { return inside(n, own, document) }
		places := []Place{
			{"column", read("v"), fmt.Sprintf("insert into nn_%s (id, v) values (:id, :v)", n), "v", "nn_" + n + ".v", ""},
			{"nullable", read("w"), fmt.Sprintf("insert into out_%s (id, v) values (:id, :v)", n), "w", "out_" + n + ".v", ""},
			{"array", read("a"), fmt.Sprintf("insert into out_%s (id, a) values (:id, :v)", n), "a", "out_" + n + ".a", ""},
			{"dimensions", read("d"), fmt.Sprintf("insert into out_%s (id, d) values (:id, :v)", n), "d", "out_" + n + ".d", "nested"},
			{"built", read("array[a, array[a[2], a[1]]]"), fmt.Sprintf("insert into out_%s (id, d) values (:id, :v)", n), "d", "out_" + n + ".d", "nested"},
			{"nulls", fmt.Sprintf("select id, v as x, array[v,null] as v, array[null,v] as w from in_%s where id = :id", n), "", "", "", ""},
			{"nulldimensions", fmt.Sprintf("select id, v as x, array[array[v,null],array[null,v]] as v, null as w from in_%s where id = :id", n), "", "", "", "nested"},
			{"empty", read("a[9:9]"), fmt.Sprintf("insert into out_%s (id, a) values (:id, :v)", n), "a[9:9]", "out_" + n + ".a", ""},
			{"rowscomposites", read("ca"), fmt.Sprintf("insert into out_%s (id, ca) select p.id, p.v from :p::rows(id int not null, v r_%[1]s[]) p", n), "ca", "out_" + n + ".ca", ""},
			{"composite", read("c"), fmt.Sprintf("insert into out_%s (id, c) select p.id, p.v from :p::row(id int not null, v r_%[1]s) p", n), "c", "out_" + n + ".c", ""},
			{"composites", read("ca"), fmt.Sprintf("insert into out_%s (id, ca) select p.id, p.v from :p::row(id int not null, v r_%[1]s[]) p", n), "ca", "out_" + n + ".ca", ""},
			{"row", read("v"), fmt.Sprintf("insert into nn_%s (id, v) select :id::int, p.v from :p::row(v %s not null) p", n, c.Type), "v", "nn_" + n + ".v", ""},
			{"rows", fmt.Sprintf("select id, w as v, a from %s where id = :id", in), fmt.Sprintf("insert into out_%s (id, v, a) select p.id, p.v, p.a from :p::rows(id int not null, v %s, a %[2]s[]) p", n, c.Type), "row(w, a)", "out_" + n + ".row(v, a)", ""},
			{"json", inside("v as x, w as y, a as z", "json_build_object('x', v, 'y', w, 'z', a)"), "", "", "", ""},
			{"jsondimensions", inside("d as x, a[9:9] as y, array[array[v,null],array[null,v]] as z", "json_build_object('x', d, 'y', a[9:9], 'z', array[array[v,null],array[null,v]])"), "", "", "", "nested"},
			{"jsonrow", inside("c as x, ca as y", "jsonb_build_object('x', c, 'y', ca)"), "", "", "", ""},
			{"jsonvalue", inside("v as x", "to_jsonb(v)"), "", "", "", ""},
			{"jsonlist", inside("v as x", fmt.Sprintf("(select json_agg(i.v) from %s i where i.id = %[1]s.id)", in)), "", "", "", ""},
		}
		if c.Kind != "geometry" && c.Kind != "unequal" {
			places = append(places,
				Place{"compared", read("v"), fmt.Sprintf("insert into nn_%s (id, v) select id, v from %s where id = :id and v = :v", n, in), "v", "nn_" + n + ".v", ""},
				Place{"any", read("a"), fmt.Sprintf("insert into nn_%s (id, v) select id, v from %s where id = :id and v = any(:v)", n, in), "v", "nn_" + n + ".v", ""})
		}
		return places
	},
}

// inside reads values on their own, as x, y and z, beside a document of the same ones, which it holds under those
// names, or which is x's alone.
func inside(name, own, document string) string {
	return fmt.Sprintf("select id, %s, %s as v from in_%s where id = :id", own, document, name)
}

// singly are the places of a database whose driver gives no arrays: document is an object of x and y, and list
// is what makes a list of a column's values.
func singly(c Case, document, list, as string) []Place {
	n, in := c.Name, "in_"+c.Name
	read := func(column string) string {
		return fmt.Sprintf("select id, %s as v from %s where id = :id", column, in)
	}
	places := []Place{
		{"column", read("v"), fmt.Sprintf("insert into nn_%s (id, v) values (:id, :v)", n), "v", "nn_" + n + ".v", ""},
		{"nullable", read("w"), fmt.Sprintf("insert into out_%s (id, v) values (:id, :v)", n), "w", "out_" + n + ".v", ""},
		{"row", read("v"), fmt.Sprintf("insert into nn_%s (id, v) select id, v from :p::row(id int not null, v %s not null)%s", n, c.Type, as), "v", "nn_" + n + ".v", ""},
		{"rows", read("w"), fmt.Sprintf("insert into out_%s (id, v) select id, v from :p::rows(id int not null, v %s)%s", n, c.Type, as), "w", "out_" + n + ".v", ""},
	}
	places = append(places, Place{"json", inside(n, "v as x, w as y", document), "", "", "", ""})
	if list != "" {
		places = append(places, Place{"jsonlist", inside(n, "v as x", fmt.Sprintf("(select %s(i.v) from %s i where i.id = %[2]s.id)", list, in)), "", "", "", ""})
	}
	if c.Kind != "geometry" {
		places = append(places, Place{"compared", read("v"), fmt.Sprintf("insert into nn_%s (id, v) select id, v from %s where id = :id and v = :v", n, in), "v", "nn_" + n + ".v", ""})
	}
	return places
}

var mysql = &Dialect{
	Name: "mysql", Finer: map[string]time.Duration{"datetime": time.Millisecond}, Written: "cast(%s as char)", Modes: []string{"text", "parsed", "interpolated"}, Columns: plainColumns, Row: plainRow,
	Cases: []Case{
		{"tinyint", "", "tinyint", []string{"-128", "127"}},
		{"bools", "", "boolean", []string{"1", "0"}},
		{"ubigint", "", "bigint unsigned", []string{"0", "18446744073709551615"}},
		{"bigint", "", "bigint", []string{"-9223372036854775808", "9223372036854775807"}},
		{"double", "", "double", []string{"0.1", "-1.7976931348623157e308", "2.2250738585072014e-308", "0.9073038322028689", "1.2345678901234567e-9"}},
		{"text", "", "varchar(20)", []string{"''", "'NULL'", "'日本\\n\\t''\"\u00a0'"}},
		{"decimal", "decimal", "decimal(30,10)", []string{"'0'", "'1.50'", "'12345678901234567890.0123456789'", "'-0.0000000001'"}},
		{"decimal65", "decimal", "decimal(65,30)", []string{"'99999999999999999999999999999999999.999999999999999999999999999999'"}},
		{"date", "", "date", []string{"'2026-02-03'", "'1000-01-01'", "'9999-12-31'", "'0001-01-01'", "'2026-03-08'"}},
		{"datetime", "", "datetime", []string{"'2026-02-03 04:05:06'", "'9999-12-31 23:59:59'"}},
		{"datetime6", "", "datetime(6)", []string{"'2026-02-03 04:05:06.123456'", "'1000-01-01 00:00:00'", "'0001-01-01 00:00:00'", "'9999-12-31 23:59:59.999999'"}},
		{"timestamp6", "", "timestamp(6)", []string{"'2026-02-03 04:05:06.123456'", "'1970-01-02 00:00:01'", "'2037-01-19 03:14:07.499999'"}},
		{"time6", "", "time(6)", []string{"'-26:04:05.5'", "'838:59:59'", "'-838:59:59'", "'00:00:00'", "'-00:00:00.000001'", "'23:59:59.999999'"}},
		{"year", "", "year", []string{"2026", "0", "1901"}},
		{"binary", "bytes", "binary(3)", []string{"0x00ff10", "0x000000"}},
		{"varbinary", "bytes", "varbinary(8)", []string{"x''", "0x00ff10", "0x5c27220a1a"}},
		{"blobs", "bytes", "blob", []string{"x''", "0x00ff10"}},
		{"bit1", "bytes", "bit(1)", []string{"b'1'", "b'0'"}},
		{"bit12", "bytes", "bit(12)", []string{"b'101010101010'", "b'0'"}},
		{"bit64", "bytes", "bit(64)", []string{"18446744073709551615", "1"}},
		{"moods", "", "enum('sad','ok, \"fine\"','NULL','3')", []string{"'sad'", "'ok, \"fine\"'", "'NULL'", "'3'"}},
		{"sets", "", "set('a','b','c d')", []string{"'a,b'", "''", "'c d'"}},
		{"point", "geometry", "point srid 4326", []string{"st_srid(point(1,2),4326)"}},
		{"geometry", "geometry", "geometry", []string{"st_geomfromtext('LINESTRING(0 0,1 1)')", "st_srid(point(1,2),4326)", "st_geomfromtext('GEOMETRYCOLLECTION(POINT(1 2),POLYGON((0 0,1 0,1 1,0 0)))')"}},
		{"vector", "bytes", "vector(3)", []string{"string_to_vector('[0.1,1.5,-2]')", "string_to_vector('[1e-30,3.4e38,0]')"}},
	},
	Codecs: []Codecs{
		{Name: "defaults"},
		{"library", map[string]string{"decimal": shopspring, "uuid": "uuid.UUID", "date": civil + "Date", "datetime": civil + "DateTime"}, ""},
		{"plain", map[string]string{"decimal": "float64", "date": "string", "datetime": "string", "geometry": goGeom}, ""},
	},
	Literal: written,
	Text: func(c Case, column string) string {
		if c.Kind == "bytes" || c.Kind == "geometry" {
			return "hex(" + column + ")"
		}
		return "cast(" + column + " as char)"
	},
	Places: func(c Case) []Place { return singly(c, "json_object('x', v, 'y', w)", "json_arrayagg", " as r") },
}

var sqlite = &Dialect{
	Name: "sqlite", Written: "'' || %s", Modes: []string{"modernc", "mattn", "ncruces"}, Columns: plainColumns, Row: plainRow,
	Cases: []Case{
		{"ints", "", "integer", []string{"1", "-9223372036854775808", "9223372036854775807"}},
		{"reals", "", "real", []string{"1.5", "-0.0", "9e999", "0.1"}},
		{"blobs", "bytes", "blob", []string{"x''", "x'00ff10'"}},
		{"texts", "", "text", []string{"'a'", "''", "'2026-02-03'"}},
		// Of a table that isn't STRICT, read as they're declared.
		{"dates", "declared", "date", []string{"'2026-02-03'", "'0001-01-02'", "'9999-12-31'"}},
		{"datetimes", "declared", "datetime", []string{"'2026-02-03 04:05:06'", "'2026-02-03T04:05:06.123456789'", "'2026-02-03 04:05'"}},
		{"stamps", "declared", "timestamptz", []string{"'2026-02-03T04:05:06+05:30'", "'2026-02-03 04:05:06Z'"}},
		{"uuids", "declared", "uuid", []string{"'6f9619ff-8b86-d011-b42d-00c04fc964ff'"}},
		{"byteuuids", "declared", "uuid", []string{"x'6f9619ff8b86d011b42d00c04fc964ff'"}},
		{"bools", "declared", "boolean", []string{"1", "0"}},
		{"decimals", "declared", "decimal(10,2)", []string{"1.5", "100"}},
		{"numbers", "number", "numeric", []string{"1.5", "100", "9223372036854775807", "-0.1", "-9e999"}},
	},
	Codecs: []Codecs{
		{Name: "defaults"},
		{"library", map[string]string{"uuid": "uuid.UUID", "date": civil + "Date", "datetime": civil + "DateTime"}, ""},
	},
	Literal: written,
	Text:    func(_ Case, column string) string { return fmt.Sprintf("typeof(%s) || ' ' || quote(%[1]s)", column) },
	Places: func(c Case) []Place {
		places := singly(c, "json_object('x', v, 'y', w)", "json_group_array", "")
		if c.Kind == "number" {
			// What is computed from such a column is a number, and so is a parameter of its type.
			for i, p := range places {
				places[i].Read = strings.NewReplacer(" v as v", " v + 0 as v", " w as v", " w + 0 as v", "v as x", "v + 0 as x", "w as y", "w + 0 as y", "'x', v,", "'x', v + 0,", "'y', w)", "'y', w + 0)", "(i.v)", "(i.v + 0)").Replace(p.Read)
				given := ":v::numeric"
				if p.Name == "nullable" {
					given = ":v::nullable(numeric)"
				}
				places[i].Write = strings.ReplaceAll(p.Write, ":v", given)
			}
		}
		if c.Kind == "declared" {
			// Such a parameter is given as what the column holds, by a cast to it.
			as := map[bool]string{true: "blob", false: "text"}[c.Name == "byteuuids"]
			for i, p := range places {
				given := "cast(:v as " + as + ")"
				if p.Name == "nullable" {
					given = ":v::nullable(" + as + ")"
				}
				places[i].Write = strings.ReplaceAll(p.Write, ":v", given)
			}
		}
		return places
	},
}

var sqlserver = &Dialect{
	Name:  "sqlserver",
	Finer: map[string]time.Duration{"smalldatetime": 45 * time.Second, "datetime": time.Millisecond, "time3": 0, "datetime23": 400 * time.Microsecond, "offset3": 400 * time.Microsecond}, Written: "convert(nvarchar(200), %s, 126)", Modes: []string{"declared"}, Columns: plainColumns, Row: plainRow,
	Cases: []Case{
		{"tinyint", "", "tinyint", []string{"0", "255"}},
		{"bigint", "", "bigint", []string{"-9223372036854775808", "9223372036854775807"}},
		{"bits", "", "bit", []string{"1", "0"}},
		{"float", "float", "float", []string{"1.7976931348623157e308", "0.1", "-0.0"}},
		{"reals", "float", "real", []string{"3.4028235e38", "0.1"}},
		{"text", "", "nvarchar(20)", []string{"N''", "N'NULL'", "N'日本''\"\u00a0'"}},
		{"ascii", "", "varchar(20)", []string{"''", "'abc '"}},
		{"decimal", "decimal", "decimal(20,4)", []string{"0", "1.5", "-9999999999999999.9999"}},
		{"decimal38", "decimal", "decimal(38,10)", []string{"9999999999999999999999999999.9999999999", "-0.0000000001"}},
		{"money", "money", "money", []string{"922337203685477.5807", "-922337203685477.5808", "0.0001"}},
		{"smallmoney", "money", "smallmoney", []string{"214748.3647", "-0.01"}},
		{"uuid", "", "uniqueidentifier", []string{"'6F9619FF-8B86-D011-B42D-00C04FC964FF'", "'00000000-0000-0000-0000-000000000000'"}},
		{"date", "time", "date", []string{"'2026-02-03'", "'0001-01-01'", "'9999-12-31'", "'2026-03-08'"}},
		{"time7", "time", "time(7)", []string{"'10:00:00.1234567'", "'00:00:00'", "'23:59:59.9999999'"}},
		{"time3", "time", "time(3)", []string{"'10:00:00.123'"}},
		{"datetime23", "time", "datetime2(3)", []string{"'2026-02-03T04:05:06.123'"}},
		{"offset3", "time", "datetimeoffset(3)", []string{"'2026-02-03T04:05:06.123+05:30'"}},
		{"time0", "time", "time(0)", []string{"'10:00:00'"}},
		{"datetime2", "time", "datetime2(7)", []string{"'2026-02-03T04:05:06.1234567'", "'0001-01-01T00:00:00'", "'9999-12-31T23:59:59.9999999'", "'2026-03-08T02:30:00'"}},
		{"datetime", "time", "datetime", []string{"'2026-02-03T04:05:06.123'", "'1753-01-01T00:00:00'", "'9999-12-31T23:59:59.997'"}},
		{"smalldatetime", "time", "smalldatetime", []string{"'2026-02-03T04:05:00'", "'2079-06-06T23:59:00'"}},
		{"offset", "time", "datetimeoffset(7)", []string{"'2026-02-03T04:05:06.1234567+05:30'", "'0001-01-01T00:00:00+00:00'", "'2026-03-08T02:30:00-08:00'", "'9999-12-31T23:59:59.9999999+00:00'", "'2026-01-01T00:00:00-14:00'"}},
		{"varbinary", "bytes", "varbinary(8)", []string{"0x", "0x00ff10"}},
		{"binary", "bytes", "binary(4)", []string{"0x00ff1000"}},
		{"varbinarymax", "bytes", "varbinary(max)", []string{"0x", "0x00ff10"}},
		{"geography", "geometry", "geography", []string{"geography::Point(1, 2, 4326)"}},
		{"geometry", "geometry", "geometry", []string{"geometry::STGeomFromText('LINESTRING(0 0,1 1)', 0)"}},
	},
	Codecs: []Codecs{
		{Name: "defaults"},
		{"library", map[string]string{"decimal": shopspring, "uuid": "uuid.UUID", "date": civil + "Date", "time": civil + "Time", "datetime": civil + "DateTime"}, ""},
		{"plain", map[string]string{"decimal": "float64", "date": "string", "datetime": "string"}, ""},
	},
	Literal: written,
	Text: func(c Case, column string) string {
		style := map[string]int{"float": 3, "money": 2, "time": 121, "bytes": 1}[c.Kind]
		if c.Kind == "geometry" {
			return column + ".ToString()"
		}
		return fmt.Sprintf("convert(nvarchar(200), %s, %d)", column, style)
	},
	Places: func(c Case) []Place {
		// SQL Server takes no ::row(…) or ::rows(…).
		places := singly(c, fmt.Sprintf("(select i.v as x, i.w as y from in_%s i where i.id = in_%[1]s.id for json path, include_null_values)", c.Name), "", "")
		return slices.DeleteFunc(places, func(p Place) bool { return p.Name == "row" || p.Name == "rows" })
	},
}
