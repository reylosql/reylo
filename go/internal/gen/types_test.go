package gen

import (
	"encoding/json"
	"maps"
	"os"
	"regexp"
	"strconv"
	"strings"
	"testing"
)

func TestEnumSuffixes(t *testing.T) {
	decl := enumDecl(&enum{name: "Color", values: []EnumValue{{Value: "青"}, {Value: "X青"}}}, map[string]string{}, "q.sql")
	for _, want := range []string{`Color青 Color = "青"`, `ColorX青 Color = "X青"`} {
		if !strings.Contains(decl, want) {
			t.Errorf("missing %s in:\n%s", want, decl)
		}
	}
}

// TestPostgresStructures holds the types Postgres writes inside JSON as text to the engine's own list.
func TestPostgresStructures(t *testing.T) {
	source, err := os.ReadFile("../../../engine/core/src/schema.rs")
	if err != nil {
		t.Fatal(err)
	}
	list := regexp.MustCompile(`POSTGRES_STRUCTURES: \[&str; \d+\] = \[([^\]]+)\]`).FindSubmatch(source)
	if list == nil {
		t.Fatal("the engine's list is not where it was")
	}
	engine := map[string]bool{}
	for _, name := range strings.Split(string(list[1]), ", ") {
		engine[strings.Trim(name, `"`)] = true
	}
	if !maps.Equal(engine, postgresStructures) {
		t.Errorf("the engine lists %v, and the generator %v", engine, postgresStructures)
	}
}

// TestInDocument gives a value in a document the type its column has, and reads it from the JSON its database
// writes there.
func TestInDocument(t *testing.T) {
	one := int64(1)
	slot := func(t *Type) *Slot { return &Slot{Type: t} }
	null := func(t *Type) *Slot { return &Slot{Type: t, Nullable: true} }
	integer := func(bits int, unsigned bool) *Type { return &Type{Kind: "integer", Bits: bits, Unsigned: unsigned} }
	double, decimal, text := &Type{Kind: "float", MantissaBits: 52}, &Type{Kind: "decimal", Label: "numeric"}, &Type{Kind: "string"}
	either := func(of ...*Type) *Type { return &Type{Kind: "union", Members: of} }
	tags := &Type{Kind: "json", Label: "jsonb", Schema: json.RawMessage(`{"type":["array","null"],"items":{"type":"string"}}`)}
	for _, c := range []struct {
		dialect, codecs string
		slot            *Slot
		typ, read       string
	}{
		{"postgres", "", slot(integer(64, false)), "int64", "reyloJSON[int64]"},
		{"postgres", "", null(&Type{Kind: "instant", Label: "timestamptz"}), "*time.Time", `reyloJSONOrNil(reyloInJSON(reyloSpaced(reyloAs[time.Time]("timestamptz"))))`},
		{"postgres", "", slot(&Type{Kind: "bytes", Label: "bytea"}), "[]byte", "reyloInJSON(reyloReadBytea)"},
		{"postgres", "", null(&Type{Kind: "bytes", Label: "bytea"}), "[]byte", "reyloJSONOrZero(reyloInJSON(reyloReadBytea))"},
		{"postgres", "", slot(double), "float64", `reyloInJSON(reyloAs[float64]("float8"))`},
		{"postgres", "", slot(decimal), "pgtype.Numeric", `reyloInJSON(reyloAs[pgtype.Numeric]("numeric"))`},
		{"postgres", "", slot(&Type{Kind: "opaque", Label: "money"}), "pgtype.Numeric", `reyloInJSON(reyloReadMoney(reyloAs[pgtype.Numeric]("numeric")))`},
		{"postgres", "", slot(&Type{Kind: "opaque", Label: "public.thing"}), "string", `reyloInJSON(reyloReadText("public.thing"))`},
		{"postgres", "", slot(&Type{Kind: "geometry", Label: "public.geometry"}), "json.RawMessage", "reyloJSONRaw"},
		{"postgres", "", slot(&Type{Kind: "map", Label: "public.hstore", Value: null(text)}), "pgtype.Hstore", "reyloJSON[pgtype.Hstore]"},
		{"postgres", "", slot(&Type{Kind: "array", Element: null(&Type{Kind: "date", Label: "date"})}), "[]*time.Time", `reyloJSONList(reyloJSONOrNil(reyloInJSON(reyloAs[time.Time]("date"))))`},
		{"postgres", "nested", slot(&Type{Kind: "array", Label: "_int4", Element: null(integer(32, false))}), "pgtype.Array[*int32]", "reyloJSONArray(reyloJSONOrNil(reyloJSON[int32]))"},
		{"postgres", "nested", slot(&Type{Kind: "array", Element: slot(integer(32, false))}), "[]int32", "reyloJSONList(reyloJSON[int32])"},
		// An array of JSON is of one dimension there, since a list in it may be a value.
		{"postgres", "nested", slot(&Type{Kind: "array", Label: "_jsonb", Element: null(&Type{Kind: "json", Label: "jsonb"})}), "pgtype.Array[json.RawMessage]", "reyloJSONArrayOfJSON(reyloJSONRaw)"},
		// A stored list whose schema lets in null, in a slot that may be null or not.
		{"postgres", "", slot(tags), "[]string", "reyloJSONOrZero(reyloJSON[[]string])"},
		{"postgres", "", null(tags), "[]string", "reyloJSONOrZero(reyloJSON[[]string])"},
		{"mysql", "", null(tags), "[]string", "reyloJSONOrZero(reyloJSON[[]string])"},
		{"postgres", "", slot(&Type{Kind: "array", Element: slot(&Type{Kind: "never"})}), "[]json.RawMessage", "reyloJSONList(reyloJSONRaw)"},
		{"postgres", "", slot(&Type{Kind: "map", Value: slot(integer(16, false))}), "map[string]int16", "reyloJSONMap(reyloJSON[int16])"},
		{"postgres", "", slot(&Type{Kind: "struct", Fields: []Slot{{Name: "id", Type: integer(64, false)}}}), "QC", "(*QC).reyloKeys"},
		{"postgres", "", slot(&Type{Kind: "struct", Label: "public.point", Fields: []Slot{{Name: "x", Type: integer(32, false)}}}), "QC", "(*QC).reyloKeys"},
		{"postgres", "", slot(&Type{Kind: "tuple"}), "json.RawMessage", "reyloJSONRaw"},
		// Several types: what holds each of them, never one of them.
		{"postgres", "", slot(either(text, &Type{Kind: "date"})), "string", "reyloJSON[string]"},
		{"postgres", "", slot(either(integer(16, false), integer(64, false))), "int64", "reyloJSON[int64]"},
		{"mysql", "", slot(either(integer(32, true), integer(16, false))), "int64", "reyloJSON[int64]"},
		{"mysql", "", slot(either(integer(8, true), integer(16, true))), "uint16", "reyloJSON[uint16]"},
		{"mysql", "", slot(either(integer(64, true), integer(64, false))), "string", "reyloJSONDigits"},
		{"mysql", "", slot(either(integer(64, false), &Type{Kind: "decimal"})), "string", "reyloJSONDigits"},
		{"mysql", "", slot(either(integer(64, false), double)), "json.Number", "reyloJSON[json.Number]"},
		{"mysql", "", slot(either(integer(64, false), text)), "json.RawMessage", "reyloJSONRaw"},
		{"sqlite", "", slot(either(&Type{Kind: "date"}, text)), "json.RawMessage", "reyloJSONRaw"},
		{"mysql", "", slot(&Type{Kind: "boolean"}), "bool", "reyloJSONTruth"},
		{"mysql", "", slot(&Type{Kind: "bytes", Label: "blob"}), "[]byte", "reyloOfBytes(reyloParseBytes)"},
		{"mysql", "", slot(&Type{Kind: "array", Label: "bit", Element: slot(&Type{Kind: "boolean"})}), "uint64", "reyloOfBytes(reyloParseBits)"},
		{"mysql", "", slot(&Type{Kind: "array", Label: "bit", Size: &Size{Exact: &one}, Element: slot(&Type{Kind: "boolean"})}), "bool", "reyloOfBytes(reyloParseBit)"},
		{"mysql", "", slot(&Type{Kind: "duration", Label: "time"}), "time.Duration", "reyloOfText(reyloParseMySQLTime)"},
		{"mysql", "", slot(&Type{Kind: "datetime", Label: "datetime"}), "time.Time", "reyloOfText(reyloParseTime)"},
		{"sqlite", "", slot(double), "float64", "reyloJSONReal[float64]"},
		{"sqlite", "", slot(&Type{Kind: "uuid", declared: true}), "uuid.UUID", "reyloJSON[uuid.UUID]"},
		{"sqlserver", "", slot(&Type{Kind: "boolean", Label: "bit"}), "bool", "reyloJSON[bool]"},
		{"sqlserver", "", slot(&Type{Kind: "bytes", Label: "varbinary"}), "[]byte", "reyloJSON[[]byte]"},
		{"sqlserver", "", slot(&Type{Kind: "time", Label: "time"}), "string", "reyloOfText(reyloParseWrittenClock)"},
		{"sqlserver", "", slot(&Type{Kind: "zoned_datetime", Label: "datetimeoffset"}), "time.Time", "reyloOfText(reyloParseTime)"},
	} {
		p := newPkg("db", sqlLib)
		if p.dialect = c.dialect; c.dialect == "postgres" {
			p = newPkg("db", pgx)
			p.dialect, p.codecs.Nested = c.dialect, c.codecs == "nested"
		}
		m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
		typ, err := m.slotType(*c.slot, place{name: "c", where: `column "c"`, built: true})
		if err != nil {
			t.Errorf("%s %+v: %v", c.dialect, *c.slot.Type, err)
			continue
		}
		if read := m.fromJSON(*c.slot, typ); typ != c.typ || read != c.read {
			t.Errorf("%s %+v is %s, read by\n%s\nnot %s, by\n%s", c.dialect, *c.slot.Type, typ, read, c.typ, c.read)
		}
	}
}

