package pattern

import (
	"regexp"
	"strings"
	"testing"
)

func TestGo(t *testing.T) {
	for _, c := range []struct {
		pattern, yes, no string
	}{
		{`^\d{5}$`, "12345", "12345\n"},
		{`^[\w-.]+$`, "a-b.c", "a b"},
		{`^[[&~]+$`, "[&~", "]"},
		{`^\s$`, "\u00a0", "x"},
		{`^[\s-a]$`, "-", "b"},
		{`^\S$`, "x", "\u2003"},
		{`^.$`, "x", "\u2028"},
		{`^[^]$`, "\n", ""},
		{`^\u{1F432}$`, "🐲", "x"},
		{`^\uD83D\uDC32$`, "🐲", "x"},
		{`^\p{Script=Greek}\p{Letter}\P{Lu}$`, "αxy", "axy"},
		{`^\x41\cA\0[\b]$`, "A\x01\x00\x08", "A"},
		{`^(?<year>\d+)\/\-$`, "2026/-", "2026"},
	} {
		read, err := Go(c.pattern)
		if err != nil {
			t.Errorf("%s: %v", c.pattern, err)
			continue
		}
		if re := regexp.MustCompile(read); !re.MatchString(c.yes) || re.MatchString(c.no) {
			t.Errorf("%s is read as %s, which takes %q: %t, and %q: %t", c.pattern, read, c.yes, re.MatchString(c.yes), c.no, re.MatchString(c.no))
		}
	}
	for p, want := range map[string]string{`(?=a)`: "a lookahead", `(?!a)`: "a lookahead", `(?<=a)b`: "a lookbehind", `(?<!a)b`: "a lookbehind", `(a)\1`: "a backreference", `(?<n>a)\k<n>`: "a backreference", `[^\S]`: `\S inside a class`, `a{2000}`: "repeat"} {
		if read, err := Go(p); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%s is read as %s, error %v", p, read, err)
		}
	}
}

func TestIn(t *testing.T) {
	schema := []byte(`{"pattern": "^a$", "patternProperties": {"^\\s": {"format": "date"}}, "enum": [{"pattern": "(?=no)"}], "properties": {"pattern": {"format": "uuid"}, "enum": {"pattern": "^e"}}}`)
	patterns, err := In(schema)
	if err != nil || len(patterns) != 3 || patterns["^a$"] != "^a$" || patterns["^e"] != "^e" || patterns[`^\s`] == "" {
		t.Errorf("%v %v", patterns, err)
	}
	if f := Formats(schema); strings.Join(f, " ") != "date uuid" {
		t.Errorf("formats %v", f)
	}
	if _, err := In([]byte(`{"items": {"pattern": "(?=a)"}}`)); err == nil {
		t.Error("a lookahead was read")
	}
}
