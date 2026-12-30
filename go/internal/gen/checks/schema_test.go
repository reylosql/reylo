package checks

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/reylosql/reylo/go/internal/pattern"
)

func checked(t *testing.T, schema, value string) (string, error) {
	t.Helper()
	patterns, err := pattern.In([]byte(schema))
	if err != nil {
		t.Fatal(err)
	}
	return reyloSchemaOf(schema, patterns, nil, formats)().checked(value)
}

// TestDefaults fills in what a document leaves out, as TypeScript's run time does, and keeps the rest as written.
func TestDefaults(t *testing.T) {
	for _, c := range []struct{ schema, value, want string }{
		{`{"properties": {"a": {"default": 1}}}`, `{"b": 1.50, "z": null}`, `{"b":1.50,"z":null,"a":1}`},
		{`{"properties": {"a": {"default": 1}}}`, `{ "a": null }`, `{ "a": null }`},
		{`{"properties": {"a": {"default": {}, "properties": {"b": {"default": "x"}}}}}`, `{}`, `{"a":{"b":"x"}}`},
		{`{"items": {"properties": {"a": {"default": [1]}}}}`, `[{}, {"a": 2}]`, `[{"a":[1]},{"a":2}]`},
		{`{"prefixItems": [{}, {"default": 2}, {"default": 3}]}`, `[1]`, `[1,2,3]`},
		{`{"prefixItems": [{}, {"default": 2}]}`, `[]`, `[]`},
		{`{"patternProperties": {"^x": {"properties": {"a": {"default": 1}}}}, "additionalProperties": {"properties": {"a": {"default": 2}}}}`, `{"x1": {}, "y": {}}`, `{"x1":{"a":1},"y":{"a":2}}`},
		{`{"allOf": [{"properties": {"a": {"default": 1}}}], "required": ["a"]}`, `{}`, `{"a":1}`},
		{`{"dependentSchemas": {"k": {"properties": {"a": {"default": 1}}}}}`, `{"k": 0}`, `{"k":0,"a":1}`},
		{`{"if": {"required": ["k"]}, "then": {"properties": {"a": {"default": 1}}}, "else": {"properties": {"b": {"default": 2}}}}`, `{}`, `{"b":2}`},
		{`{"anyOf": [{"properties": {"a": {"default": 1}}}]}`, `{}`, `{}`},
	} {
		if got, err := checked(t, c.schema, c.value); err != nil || got != c.want {
			t.Errorf("%s of %s: %s %v, want %s", c.value, c.schema, got, err, c.want)
		}
	}
	// One schema serves many calls, and none leaves its values in it.
	s := reyloSchemaOf(`{"properties": {"a": {"default": {"n": []}, "properties": {"b": {"default": 1}}}}}`, nil, nil, nil)()
	for range 2 {
		if got, err := s.checked(`{}`); err != nil || got != `{"a":{"n":[],"b":1}}` {
			t.Errorf("%s %v", got, err)
		}
	}
}

// TestUnread fails a call, and never the program, where its Go can't read a pattern that the generator's could.
func TestUnread(t *testing.T) {
	s := reyloSchemaOf(`{"pattern": "^\\p{Later}"}`, map[string]string{`^\p{Later}`: `^\p{Later}`}, nil, nil)()
	if _, err := s.checked(`"a"`); err == nil || !strings.HasPrefix(err.Error(), `can't be held to the pattern ^\p{Later}: `) {
		t.Error(err)
	}
}

// TestNil gives a nil slice or map of a Go type, which encoding/json writes as null, as an empty one, and no other
// null in the place of one.
func TestNil(t *testing.T) {
	const schema = `{"properties": {"tags": {"type": "array"}, "a/b": {"type": "object", "properties": {"c": {"default": 1}}}, "more": {"items": {"type": "array"}}, "raw": {"type": "array"}}}`
	s := reyloSchemaOf(schema, nil, map[string]string{"/properties/tags": "[]", "/properties/a~1b": "{}", "/properties/more/items": "[]"}, nil)()
	for range 2 {
		if got, err := s.checked(`{"tags":null,"a/b":null,"more":[null]}`); err != nil || got != `{"tags":[],"a/b":{"c":1},"more":[[]]}` {
			t.Errorf("%s %v", got, err)
		}
	}
	if _, err := s.checked(`{"raw":null}`); err == nil || err.Error() != "/raw must be array, and is null" {
		t.Error(err)
	}
}