// TestColumnTypes gives a column the Go type of its kind, or an error that says what to write in its place.
func TestColumnTypes(t *testing.T) {
	element := func(e *Type) *Slot { return &Slot{Type: e} }
	for _, c := range []struct {
		target  target
		dialect string
		typ     *Type
		want    string // a Go type, or the start of an error
	}{
		{pgx, "postgres", &Type{Kind: "float", MantissaBits: 52, NaN: true, Infinity: true}, "float64"},
		{sqlLib, "mysql", &Type{Kind: "decimal"}, "string"},
		{pgx, "postgres", &Type{Kind: "instant"}, "time.Time"},
		{sqlLib, "sqlite", &Type{Kind: "enum", Of: &Type{Kind: "integer", Bits: 64}, Values: []EnumValue{{Value: "1"}}}, "int64"},
		{sqlLib, "mysql", &Type{Kind: "array", Label: "bit", Element: element(&Type{Kind: "boolean"})}, "uint64"},
		{sqlLib, "sqlserver", &Type{Kind: "opaque", Label: "geometry"}, "column \"c\" is geometry, a CLR type: select its bytes, as c.STAsBinary()"},
		{sqlLib, "sqlserver", &Type{Kind: "opaque", Label: "geography"}, "column \"c\" is geography, a CLR type: select its bytes, as c.STAsBinary()"},
		{pgx, "postgres", &Type{Kind: "array", Element: element(&Type{Kind: "enum", Of: &Type{Kind: "string"}, Values: []EnumValue{{Value: "a"}}})}, "[]QC"},
		{pgx, "postgres", &Type{Kind: "array", Element: element(&Type{Kind: "json"})}, "[]json.RawMessage"},
		{pgx, "postgres", &Type{Kind: "struct", Label: "inet"}, "netip.Prefix"},
		{pgx, "postgres", &Type{Kind: "integer", Bits: 32, Label: "oid"}, "int32"},
		{pgx, "postgres", &Type{Kind: "array", Label: "bit", Element: element(&Type{Kind: "boolean"})}, "pgtype.Bits"},
		{pgx, "postgres", &Type{Kind: "array", Element: element(&Type{Kind: "enum", Label: "public.role"})}, "[]Role"},
		{pgx, "postgres", &Type{Kind: "struct", Label: "public.point", Fields: []Slot{{Name: "x", Type: &Type{Kind: "integer", Bits: 32}, Nullable: true}}}, "Point"},
		{sqlLib, "sqlite", &Type{Kind: "boolean"}, "bool"},
		{sqlLib, "mysql", &Type{Kind: "integer", Bits: 128}, "column \"c\" is integer, which has no Go type"},
		{sqlLib, "mysql", &Type{Kind: "never"}, "column \"c\" is never, which holds no value and has no Go type"},
		{sqlLib, "mysql", &Type{Kind: "struct", Fields: []Slot{{Name: "spot", Type: &Type{Kind: "geometry", Label: "point"}}}}, "QC"},
		{sqlLib, "mysql", &Type{Kind: "struct", Fields: []Slot{{Name: "role", Type: &Type{Kind: "string"}, Optional: true}}}, "QC"},
	} {
		p := newPkg("db", c.target)
		p.dialect = c.dialect
		m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
		got, err := m.goType(c.typ, place{name: "c", where: `column "c"`, param: c.typ.Kind == "struct" && c.typ.Label == ""})
		if err != nil {
			got = err.Error()
		}
		if !strings.HasPrefix(got, c.want) {
			t.Errorf("%s %s %+v: got %q, want %q", c.target, c.dialect, *c.typ, got, c.want)
		}
	}
}

