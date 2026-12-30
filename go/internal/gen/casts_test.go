package gen

import (
	"encoding/json"
	"strings"
	"testing"
)

// TestHoldsNoMore leaves a value unchecked only where its Go type holds every one to the schema: never where a nil
// list or map inside it is written as a null, nor where its type is any JSON.
func TestHoldsNoMore(t *testing.T) {
	for schema, want := range map[string]bool{
		`{"type": "string", "title": "a name"}`:           true,
		`{"type": "array", "items": {"type": "integer"}}`: true,
		`{"type": "object", "properties": {"a": {"type": "string"}, "b": {"type": "object", "properties": {"c": {"type": "number"}}}}, "required": ["a"], "additionalProperties": false}`: true,
		`{}`: true,
		`{"type": "array", "items": {"type": "object", "properties": {"a": {"type": "boolean"}}}}`: true,
		`{"type": "object"}`: false,
		`{"type": "array", "items": {"type": "array", "items": {"type": "string"}}}`:              false,
		`{"type": "array", "items": {"type": "object"}}`:                                          false,
		`{"type": "object", "properties": {"tags": {"type": "array"}}, "required": ["tags"]}`:     false,
		`{"type": "object", "properties": {"a_b": {"type": "string"}, "aB": {"type": "string"}}}`: false,
		`{"type": "object", "properties": {"MarshalJSON": {"type": "string"}}}`:                   false,
		`{"type": "object", "properties": {"a": {"type": "string"}}, "required": ["b"]}`:          false,
		`{"type": "null"}`:                   false,
		`{"type": ["string", "null"]}`:       false,
		`{"type": "string", "maxLength": 3}`: false,
		`{"type": "object", "properties": {"a": {"type": "string", "default": "x"}}}`: false,
		`{"required": ["a"]}`: false,
		`false`:               false,
	} {
		if got := holdsNoMore(json.RawMessage(schema), json.RawMessage(schema)); got != want {
			t.Errorf("%s: %t", schema, got)
		}
	}
	// The engine's schema leaves out an optional key of any type, and has a union for a list of types.
	for _, c := range []struct {
		schema, typ string
		want        bool
	}{
		{`{"type": "object", "properties": {"meta": {}}}`, `{"type": "object"}`, false},
		{`{"type": "object", "properties": {"id": {"type": "integer"}, "meta": {"title": "x"}}}`, `{"type": "object", "properties": {"id": {"type": "integer"}}}`, true},
		{`{"type": "object", "properties": {"id": {"type": "integer"}, "meta": {"type": "string"}}}`, `{"type": "object", "properties": {"id": {"type": "integer"}}}`, false},
		{`{"type": "string"}`, `{"anyOf": [{"type": "string"}, {"type": "null"}]}`, false},
		{`{"type": "string"}`, ``, false},
	} {
		if got := holdsNoMore(json.RawMessage(c.schema), json.RawMessage(c.typ)); got != c.want {
			t.Errorf("%s of the type %s: %t", c.schema, c.typ, got)
		}
	}
}

// TestWellFormed refuses a schema whose check would mean nothing, by the place of what is wrong.
func TestWellFormed(t *testing.T) {
	for schema, want := range map[string]string{
		`{"properties": [1]}`:                               "the schema's /properties must be an object",
		`{"type": 5}`:                                       "the schema's /type must be one of null",
		`{"items": {"type": ["string", 5]}}`:                "the schema's /items/type must be one of null",
		`{"anyOf": [true, {"required": [1]}]}`:              "the schema's /anyOf/1/required must be a list of names",
		`{"dependentRequired": {"a": "b"}}`:                 "the schema's /dependentRequired/a must be a list of names",
		`{"maxLength": 2.5}`:                                "the schema's /maxLength must be a whole number",
		`{"properties": {"a": 1}}`:                          "the schema's /properties/a must be an object, true or false",
		`{"minItems": 1e30, "maxLength": 2.0, "x-note": 5}`: "",
		`{"enum": [{"type": 5}], "default": {"items": 1}}`:  "",
	} {
		if err := wellFormed(json.RawMessage(schema)); (err == nil) != (want == "") || err != nil && !strings.HasPrefix(err.Error(), want) {
			t.Errorf("%s: %v, not %s", schema, err, want)
		}
	}
}

// TestCastSchemas names each cast's schema apart, and gives a parameter left out the default its schema has.
func TestCastSchemas(t *testing.T) {
	p := newPkg("db", pgx)
	p.dialect = "postgres"
	m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
	long := json.RawMessage(`{"type": "string", "maxLength": 3}`)
	docs, err := m.castSchemas(Slot{Name: "doc", JSONCasts: []JSONCast{{Member: "a", Schema: long}}})
	if err != nil {
		t.Fatal(err)
	}
	whole := Slot{Name: "doc_a", Type: &Type{Kind: "json", Schema: long}, Optional: true, JSONCasts: []JSONCast{{Schema: long}, {Schema: long}}}
	if m.casts, err = m.castSchemas(whole); err != nil {
		t.Fatal(err)
	}
	if a, b := docs["a"][0], m.casts[""]; a != "qDocASchema" || len(b) != 2 || b[0] != "qDocASchema2" || b[1] != "qDocASchema3" {
		t.Errorf("the schemas are %s and %v", a, b)
	}
	if got, want := m.written(whole, "*string", "q.DocA"), "reyloHeld(qDocASchema3, true, reyloHeld(qDocASchema2, true, reyloGiven(qDocASchema2, reyloJSONOrNull(q.DocA))))"; got != want {
		t.Errorf("sent as\n%s\nnot\n%s", got, want)
	}
}
