package checks

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/reylosql/reylo/go/internal/pattern"
)

var formats = map[string]func(string) bool{
	"date": reyloIsDate, "time": reyloIsTime, "date-time": reyloIsDateTime, "ipv4": reyloIsIPv4, "ipv6": reyloIsIPv6,
	"uuid": reyloIsUUID, "email": reyloIsEmail, "uri": reyloIsURI, "hostname": reyloIsHostname,
}

// refused says whether a schema has a keyword the engine refuses.
func refused(schema any) bool {
	switch s := schema.(type) {
	case []any:
		return slices.ContainsFunc(s, refused)
	case map[string]any:
		for key, sub := range s {
			_, whole := sub.(bool)
			if slices.Contains([]string{"$ref", "$defs", "definitions", "$dynamicRef", "$dynamicAnchor", "$recursiveRef", "$recursiveAnchor", "$anchor", "$id", "$vocabulary", "unevaluatedItems", "contentSchema"}, key) ||
				key == "unevaluatedProperties" && !whole || key == "$schema" && sub != "https://json-schema.org/draft/2020-12/schema" || refused(sub) {
				return true
			}
		}
	}
	return false
}

// TestSuite runs the official JSON Schema Test Suite's draft 2020-12, in the checkout REYLO_JSON_SCHEMA_SUITE
// names, but for the keywords the engine refuses and the patterns Go has no regular expression for.
func TestSuite(t *testing.T) {
	suite := os.Getenv("REYLO_JSON_SCHEMA_SUITE")
	if suite == "" {
		t.Skip("REYLO_JSON_SCHEMA_SUITE is unset: lab/json-schema-suite fetches a checkout into .suite")
	}
	dir := filepath.Join(suite, "tests", "draft2020-12")
	files, _ := filepath.Glob(filepath.Join(dir, "*.json"))
	files = slices.DeleteFunc(files, func(f string) bool {
		return slices.Contains([]string{"ref.json", "refRemote.json", "anchor.json", "defs.json", "dynamicRef.json", "vocabulary.json", "infinite-loop-detection.json", "unevaluatedItems.json", "format.json", "content.json", "default.json"}, filepath.Base(f))
	})
	for _, f := range []string{"date-time", "date", "time", "email", "ipv4", "ipv6", "uuid", "hostname", "uri", "unknown"} {
		files = append(files, filepath.Join(dir, "optional", "format", f+".json"))
	}
	for _, f := range []string{"bignum", "ecmascript-regex", "non-bmp-regex", "float-overflow"} {
		files = append(files, filepath.Join(dir, "optional", f+".json"))
	}
	passed, skipped, unread := 0, 0, 0
	for _, f := range files {
		b, err := os.ReadFile(f)
		if err != nil {
			t.Fatal(err)
		}
		var groups []struct {
			Description string
			Schema      json.RawMessage
			Tests       []struct {
				Description string
				Data        json.RawMessage
				Valid       bool
			}
		}
		if err := json.Unmarshal(b, &groups); err != nil {
			t.Fatal(err)
		}
		for _, g := range groups {
			var schema any
			json.Unmarshal(g.Schema, &schema)
			if refused(schema) {
				skipped += len(g.Tests)
				continue
			}
			patterns, err := pattern.In(g.Schema)
			if err != nil {
				t.Logf("%s: %s: %v", filepath.Base(f), g.Description, err)
				unread += len(g.Tests)
				continue
			}
			s := reyloSchemaOf(string(g.Schema), patterns, formats)()
			for _, c := range g.Tests {
				_, err := s.checked(string(c.Data), false)
				if (err == nil) != c.Valid {
					t.Errorf("%s: %s: %s: got %v, valid is %t", filepath.Base(f), g.Description, c.Description, err, c.Valid)
					continue
				}
				passed++
			}
		}
	}
	t.Logf("%d passed, %d of refused keywords, %d of patterns Go doesn't read", passed, skipped, unread)
	if passed < 1000 {
		t.Errorf("the suite ran %d tests", passed)
	}
}