// TestRowParameterMembers gives a row parameter's member the type a parameter of its own has, written as
// the statement reads it.
func TestRowParameterMembers(t *testing.T) {
	size := func(n int64) *Size { return &Size{Exact: &n} }
	bit := func(width int64) *Type {
		return &Type{Kind: "array", Label: "bit", Size: size(width), Element: &Slot{Type: &Type{Kind: "boolean"}}}
	}
	set := func(values ...EnumValue) *Type {
		return &Type{Kind: "array", Label: "set", Distinct: true, Element: &Slot{Type: &Type{Kind: "enum", Of: &Type{Kind: "string"}, Values: values}}}
	}
	labels := []EnumValue{{Value: "a"}, {Value: "it's"}}
	civil := Codecs{Date: civilPath + ".Date", Datetime: civilPath + ".DateTime"}
	for _, c := range []struct {
		dialect string
		codecs  Codecs
		slot    Slot
		want    string // the field's type, then the member
	}{
		{"mysql", Codecs{}, Slot{Type: &Type{Kind: "bytes"}}, `[]byte {name: "x", value: reyloHex(reyloOrEmpty(r.X))}`},
		{"sqlite", Codecs{}, Slot{Type: &Type{Kind: "bytes"}, Nullable: true}, `[]byte {name: "x", value: reyloHex(r.X), null: true}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "bytes"}, Nullable: true}, `[]byte {name: "x", value: reyloArg(r.X, reyloTextOf[[]byte]("bytea")), null: true}`},
		{"mysql", Codecs{}, Slot{Type: bit(8)}, `uint64 {name: "x", value: r.X}`},
		{"mysql", Codecs{}, Slot{Type: bit(1), Nullable: true}, `*bool {name: "x", value: r.X, null: true}`},
		{"mysql", Codecs{}, Slot{Type: set(labels...), Nullable: true}, `[]QX {name: "x", value: reyloLabels(r.X), null: true}`},
		{"mysql", Codecs{}, Slot{Type: set()}, `string {name: "x", value: r.X}`},
		{"mysql", Codecs{}, Slot{Type: &Type{Kind: "decimal"}}, `string {name: "x", value: reyloMySQLDecimal(&r.X)}`},
		{"mysql", Codecs{}, Slot{Type: &Type{Kind: "date"}}, `time.Time {name: "x", value: reyloDayText(r.X)}`},
		{"mysql", Codecs{}, Slot{Type: &Type{Kind: "datetime"}}, `string {name: "x", value: reyloStampArg("datetime", 6, &r.X)}`},
		{"mysql", civil, Slot{Type: &Type{Kind: "datetime"}}, `civil.DateTime {name: "x", value: reyloCivilTimeArg(6, &r.X)}`},
		{"mysql", Codecs{}, Slot{Type: &Type{Kind: "duration"}, Nullable: true}, `*time.Duration {name: "x", value: reyloMySQLTimeArg(6, r.X), null: true}`},
		{"sqlite", Codecs{}, Slot{Type: &Type{Kind: "float"}}, `float64 {name: "x", value: reyloSQLiteReal(&r.X)}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "date", Label: "date"}}, `time.Time {name: "x", value: reyloArg(r.X, reyloTextOf[time.Time]("date"))}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "union", Label: "inet"}, Nullable: true}, `*netip.Prefix {name: "x", value: reyloArg(r.X, reyloTextOf[*netip.Prefix]("inet")), null: true}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "array", Label: "_text", Element: &Slot{Type: &Type{Kind: "string", Label: "text"}, Nullable: true}}, Optional: true}, `*[]string {name: "x", value: reyloFill(r.X), absent: r.X == nil}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "array", Label: "_box", Element: &Slot{Type: &Type{Kind: "struct", Label: "box"}, Nullable: true}}}, `[]pgtype.Box {name: "x", value: reyloNoNulls(slices.IndexFunc(r.X, func(v pgtype.Box) bool { return !v.Valid }), reyloArg(reyloOrEmpty(r.X), reyloWriteJoined(";", reyloTextOf[pgtype.Box]("box"))))}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "map", Label: "public.hstore"}, Optional: true}, `*pgtype.Hstore {name: "x", value: reyloArg(reyloFillHstore(r.X), reyloOrNull(reyloWriteHstore)), absent: r.X == nil}`},
		{"postgres", Codecs{Nested: true}, Slot{Type: &Type{Kind: "array", Label: "_int4", Element: &Slot{Type: &Type{Kind: "integer", Bits: 32, Label: "int4"}, Nullable: true}}}, `pgtype.Array[int32] {name: "x", value: reyloArg(r.X, reyloWriteArray(reyloTextOf[int32]("int4")))}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "array", Label: "_date", Element: &Slot{Type: &Type{Kind: "date", Label: "date"}, Nullable: true}}, Optional: true}, `*[]time.Time {name: "x", value: reyloArg(reyloFill(r.X), reyloOrNull(reyloWriteList(reyloTextOf[time.Time]("date")))), absent: r.X == nil}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "decimal", Label: "numeric"}, Optional: true}, `*pgtype.Numeric {name: "x", value: reyloArg(r.X, reyloTextOf[*pgtype.Numeric]("numeric")), absent: r.X == nil}`},
		{"sqlite", Codecs{}, Slot{Type: &Type{Kind: "bytes"}, Optional: true}, `*[]byte {name: "x", value: reyloHex(reyloFill(r.X)), absent: r.X == nil}`},
		{"sqlite", Codecs{}, Slot{Type: &Type{Kind: "json", Schema: []byte(`{"type":"array","items":{"type":"string"}}`)}, Optional: true}, `*[]string {name: "x", value: reyloFill(r.X), absent: r.X == nil}`},
		{"mysql", Codecs{}, Slot{Type: &Type{Kind: "enum", Label: "enum", Of: &Type{Kind: "string"}, Values: labels}}, `QX {name: "x", value: reyloLabel(r.X)}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "struct", Label: "public.geo", Fields: []Slot{{Name: "lat", Type: &Type{Kind: "float"}, Nullable: true}}}}, `Geo {name: "x", value: reyloObjectOf[Geo](r.X)}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "multirange", Label: "datemultirange", Subtype: &Type{Kind: "date", Label: "date"}}}, `pgtype.Multirange[pgtype.Range[time.Time]] {name: "x", value: reyloArg(reyloOrEmpty(r.X), reyloWriteMultirange(reyloTextOf[time.Time]("date")))}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "opaque", Label: "money"}, Nullable: true}, `*pgtype.Numeric {name: "x", value: reyloArg(r.X, reyloOrNull(reyloWriteMoney(reyloTextOf[pgtype.Numeric]("numeric")))), null: true}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "array", Label: "_jsonb", Element: &Slot{Type: &Type{Kind: "json", Label: "jsonb"}}}}, `[]json.RawMessage {name: "x", value: reyloNoNulls(slices.IndexFunc(r.X, func(v json.RawMessage) bool { return v == nil }), reyloArg(reyloOrEmpty(r.X), reyloWriteList(reyloWriteJSON[json.RawMessage])))}`},
		// A null in a list whose elements can't be one, as a pgtype value that isn't Valid is.
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "array", Label: "_numeric", Element: &Slot{Type: &Type{Kind: "decimal", Label: "numeric"}}}}, `[]pgtype.Numeric {name: "x", value: reyloNoNulls(slices.IndexFunc(r.X, func(v pgtype.Numeric) bool { return !v.Valid }), reyloArg(reyloOrEmpty(r.X), reyloWriteList(reyloTextOf[pgtype.Numeric]("numeric"))))}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "array", Label: "_bytea", Element: &Slot{Type: &Type{Kind: "bytes", Label: "bytea"}}}, Optional: true}, `*[][]byte {name: "x", value: reyloNoNulls(slices.IndexFunc(reyloListOf(r.X), func(v []byte) bool { return v == nil }), reyloArg(reyloFill(r.X), reyloOrNull(reyloWriteList(reyloTextOf[[]byte]("bytea"))))), absent: r.X == nil}`},
		{"postgres", Codecs{Nested: true}, Slot{Type: &Type{Kind: "array", Label: "_numeric", Element: &Slot{Type: &Type{Kind: "decimal", Label: "numeric"}}}, Optional: true}, `*pgtype.Array[pgtype.Numeric] {name: "x", value: reyloNoNulls(slices.IndexFunc(reyloElementsIn(r.X), func(v pgtype.Numeric) bool { return !v.Valid }), reyloArg(r.X, reyloOrNull(reyloWriteArray(reyloTextOf[pgtype.Numeric]("numeric"))))), absent: r.X == nil}`},
		{"postgres", Codecs{Nested: true}, Slot{Type: &Type{Kind: "array", Label: "public._geo", Element: &Slot{Type: &Type{Kind: "struct", Label: "public.geo", Fields: []Slot{{Name: "lat", Type: &Type{Kind: "float"}, Nullable: true}}}, Nullable: true}}}, `pgtype.Array[Geo] {name: "x", value: reyloObjectsIn(reyloObjectOf[Geo])(r.X)}`},
		// A nil map is an empty object, but where it's a null or leaves the member out.
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "json", Schema: []byte(`{"type": "object"}`)}}, `map[string]json.RawMessage {name: "x", value: reyloOrEmptyMap(r.X)}`},
		{"mysql", Codecs{}, Slot{Type: &Type{Kind: "json", Schema: []byte(`{"type": "object"}`)}, Nullable: true}, `*map[string]json.RawMessage {name: "x", value: reyloFillMap(r.X), null: true}`},
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "json", Schema: []byte(`{"type": "object"}`)}, Optional: true}, `*map[string]json.RawMessage {name: "x", value: reyloFillMap(r.X), absent: r.X == nil}`},
		// JSON whose schema takes a null writes one, which a row refuses, since the database would read NULL.
		{"sqlite", Codecs{}, Slot{Type: &Type{Kind: "json", Schema: []byte(`{"type": ["object", "null"]}`)}}, `*map[string]json.RawMessage {name: "x", value: r.X}`},
		{"sqlite", Codecs{}, Slot{Type: &Type{Kind: "json", Schema: []byte(`{"anyOf": [{"type": "array", "items": {"type": "integer"}}, {"type": "null"}]}`)}}, `[]int64 {name: "x", value: r.X}`},
		// A type with no Go type of its own goes as its text.
		{"postgres", Codecs{}, Slot{Type: &Type{Kind: "range", Label: "public.floatrange"}}, `string {name: "x", value: r.X}`},
	} {
		p := newPkg("db", sqlLib)
		if c.dialect == "postgres" {
			p = newPkg("db", pgx)
		}
		p.dialect, p.codecs = c.dialect, c.codecs
		m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
		c.slot.Name = "x"
		row := &Type{Kind: "array", Element: &Slot{Type: &Type{Kind: "struct", Fields: []Slot{c.slot}}}}
		if _, err := m.goType(row, place{name: "rows", where: "parameter :rows", param: true}); err != nil {
			t.Errorf("%s %v: %v", c.dialect, c.slot.Type, err)
			continue
		}
		src := strings.Join(m.file.decls, "\n")
		_, field, _ := strings.Cut(src, "\tX ")
		field, _, _ = strings.Cut(field, " `json")
		_, member, _ := strings.Cut(src, "[]reyloMember{\n\t\t")
		member, _, _ = strings.Cut(member, ",\n\t}\n")
		if got := strings.TrimSpace(field) + " " + member; got != c.want {
			t.Errorf("%s:\n got %s\nwant %s", c.dialect, got, c.want)
		}
		if isSet(c.slot.Type) && !p.uses["reyloLabels"] != (labelChecks(p) == "") {
			t.Errorf("the labels' check is\n%s", labelChecks(p))
		}
	}
}

