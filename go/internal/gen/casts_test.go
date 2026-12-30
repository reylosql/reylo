package gen

import (
	"strings"
	"testing"
)

// TestCasts holds a JSON parameter, and each JSON member of a row, to the schemas their casts write, where those
// say more than the Go type does.
func TestCasts(t *testing.T) {
	integer := &Type{Kind: "json", Label: "jsonb", Schema: []byte(`{"type":"integer"}`)}
	rows := &Type{Kind: "array", Element: &Slot{Type: &Type{Kind: "struct", Fields: []Slot{{Name: "id", Type: &Type{Kind: "integer", Bits: 32, Label: "int4"}}, {Name: "doc", Type: integer, Nullable: true}}}}}
	cast := func(member string, schemas ...string) (casts []JSONCast) {
		for _, s := range schemas {
			casts = append(casts, JSONCast{Member: member, Schema: []byte(s)})
		}
		return casts
	}
	generate := func(prm Slot) (string, error) {
		outs, err := Generate(pgx, Codecs{}, "db", []string{"least.sql"}, []Descriptor{{Dialect: Dialect{Name: "postgres"}, SQL: "select 1", Kind: "select", Params: []Slot{prm}}})
		return string(outs["least.sql.go"]) + string(outs["reylo.go"]), err
	}
	for _, c := range []struct {
		prm  Slot
		want []string
	}{
		{Slot{Name: "p", Type: integer, JSONCasts: cast("", `{"type":"integer","minimum":1}`)}, []string{"var leastPSchema = reyloSchemaOf(`{\"type\":\"integer\",\"minimum\":1}`, nil, nil)\n", `reyloNamed("least.sql: parameter :p", reyloHeld(leastPSchema, reyloJSONArg(q.P)))`, "func reyloSchemaOf("}},
		{Slot{Name: "p", Type: integer, JSONCasts: cast("", `{"maximum":9}`, `false`)}, []string{`reyloHeld(leastPSchema2, reyloHeld(leastPSchema, `}},
		{Slot{Name: "p", Type: integer, Nullable: true, JSONCasts: cast("", "{\"pattern\":\"^`\\\\s\",\"format\":\"email\"}")}, []string{"var leastPSchema = reyloSchemaOf(\"", `map[string]func(string) bool{"email": reyloIsEmail}`, "reyloJSONOrNull(q.P)", "func reyloIsEmail(", "func reyloIsIPv6("}},
		{Slot{Name: "r", Type: rows, JSONCasts: cast("doc", `{"type":"integer","multipleOf":2}`)}, []string{"var leastRDocSchema = ", `{name: "doc", value: reyloHeldMember(leastRDocSchema, r.Doc), null: true}`, `{name: "id", value: r.ID}`}},
	} {
		got, err := generate(c.prm)
		if err != nil {
			t.Error(err)
		}
		for _, want := range c.want {
			if !strings.Contains(got, want) {
				t.Errorf("%s: no %s in\n%s", c.prm.JSONCasts, want, got[:min(len(got), 3000)])
			}
		}
	}
	// One that says only what the Go type does is not checked again.
	if got, err := generate(Slot{Name: "p", Type: integer, JSONCasts: cast("", `{"$schema":"x","title":"n","type":"integer"}`)}); err != nil || strings.Contains(got, "reyloSchema") {
		t.Errorf("%v\n%s", err, got)
	}
	for schema, want := range map[string]string{`{"pattern":"^(?!a)"}`: "parameter :p: the pattern ^(?!a) has a lookahead, which Go's regexp doesn't read: check it before calling the query", `{"format":"regex"}`: "parameter :p: Go can't check the format regex"} {
		if _, err := generate(Slot{Name: "p", Type: integer, JSONCasts: cast("", schema)}); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%s: %v", schema, err)
		}
	}
}