// TestNumbers compares numbers by their exact values, whatever their exponents, in no more room than their text.
func TestNumbers(t *testing.T) {
	long := strings.Repeat("7", 200000)
	for _, c := range []struct {
		a, b string
		want int
	}{
		{"1", "1.0", 0}, {"-0", "0e9", 0}, {"100", "1e2", 0}, {"1e-2", "0.0100", 0}, {"12", "123", -1}, {"-12", "-123", 1}, {"0.12", "0.123", -1}, {"9", "10", -1},
		{"1e1000000000", "2e999999999", 1}, {"-1e99999999999999999999", "-5", -1}, {"1e-99999999999999999999", "0", 1}, {long, long + "e1", -1}, {"0.00001e5", "1", 0},
	} {
		if got := reyloCompare(json.Number(c.a), json.Number(c.b)); got != c.want {
			t.Errorf("%.20s and %.20s: %d, not %d", c.a, c.b, got, c.want)
		}
	}
	for _, c := range []struct {
		n, by string
		want  bool
	}{
		{"0.3", "0.1", true}, {"0.35", "0.1", false}, {"1e1000000000", "0.3", false}, {"3e1000000000", "0.3", true}, {"0", "7", true}, {"-14", "7", true}, {"1", "3", false}, {"5", "0", false},
		{"1e-3", "5e-4", true}, {"12", "1e1", false}, {"1.5", "1e-1000000000", true}, {"1e-1000000000", "1", false}, {long, "7", true}, {long, "13", false}, {"64", "128", false}, {"6.4e2", "128", true},
	} {
		if got := reyloNumberOf(json.Number(c.n)).multipleOf(reyloNumberOf(json.Number(c.by))); got != c.want {
			t.Errorf("%.20s is a multiple of %s: %t", c.n, c.by, got)
		}
	}
}

// TestErrors names the place of the first value a schema doesn't take, and never shows the value.
func TestErrors(t *testing.T) {
	for _, c := range []struct{ schema, value, want string }{
		{`false`, `1`, "is no value the schema allows"},
		{`{"type": "integer", "minimum": 1}`, `0`, "must be at least 1"},
		{`{"type": ["string", "null"]}`, `12345`, "must be string or null, and is integer"},
		{`{"enum": ["a", 1]}`, `"secret"`, `must be "a" or 1`},
		{`{"properties": {"a/b": {"items": {"maxLength": 2}}}}`, `{"a/b": ["ok", "secret"]}`, "/a~1b/1 must be at most 2 characters long"},
		{`{"properties": {"100%": {"const": 1}}}`, `{"100%": 2}`, "/100% must be 1"},
		{`{"required": ["a"]}`, `{}`, `must have the key "a"`},
		{`{"additionalProperties": false}`, `{"b": 1}`, "/b is a key the schema doesn't allow"},
		{`{"propertyNames": {"pattern": "^a"}}`, `{"b": 1}`, "/b is a key whose name the schema doesn't allow: it must match the pattern ^a"},
		{`{"format": "uuid"}`, `"x"`, "must be a uuid"},
		{`{"uniqueItems": true}`, `[1, 2, 1.0]`, "must have no two equal items, and items 1 and 3 are"},
		{`{"anyOf": [{"type": "string"}, {"type": "null"}]}`, `1`, "must be one of the 2 its anyOf allows"},
		{`{"multipleOf": 0.3}`, `1e1000000000`, "must be a multiple of 0.3"},
		{`{"maximum": 1e400}`, `1e99999999999999999999`, "must be at most 1e400"},
		{`{"enum": [1e2, 0.5, -1e-9, 1e30]}`, `1`, "must be 100 or 0.5 or -0.1e-8 or 0.1e31"},
		{`{"maxLength": 1e30, "minLength": 1.0}`, `""`, "must be at least 1 characters long"},
		{`{}`, `{"a": 1} {"b": 2}`, "isn't JSON"},
		{`{"properties": {"size": {"minimum": 0}}}`, `{"size": -1, "size": 1}`, `has the key "size" twice`},
		{`{}`, ` `, "is empty, where JSON was expected"},
		{`{}`, "\"\xff\"", "is text that isn't valid UTF-8"},
		{`{}`, strings.Repeat("[", 20000) + strings.Repeat("]", 20000), "isn't JSON"},
		{`{"properties": {"a": {"default": 1}}}`, `{"b": "x\ud800\u0041"}`, "half of a surrogate pair can't be written again beside a default: give the document its defaults"},
	} {
		if _, err := checked(t, c.schema, c.value); err == nil || err.Error() != c.want || strings.Contains(err.Error(), "secret") {
			t.Errorf("%s of %s: %v, want %s", c.value, c.schema, err, c.want)
		}
	}
}