// TestListsOfOneName gives a statement's parameter and column of one name one type where they allow
// the same values, in any order, and a type each where they don't.
func TestListsOfOneName(t *testing.T) {
	m := &mapper{pkg: newPkg("db", pgx), file: newFile("q.sql"), query: "Q"}
	for _, c := range []struct {
		name, values, want string
	}{
		{"status", "draft published", "QStatus"},
		{"status", "published draft", "QStatus"},
		{"status", "published", "QStatus2"},
		{"status", "published", "QStatus2"},
		{"state", "draft published", "QState"},
	} {
		list := &Type{Kind: "enum", Of: &Type{Kind: "string"}}
		for _, v := range strings.Fields(c.values) {
			list.Values = append(list.Values, EnumValue{Value: v})
		}
		got, err := m.goType(list, place{name: c.name, where: c.name})
		if err != nil || got != c.want {
			t.Errorf("%s of %s: got %q, %v, want %q", c.name, c.values, got, err, c.want)
		}
	}
	if len(m.file.decls) != 3 {
		t.Errorf("declared %d types, want 3", len(m.file.decls))
	}
}

// TestSchemaType types each JSON value by the JSON Schema a CHECK or a cast holds it to.
func TestSchemaType(t *testing.T) {
	for _, c := range []struct {
		target target
		schema string
		want   string
	}{
		{sqlLib, `{"type": "number", "format": "double"}`, "float64"},
		{sqlLib, `{"type": "number"}`, "float64"},
		{sqlLib, `{"type": ["integer", "number"]}`, "float64"},
		{sqlLib, `{"type": "integer", "format": "int64"}`, "JSONInt"},
		{sqlLib, `{"type": "integer", "enum": [1, 2]}`, "JSONInt"},
		{pgx, `{"anyOf": [{"type": "string"}, {"not": {}}]}`, "string"},
		{sqlLib, `{"type": "integer", "minimum": -170141183460469231731687303715884105728, "maximum": 170141183460469231731687303715884105727}`, "json.Number"},
		{sqlLib, `{"type": "string", "format": "uuid", "pattern": "^[0-9A-F]{8}(-[0-9A-F]{4}){3}-[0-9A-F]{12}$"}`, "uuid.UUID"},
		{pgx, `{"type": "string", "format": "date-time"}`, "string"},
		{sqlLib, `{"anyOf": [{"type": "string", "format": "uuid"}, {"enum": ["none"]}]}`, "string"},
		{sqlLib, `{"type": "string", "format": "date"}`, "string"},
		{pgx, `{"anyOf": [{"type": "string"}, {"enum": ["auto", 1]}]}`, "json.RawMessage"},
		{pgx, `{"type": "string", "enum": ["admin", "member"]}`, "QC"},
		// One that is always null has no Go type of its own.
		{pgx, `{"type": "null"}`, "json.RawMessage"},
		{sqlLib, `{"type": "array", "items": {"type": "null"}}`, "[]json.RawMessage"},
		{pgx, `{"type": "array", "items": {"type": ["string", "null"]}}`, "[]*string"},
		{pgx, `{"type": "object", "additionalProperties": {"type": ["string", "null"]}}`, "map[string]*string"},
		{pgx, `{"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"], "additionalProperties": false}`, "QC"},
		{pgx, `{"$comment": "pg type ltree2"}`, "json.RawMessage"},
		// What a CHECK's schema may admit: keys an object doesn't name, an integer of no stated range
		// (1.0, or past 64 bits), and text beside a number that is no float's NaN.
		{pgx, `{"type": "object", "properties": {"a": {"type": "string"}}, "additionalProperties": true}`, "QC"},
		{pgx, `{"type": "object", "additionalProperties": true}`, "map[string]json.RawMessage"},
		{pgx, `{"enum": [1, 2]}`, "JSONInt"},
		{pgx, `{"enum": [1, 2.5]}`, "float64"},
		// Keys Go has no field for: two that are one name, one no tag holds, and a method's name.
		{pgx, `{"type": "object", "properties": {"type": {}, "@type": {}}, "additionalProperties": true}`, "json.RawMessage"},
		{pgx, `{"type": "object", "properties": {"👍": {}}, "additionalProperties": true}`, "json.RawMessage"},
		{pgx, `{"type": "object", "properties": {"marshal_json": {}}, "additionalProperties": true}`, "json.RawMessage"},
		{sqlLib, `{"type": "integer"}`, "JSONInt"},
		{sqlLib, `{"type": "integer", "minimum": 1}`, "JSONInt"},
		{sqlLib, `{"type": "integer", "minimum": 1, "maximum": 5}`, "JSONInt"},
		{sqlLib, `{"type": "integer", "minimum": 0.5, "maximum": 9223372036854775807}`, "JSONInt"},
		{sqlLib, `{"type": "integer", "minimum": 0, "maximum": 18446744073709551615}`, "uint64"},
		{sqlLib, `{"type": "integer", "minimum": -1, "maximum": 1e30}`, "json.Number"},
		{pgx, `{"anyOf": [{"type": "number", "format": "double"}, {"enum": ["auto"]}]}`, "json.RawMessage"},
		{"sqlite", `{"type": "number"}`, "JSONFloat"},
		{"sqlite", `{"anyOf": [{"type": "number"}, {"enum": ["NaN"]}]}`, "json.RawMessage"},
	} {
		p := newPkg("db", c.target)
		p.dialect = "postgres"
		if c.target == "sqlite" || c.target == "sqlserver" {
			p.target, p.dialect = sqlLib, string(c.target)
		}
		m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
		got, err := m.goType(&Type{Kind: "json", Schema: []byte(c.schema)}, place{name: "c", where: `column "c"`})
		if err != nil {
			got = err.Error()
		}
		if !strings.HasPrefix(got, c.want) {
			t.Errorf("%s %s: got %q, want %q", c.target, c.schema, got, c.want)
		}
		if strings.Contains(got, "json.") && !m.file.imports["encoding/json"] {
			t.Errorf("%s %s: %s without encoding/json imported", c.target, c.schema, got)
		}
	}
	// A JSON value that may be null reads SQL's NULL and JSON's null both as nil.
	m := &mapper{pkg: newPkg("db", sqlLib), file: newFile("q.sql"), query: "Q"}
	doc := column{slot: Slot{Name: "doc", Type: &Type{Kind: "json", Schema: []byte(`{"type": ["string", "null"]}`)}}, field: "Doc", typ: "*string"}
	if got, want := m.scan(doc), "reyloScanOrNil(&r.Doc, reyloParseJSON[*string])"; got != want {
		t.Errorf("scan: got %q, want %q", got, want)
	}
}

