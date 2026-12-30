package checks

import (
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
	return reyloSchemaOf(schema, patterns, formats)().checked(value)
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
	s := reyloSchemaOf(`{"properties": {"a": {"default": {"n": []}, "properties": {"b": {"default": 1}}}}}`, nil, nil)()
	for range 2 {
		if got, err := s.checked(`{}`); err != nil || got != `{"a":{"n":[],"b":1}}` {
			t.Errorf("%s %v", got, err)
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
		{`{"multipleOf": 0.1}`, `1e1000000000`, "has too many digits to check"},
	} {
		if _, err := checked(t, c.schema, c.value); err == nil || err.Error() != c.want || strings.Contains(err.Error(), "secret") {
			t.Errorf("%s of %s: %v, want %s", c.value, c.schema, err, c.want)
		}
	}
}
