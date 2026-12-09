package gen

import (
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"testing"
)

// TestPostgresTextInJSON holds postgresTextInJSON to engine/core/src/schema.rs's POSTGRES_TEXT_IN_JSON.
func TestPostgresTextInJSON(t *testing.T) {
	src, err := os.ReadFile(filepath.Join("..", "..", "..", "engine", "core", "src", "schema.rs"))
	if err != nil {
		t.Fatal(err)
	}
	_, list, ok := strings.Cut(string(src), "pub const POSTGRES_TEXT_IN_JSON: &[&str] = &[")
	if !ok {
		t.Fatal("schema.rs has no POSTGRES_TEXT_IN_JSON")
	}
	list, _, _ = strings.Cut(list, "];")
	var want []string
	for _, m := range regexp.MustCompile(`"([^"]+)"`).FindAllStringSubmatch(list, -1) {
		want = append(want, m[1])
	}
	var got []string
	for n := range postgresTextInJSON {
		got = append(got, n)
	}
	sort.Strings(want)
	sort.Strings(got)
	if strings.Join(got, " ") != strings.Join(want, " ") {
		t.Errorf("postgresTextInJSON is\n%v\nschema.rs's list is\n%v", got, want)
	}
}

// TestInDocument types a value inside a JSON document as the JSON its database writes there, and
// refuses on pgx a type pgx reads only once the program registers it.
func TestInDocument(t *testing.T) {
	element := func(e *Type) *Slot { return &Slot{Type: e} }
	for _, c := range []struct {
		target  target
		dialect string
		typ     *Type
		inJSON  bool
		want    string // a Go type, or the start of an error
	}{
		{pgx, "postgres", &Type{Kind: "float", MantissaBits: 52, NaN: true, Infinity: true}, true, "JSONFloat"},
		{pgx, "postgres", &Type{Kind: "float", MantissaBits: 52, NaN: true, Infinity: true}, false, "float64"},
		{sqlLib, "mysql", &Type{Kind: "float", MantissaBits: 52}, true, "float64"},
		{sqlLib, "sqlite", &Type{Kind: "float", MantissaBits: 52, Infinity: true}, true, "JSONFloat"},
		{pgx, "postgres", &Type{Kind: "decimal"}, true, "pgtype.Numeric"},
		{sqlLib, "mysql", &Type{Kind: "decimal"}, true, "json.Number"},
		{sqlLib, "mysql", &Type{Kind: "decimal"}, false, "string"},
		{pgx, "postgres", &Type{Kind: "bytes"}, true, "JSONBytes"},
		{sqlLib, "mysql", &Type{Kind: "bytes"}, true, "string"},
		{pgx, "postgres", &Type{Kind: "duration"}, true, "string"},
		{pgx, "postgres", &Type{Kind: "instant"}, true, "string"},
		{pgx, "postgres", &Type{Kind: "instant"}, false, "time.Time"},
		{sqlLib, "sqlite", &Type{Kind: "enum", Of: &Type{Kind: "integer", Bits: 64}, Values: []EnumValue{{Value: "1"}}}, false, "int64"},
		{sqlLib, "mysql", &Type{Kind: "enum", Of: &Type{Kind: "boolean"}, Values: []EnumValue{{Value: "true"}}}, true, "bool"},
		{sqlLib, "mysql", &Type{Kind: "array", Label: "bit", Element: element(&Type{Kind: "boolean"})}, true, "string"},
		{pgx, "postgres", &Type{Kind: "array", Element: element(&Type{Kind: "enum", Of: &Type{Kind: "text"}, Values: []EnumValue{{Value: "a"}}})}, false, "[]QC"},
		{pgx, "postgres", &Type{Kind: "array", Element: element(&Type{Kind: "json"})}, false, "column \"c\" is an array of JSON documents"},
		{sqlLib, "mysql", &Type{Kind: "instant"}, true, "string"},
		{pgx, "postgres", &Type{Kind: "date"}, true, "string"},
		{pgx, "postgres", &Type{Kind: "struct", Label: "inet"}, true, "string"},
		{pgx, "postgres", &Type{Kind: "struct", Label: "inet"}, false, "netip.Prefix"},
		{pgx, "postgres", &Type{Kind: "integer", Bits: 32, Label: "oid"}, true, "string"},
		{pgx, "postgres", &Type{Kind: "integer", Bits: 32, Label: "oid"}, false, "int32"},
		{pgx, "postgres", &Type{Kind: "array", Label: "bit", Element: element(&Type{Kind: "boolean"})}, false, "column \"c\" is bit"},
		{pgx, "postgres", &Type{Kind: "array", Label: "bit", Element: element(&Type{Kind: "boolean"})}, true, "string"},
		{pgx, "postgres", &Type{Kind: "array", Element: element(&Type{Kind: "enum", Label: "public.role"})}, false, "column \"c\" is an array of the enum public.role"},
		{pgx, "postgres", &Type{Kind: "struct", Label: "public.point", Fields: []Slot{{Name: "x", Type: &Type{Kind: "integer", Bits: 32}}}}, false, "column \"c\" is the composite public.point"},
		{pgx, "postgres", &Type{Kind: "struct", Label: "public.point", Fields: []Slot{{Name: "x", Type: &Type{Kind: "integer", Bits: 32}}}}, true, "QC"},
		{sqlLib, "mysql", &Type{Kind: "array", Label: "set", Distinct: true, Element: element(&Type{Kind: "enum"})}, true, "string"},
		{pgx, "postgres", &Type{Kind: "array", Distinct: true, Element: element(&Type{Kind: "enum", Of: &Type{Kind: "text"}, Values: []EnumValue{{Value: "a"}}})}, true, "[]QC"},
		{sqlLib, "sqlite", &Type{Kind: "boolean"}, true, "bool"},
		{sqlLib, "sqlite", &Type{Kind: "boolean"}, false, "bool"},
		{sqlLib, "sqlserver", &Type{Kind: "uuid"}, true, "uuid.UUID"},
		{sqlLib, "mysql", &Type{Kind: "integer", Bits: 128}, false, "column \"c\" is integer, which has no Go type"},
		{sqlLib, "mysql", &Type{Kind: "unknown"}, true, "json.RawMessage"},
		{sqlLib, "mysql", &Type{Kind: "struct", Fields: []Slot{{Name: "role", Type: &Type{Kind: "text"}, Optional: true}}}, false, "column \"c\"'s member role? takes its column's default"},
	} {
		p := newPkg("db", c.target)
		p.dialect = c.dialect
		m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
		got, err := m.goType(c.typ, place{name: "c", where: `column "c"`, inJSON: c.inJSON, param: c.typ.Kind == "struct" && c.typ.Label == ""})
		if err != nil {
			got = err.Error()
		}
		if !strings.HasPrefix(got, c.want) {
			t.Errorf("%s %s %+v (in JSON %v): got %q, want %q", c.target, c.dialect, *c.typ, c.inJSON, got, c.want)
		}
	}
}