// A list of lists makes its name singular once: aliases holds Alias, never Alia.
func TestListOfLists(t *testing.T) {
	m := &mapper{pkg: newPkg("db", pgx), file: newFile("q.sql"), query: "Q"}
	schema := `{"type":"array","items":{"type":"array","items":{"type":"object","properties":{"id":{"type":"integer","format":"int32"}},"required":["id"],"additionalProperties":false}}}`
	got, err := m.goType(&Type{Kind: "json", Schema: []byte(schema)}, place{name: "aliases", where: `column "aliases"`})
	if err != nil || !strings.HasSuffix(got, "[][]QAlias") {
		t.Errorf("got %q, %v", got, err)
	}
}

func TestCodecTypes(t *testing.T) {
	c := Codecs{Decimal: shopspring, UUID: "uuid.UUID", Duration: "time.Duration", Inet: "net/netip.Addr"}
	array := func(of *Type) *Type { return &Type{Kind: "array", Element: &Slot{Type: of}} }
	for _, test := range []struct {
		typ         *Type
		named, bare string // with those types, and with none
		imported    string // by the first
	}{
		{&Type{Kind: "decimal", Label: "numeric"}, "decimal.Decimal", "pgtype.Numeric", "github.com/shopspring/decimal"},
		{array(&Type{Kind: "decimal", Label: "numeric"}), "[]decimal.Decimal", "[]pgtype.Numeric", "github.com/shopspring/decimal"},
		{&Type{Kind: "uuid", Label: "uuid"}, "uuid.UUID", "uuid.UUID", "uuid"},
		{&Type{Kind: "duration", Label: "interval"}, "time.Duration", "pgtype.Interval", "time"},
		{array(&Type{Kind: "duration", Label: "interval"}), "[]time.Duration", "[]pgtype.Interval", "time"},
		{&Type{Kind: "union", Label: "inet"}, "netip.Addr", "netip.Prefix", "net/netip"},
		{&Type{Kind: "union", Label: "cidr"}, "netip.Prefix", "netip.Prefix", "net/netip"},
		{&Type{Kind: "time", Label: "time"}, "pgtype.Time", "pgtype.Time", pgtypePath},
		{&Type{Kind: "time", Label: "timetz", Offset: true}, "string", "string", ""},
		{&Type{Kind: "opaque", Label: "money"}, "decimal.Decimal", "pgtype.Numeric", "github.com/shopspring/decimal"},
		{&Type{Kind: "opaque", Label: "public.money"}, "string", "string", ""},
		{&Type{Kind: "opaque", Label: "tsvector"}, "string", "string", ""},
		{&Type{Kind: "xml", Label: "xml"}, "string", "string", ""},
		{&Type{Kind: "struct", Label: "circle"}, "pgtype.Circle", "pgtype.Circle", pgtypePath},
		{&Type{Kind: "map", Label: "public.hstore"}, "pgtype.Hstore", "pgtype.Hstore", pgtypePath},
		{&Type{Kind: "unknown"}, "any", "any", ""},
		{&Type{Kind: "range", Label: "numrange", Subtype: &Type{Kind: "decimal", Label: "numeric"}}, "pgtype.Range[decimal.Decimal]", "pgtype.Range[pgtype.Numeric]", pgtypePath},
		{&Type{Kind: "multirange", Label: "datemultirange", Subtype: &Type{Kind: "date", Label: "date"}}, "pgtype.Multirange[pgtype.Range[time.Time]]", "pgtype.Multirange[pgtype.Range[time.Time]]", "time"},
		{&Type{Kind: "range", Label: "public.floatrange", Subtype: &Type{Kind: "float", MantissaBits: 52}}, "pgtype.Range[float64]", "pgtype.Range[float64]", pgtypePath},
		{&Type{Kind: "json_encoded", Value: &Slot{Type: &Type{Kind: "decimal", Label: "numeric"}}}, "decimal.Decimal", "pgtype.Numeric", "github.com/shopspring/decimal"},
		{&Type{Kind: "json", Schema: []byte(`{"type":"string","format":"uuid"}`)}, "uuid.UUID", "uuid.UUID", "uuid"},
	} {
		for want, codecs := range map[string]Codecs{test.named: c, test.bare: {}} {
			p := newPkg("db", pgx)
			p.dialect, p.codecs = "postgres", codecs
			m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
			got, err := m.goType(test.typ, place{name: "x", where: `column "x"`})
			if got != want || (err != nil) != (want == "") {
				t.Errorf("%s %s: got %q, %v, want %q", test.typ.Kind, test.typ.Label, got, err, want)
			}
			if codecs != (Codecs{}) && test.imported != "" && !m.file.imports[test.imported] {
				t.Errorf("%s: imports %v, not %s", test.named, m.file.imports, test.imported)
			}
			if test.named == test.bare {
				break
			}
		}
	}
	if err := (Codecs{Instant: pgtypePath + ".Timestamptz"}).check(sqlLib); err == nil || !strings.Contains(err.Error(), "go.codecs.instant") {
		t.Errorf("pgx's own type on database/sql: %v", err)
	}
	if err := c.check(sqlLib); err != nil {
		t.Error(err)
	}
}

// Two statements whose JSON or whose values are the same, under one name, share a type, each under its
// own statement's name; another shape, or another name, is another type.
func TestSharedTypes(t *testing.T) {
	settings := func(themes string) *Type {
		return &Type{Kind: "json", Schema: []byte(`{"type":"object","properties":{"theme":{"enum":[` + themes + `]},"x":{}},"required":["theme"],"additionalProperties":false}`)}
	}
	statement := func(name string, param string, themes string) Descriptor {
		return Descriptor{Dialect: Dialect{Name: "postgres"}, SQL: "select 1", Params: []Slot{{Name: param, Type: settings(themes)}}}
	}
	names := []string{"a.sql", "b.sql", "c.sql", "d.sql", "e.sql"}
	outs, err := Generate(Codecs{}, "db", names, []Descriptor{
		statement("a", "settings", `"light","dark"`), statement("b", "settings", `"dark","light"`), statement("c", "settings", `"light"`), statement("d", "prefs", `"light","dark"`),
		{Dialect: Dialect{Name: "postgres"}, SQL: "select 1", Params: []Slot{{Name: "ids", Type: &Type{Kind: "json", Schema: []byte(`{"type":"array","items":{"type":"integer"}}`)}}}},
	})
	if err != nil {
		t.Fatal(err)
	}
	for name, wants := range map[string][]string{
		"a.sql.go": {"type ASettings struct", "type ATheme string", `"encoding/json"`},
		"b.sql.go": {"type BSettings = ASettings", "type BTheme = ATheme", "Settings BSettings", `BThemeDark  BTheme = "dark"`},
		"c.sql.go": {"type CSettings struct", "type CTheme string"},
		"d.sql.go": {"type DPrefs struct", "type DTheme = ATheme"},
		"e.sql.go": {"IDs []int64", "reyloJSONArg(reyloOrEmpty(q.IDs))"},
	} {
		for _, want := range wants {
			if !strings.Contains(string(outs[name]), want) {
				t.Errorf("%s has no %s:\n%s", name, want, outs[name])
			}
		}
	}
	if strings.Contains(string(outs["b.sql.go"]), `"encoding/json"`) {
		t.Errorf("b.sql.go imports what only its alias's fields need:\n%s", outs["b.sql.go"])
	}
}

// A SQLite column that isn't STRICT has the type its declaration means, or an error that names the
// casts to what it may hold.
func TestDeclaredTypes(t *testing.T) {
	if err := undecided(&Type{Kind: "union", Label: "date"}, place{name: "1", where: "parameter :1", param: true}); !strings.Contains(err.Error(), "as cast(?1 as text)") {
		t.Error(err)
	}
	loose := func(label string) *Type {
		return &Type{Kind: "union", Label: label}
	}
	for _, c := range []struct {
		typ           *Type
		column, param string
	}{
		{loose("INTEGER"), "int64", "int64"}, {loose("unsigned big int"), "int64", "int64"}, {loose("tinyint(1)"), "int64", "int64"},
		{loose("TEXT"), "string", "string"}, {loose("varchar(20)"), "string", "string"}, {loose("clob"), "string", "string"},
		{loose("BLOB"), "[]byte", "[]byte"}, {loose("REAL"), "float64", "float64"}, {loose("double precision"), "float64", "float64"}, {loose("float"), "float64", "float64"},
		{loose("BOOLEAN"), "bool", "bool"}, {loose("bool"), "bool", "bool"},
		{loose("DATE"), "time.Time", "as cast(:x as text), or cast(:x as integer) for Unix time"}, {loose("datetime"), "time.Time", ":x is declared datetime"},
		{loose("timestamp (3)"), "time.Time", ""}, {loose("timestamp with time zone"), "time.Time", ""}, {loose("uuid"), "uuid.UUID", "or cast(:x as blob) for its 16 bytes"},
		{loose("TIME"), "as cast(x as text), or cast(x as integer) for Unix time", ""}, {loose("json"), "as cast(x as text), or cast(x as real) for a number", ""},
		{loose("decimal(10,2)"), "is declared decimal(10,2), which can hold an integer, a real, text or bytes: cast it in the statement to the one it holds, as cast(x as real), or cast(x as integer) for whole numbers", ""},
		{loose("numeric"), "or cast(x as text) for a date or other text", ""}, {loose(""), "is one of several types, by its value", ""},
		{loose("bytea"), "as cast(x as blob)", ""}, {&Type{Kind: "string", Label: "date"}, "time.Time", "string"}, {&Type{Kind: "string", Label: "uuid"}, "uuid.UUID", "string"}, {&Type{Kind: "bytes", Label: "uuid"}, "uuid.UUID", "[]byte"}, {&Type{Kind: "string", Label: "TEXT"}, "string", "string"},
	} {
		for param, want := range map[bool]string{false: c.column, true: c.param} {
			slots := []Slot{{Name: "x", Type: c.typ}}
			readDeclared(slots, param)
			p := newPkg("db", sqlLib)
			p.dialect = "sqlite"
			m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
			at := place{name: "x", where: `column "x"`, param: param}
			if param {
				at.where = "parameter :x"
			}
			got, err := m.goType(slots[0].Type, at)
			if err != nil {
				got = err.Error()
			}
			if err == nil && got != want || err != nil && !strings.Contains(got, want) {
				t.Errorf("%s %s, parameter %v: %s, want %s", c.typ.Kind, c.typ.Label, param, got, want)
			}
		}
	}
}

// TestCompositeTypes declares a composite, or a table's row, once for the package, named after it, and
// refuses a row of no declared type, whose fields have no names to read them by, and what no reader here
// reads.
func TestCompositeTypes(t *testing.T) {
	text := &Type{Kind: "string", Label: "text"}
	row := func(label string, nullable bool, names ...string) *Type {
		c := &Type{Kind: "struct", Label: label}
		for _, n := range names {
			c.Fields = append(c.Fields, Slot{Name: n, Type: text, Nullable: nullable})
		}
		return c
	}
	list := func(t *Type) *Type { return &Type{Kind: "array", Element: &Slot{Type: t, Nullable: true}} }
	mood := &Type{Kind: "enum", Label: "public.mood", Of: &Type{Kind: "string"}, Values: []EnumValue{{Value: "sad"}}}
	p := newPkg("db", pgx)
	p.dialect = "postgres"
	for _, c := range []struct {
		typ  *Type
		want string
	}{
		{row("public.address", true, "street", "zip"), "Address"},
		{row("public.address", true, "street", "zip"), "Address"},
		{list(row("public.address", true, "street", "zip")), "[]*Address"},
		{row("crm.address", true, "street"), "CrmAddress"},
		{row("public.crm_address", true, "street"), "the composites crm.address and public.crm_address are both the Go type CrmAddress: read each from a package of its own"},
		{row("public.users", false, "id"), "Users"},
		{list(row("public.users", false, "id")), "[]*Users"},
		{row("record", true, "first", "last"), `column "c" is a row of no declared type, whose fields' names Postgres doesn't send`},
		{row("public.pair", true, "a b", "a_b"), `column "c" has the fields "a b" and "a_b", which are both the Go field AB`},
		{row("public.keys", true, "a,b"), `column "c": encoding/json cannot represent "a,b"`},
		{&Type{Kind: "struct", Label: "public.deep", Fields: []Slot{{Name: "tags", Type: list(list(text)), Nullable: true}}}, `column "c"'s field "tags" is an array of arrays`},
		{list(list(mood)), `column "c" is an array of arrays`},
		{list(list(text)), "[][]*string"},
		{&Type{Kind: "bytes", Label: "macaddr"}, "net.HardwareAddr"},
	} {
		m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
		got, err := m.goType(c.typ, place{name: "c", where: `column "c"`})
		if err != nil {
			got = err.Error()
		}
		if !strings.HasPrefix(got, c.want) {
			t.Errorf("%s: got %q, want %q", c.typ.Label, got, c.want)
		}
	}
	// A table's row type holds a null in any field: no value of it need be in the table.
	if decl := p.composites["Users"].decl; !strings.Contains(decl, "\tID *string `json:\"id\"`\n") {
		t.Errorf("a column that takes no null in:\n%s", decl)
	}
}

// TestUnqualified reads a composite's name off its label.
func TestUnqualified(t *testing.T) {
	for label, want := range map[string]string{"public.address": "address", `public."Card"`: "Card", `"My schema"."a.b"`: "a.b", `crm."say ""hi"""`: `say "hi"`} {
		if name := unqualified(label); name != want {
			t.Errorf("%s is %q", label, name)
		}
	}
}

// TestSelectsAll finds each statement that may return a table's columns in the table's order.
func TestSelectsAll(t *testing.T) {
	for sql, want := range map[string]bool{
		"select * from users": true, "select * # all\nfrom users": true, "select u.*, 1 as one from users u": true, "SELECT DISTINCT *\nFROM users": true, "insert into users (id) values (1) returning *": true,
		"select /* all */ * from users": true, "select * -- all\nfrom users": true, "with u as (select * from users) select id from u": true, "table users": true, "/* all */ TABLE users": true, "with c as (select 1) table users": true, "select t.id from json_table(:doc, '$[*]' columns (id int path '$.id')) t": false, "delete from users output deleted.* where id = 1": true,
		"select * except (id) from users": true, "select x.*;": true,
		"select count(*) as total from users": false, "select price * quantity as total from items": false, "select 2 * :n as twice": false, "/* a comment */ select id from users": false, "select count( * ) from users": false,
	} {
		if got := selectsAll.MatchString(sql); got != want {
			t.Errorf("%s: %v", sql, got)
		}
	}
}

// TestVectors reads a vector as floats on each database that has one, and binds MySQL's as the text its
// statement's to_vector takes.
func TestVectors(t *testing.T) {
	vector := &Type{Kind: "array", Label: "vector", Element: &Slot{Type: &Type{Kind: "float", MantissaBits: 23}}}
	for _, c := range []struct {
		target             target
		dialect, read, arg string
	}{
		{pgx, "postgres", "reyloScanAs(&r.C, reyloReadVector)", `reyloNamed("q.sql: parameter :c", reyloArg(reyloOrEmpty(q.C), reyloWriteVector))`},
		{sqlLib, "mysql", "reyloScanInto(&r.C, reyloParseMySQLVector)", "reyloVectorText(reyloOrEmpty(q.C))"},
	} {
		p := newPkg("db", c.target)
		p.dialect = c.dialect
		m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
		typ, err := m.goType(vector, place{name: "c", where: `column "c"`})
		if err != nil || typ != "[]float32" {
			t.Fatalf("%s: %q %v", c.dialect, typ, err)
		}
		slot := Slot{Name: "c", Type: vector}
		if read := m.scan(column{field: "C", typ: typ, slot: slot}); read != c.read {
			t.Errorf("%s reads with %s, want %s", c.dialect, read, c.read)
		}
		if arg := m.bind(slot, typ, "q.C"); arg != c.arg {
			t.Errorf("%s binds %s, want %s", c.dialect, arg, c.arg)
		}
	}
}

// TestStoredRow types a composite's fields by the database's types alone, so that its struct is the same
// whichever statement is read first, the row of a table that takes a null in every column included.
func TestStoredRow(t *testing.T) {
	stored := &Type{Kind: "struct", Label: "public.prefs", Fields: []Slot{
		{Name: "doc", Type: &Type{Kind: "json", Label: "jsonb", Schema: []byte(`{"type":"object","properties":{"id":{"type":"string","format":"uuid"}}}`)}, Nullable: true},
		{Name: "theme", Type: &Type{Kind: "enum", Of: &Type{Kind: "string", Label: "text"}, Values: []EnumValue{{Value: "dark"}}}, Nullable: true},
		{Name: "all", Type: &Type{Kind: "array", Label: "_text", Element: &Slot{Type: &Type{Kind: "enum", Of: &Type{Kind: "string", Label: "text"}, Values: []EnumValue{{Value: "dark"}}}, Nullable: true}}, Nullable: true},
		{Name: "place", Type: &Type{Kind: "array", Label: "public.vector", Element: &Slot{Type: &Type{Kind: "float", MantissaBits: 23}}}, Nullable: true},
	}}
	p := newPkg("db", pgx)
	p.dialect = "postgres"
	m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
	if got, err := m.goType(stored, place{name: "p", where: `column "p"`}); err != nil || got != "Prefs" {
		t.Fatalf("%s %v", got, err)
	}
	decl := p.composites["Prefs"].decl
	for _, want := range []string{"Doc json.RawMessage ", "Theme *string ", "All []*string ", "Place []float32 ", "&v.Place, reyloReadVector)"} {
		if !strings.Contains(decl, want) {
			t.Errorf("no %s in:\n%s", want, decl)
		}
	}
	if len(m.file.decls) != 0 || !p.imports["encoding/json"] {
		t.Errorf("the statement's file declares %v, and reylo.go imports %v", m.file.decls, p.imports)
	}
}

// TestStableNames keeps each generated name whatever other statements the package gains.
func TestStableNames(t *testing.T) {
	enum := func(label string, values ...string) *Type {
		e := &Type{Kind: "enum", Label: label, Of: &Type{Kind: "string"}}
		for _, v := range values {
			e.Values = append(e.Values, EnumValue{Value: v})
		}
		return e
	}
	statement := func(sql, column string, typ *Type) Descriptor {
		return Descriptor{Dialect: Dialect{Name: "postgres"}, SQL: sql, Result: &Table{Cardinality: "many", Columns: []Slot{{Name: column, Type: typ}}}}
	}
	// A database's enum has every value a statement holds, though the first holds one alone.
	outs, err := Generate(Codecs{}, "db", []string{"admins.sql", "users.sql"}, []Descriptor{
		statement("select role from users where role = 'admin'", "role", enum("public.user_role", "admin")), statement("select role,\n\t\"\"\n from users", "role", enum("public.user_role", "member", "admin")),
	})
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{`UserRoleAdmin  UserRole = "admin"`, `UserRoleMember UserRole = "member"`} {
		if !strings.Contains(string(outs["reylo.go"]), want) {
			t.Errorf("no %s in:\n%s", want, outs["reylo.go"])
		}
	}
	// The statement is the file's, whatever its text looks like in Go.
	if !strings.Contains(string(outs["users.sql.go"]), "select role,\n\t\"\"\n from users`") {
		t.Errorf("the statement changed:\n%s", outs["users.sql.go"])
	}
	// Two statements whose names and columns make one name are told so.
	_, err = Generate(Codecs{}, "db", []string{"get_user.sql", "get_user_profile.sql"}, []Descriptor{
		statement("select 1", "profile_theme", enum("", "dark")), statement("select 1", "theme", enum("", "light")),
	})
	if err == nil || !strings.Contains(err.Error(), `get_user_profile.sql: column "theme" would declare the Go type GetUserProfileTheme, which get_user.sql declares: rename one of the two files`) {
		t.Errorf("got %v", err)
	}
}

// TestGoFile names no file Go builds for one system or processor alone.
func TestGoFile(t *testing.T) {
	for source, want := range map[string]string{
		"get_user.sql": "get_user.sql.go", "windows.sql": "windows.sql.go", "load_test.sql": "load_test.sql.go", "maintenance_windows.sql": "maintenance_windows_.sql.go", "right_arm.sql": "right_arm_.sql.go",
		"list_linux_amd64.sql": "list_linux_amd64_.sql.go", "open_windows_test.sql": "open_windows_test_.sql.go", "open_windows.v2.sql": "open_windows_.v2.sql.go",
	} {
		if got := goFile(source); got != want {
			t.Errorf("%s is written to %s, want %s", source, got, want)
		}
	}
	for dir, want := range map[string]string{"type": "queriestype", "db": "db", "2024": "queries2024"} {
		if got := packageName(dir); got != want {
			t.Errorf("%s is the package %s, want %s", dir, got, want)
		}
	}
}

// TestSentText writes a statement's text into Go as it is, but for what follows a SQLite one, which mattn/go-sqlite3
// would run as another.
func TestSentText(t *testing.T) {
	for _, sql := range []string{"select 1", "select '`'", "delete from t -- old\rwhere a", "select 'a\r\nb'", "select '\ufeff\x00'", "select '\xff'"} {
		if got, err := strconv.Unquote(goString(sql)); err != nil || got != sql {
			t.Errorf("%q is written %s", sql, goString(sql))
		}
	}
	for sql, want := range map[string]string{
		"select 1": "select 1", "select 1;": "select 1", "select 1 ; -- all\n": "select 1 ", "select 1;/* a */ ;-- b": "select 1", "select 1 -- a;\n": "select 1 -- a;\n", "select ';--'": "select ';--'",
		"select 'it''s;' ; -- b": "select 'it''s;' ", "select [a;--] from t;": "select [a;--] from t", "select 1; select 2": "select 1; select 2", "select 1 /* ; */": "select 1 /* ; */", "select \"a;b\", `;`; --": "select \"a;b\", `;`",
	} {
		if got := untailed(sql); got != want {
			t.Errorf("%q is sent as %q, not %q", sql, got, want)
		}
	}
}

// TestNamesWithLineBreaks keeps a name the database or the statement gives in the comment it stands in.
func TestNamesWithLineBreaks(t *testing.T) {
	line := "a\nfunc init() {}\r//"
	outs, err := Generate(Codecs{}, "db", []string{"q.sql"}, []Descriptor{{File: "q.sql", SQL: "select 1", Dialect: Dialect{Name: "postgres"}, Result: &Table{Cardinality: "one", Columns: []Slot{
		{Name: "a", Type: &Type{Kind: "enum", Label: "public." + line, Of: &Type{Kind: "string"}, Values: []EnumValue{{Value: "x"}}}},
		{Name: "b", Type: &Type{Kind: "struct", Label: "public.b" + line, Fields: []Slot{{Name: "x", Type: &Type{Kind: "boolean"}, Nullable: true}}}},
		{Name: "c", Comment: line, Type: &Type{Kind: "json", Schema: []byte(`{"type":"object","properties":{"k":{"type":"string"}}}`)}},
	}}}})
	if err != nil {
		t.Fatal(err)
	}
	for name, src := range outs {
		if strings.Contains(string(src), "\nfunc init()") {
			t.Errorf("%s has a name's own code in it:\n%s", name, src)
		}
	}
}

// TestWiden types a column whose integer type MySQL picks as it runs the statement as one that holds each, and leaves
// those that no integer type holds to a cast.
func TestWiden(t *testing.T) {
	integer := func(label string, bits int, unsigned bool) *Type {
		return &Type{Kind: "integer", Label: label, Bits: bits, Unsigned: unsigned}
	}
	for _, c := range []struct {
		members []*Type
		want    string // the Go type, or part of the error
	}{
		{[]*Type{integer("int", 32, false), integer("bigint", 64, false)}, "int64"},
		{[]*Type{integer("tinyint", 8, true), integer("int", 32, true)}, "uint32"},
		{[]*Type{integer("smallint", 16, true), integer("smallint", 16, false)}, "int32"},
		// max(id) of an INT UNSIGNED, which MySQL may send as a BIGINT.
		{[]*Type{integer("int", 32, true), integer("bigint", 64, false)}, "int64"},
		{[]*Type{integer("bigint", 64, true), integer("bigint", 64, false)}, `column "n" is bigint unsigned or bigint, by how MySQL runs the statement, and no Go type holds each: cast it to one, as cast(x as signed)`},
		{[]*Type{integer("int", 32, false), {Kind: "float", Label: "double", MantissaBits: 52}}, `column "n" is int or double, by how`},
	} {
		one := &Type{Kind: "union", Members: c.members}
		one.widen()
		p := newPkg("db", sqlLib)
		p.dialect = "mysql"
		m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
		if got, err := m.goType(one, place{name: "n", where: `column "n"`}); got != c.want && (err == nil || !strings.Contains(err.Error(), c.want)) {
			t.Errorf("%s %v, not %s", got, err, c.want)
		}
	}
}
