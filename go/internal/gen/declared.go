package gen

import (
	"fmt"
	"regexp"
	"slices"
	"strings"
)

// readDeclared gives each value of a SQLite column the type its declaration means, as every client of
// SQLite reads it. Outside a STRICT table a column holds any kind of value, which the descriptor says
// with a union labelled with the declared type; a value of another kind is an error when it is read.
// One whose declared type doesn't say what it holds keeps its union, which goType refuses. The Rust
// generator reads the same names (sqlite in rust/reylo-build/src/types.rs).
func readDeclared(slots []Slot, param bool) {
	for i := range slots {
		t := slots[i].Type
		if t == nil {
			continue
		}
		if d := declaredType(t, param); d != nil {
			d.Label, d.declared = t.Label, true
			slots[i].Type = d
			continue
		}
		readDeclared(t.Fields, param)
		if t.Value != nil {
			value := []Slot{*t.Value}
			readDeclared(value, param)
			t.Value = &value[0]
		}
		if t.Element != nil {
			element := []Slot{*t.Element}
			readDeclared(element, param)
			t.Element = &element[0]
		}
	}
}

// declaredType is the type t's SQLite declaration means, or nil where t has one of its own or the
// declaration doesn't say.
func declaredType(t *Type, param bool) *Type {
	if t.Label == "" || t.Kind != "union" && t.Kind != "string" && t.Kind != "bytes" {
		return nil
	}
	name := sqliteName(t.Label)
	if !param {
		// One a CHECK on its typeof keeps to text, or a UUID's to bytes, is one still: a driver reads a
		// date's text as a time.Time either way.
		// A result alone: SQLite compares a parameter with what the column stores, where the same
		// instant or UUID written another way is another value, and each driver writes a time.Time its
		// own way.
		switch name {
		case "date":
			return &Type{Kind: "date"}
		case "datetime", "timestamp", "timestamp without time zone":
			return &Type{Kind: "datetime"}
		case "timestamptz", "timestamp with time zone":
			return &Type{Kind: "instant"}
		case "uuid":
			return &Type{Kind: "uuid"}
		}
	}
	if t.Kind != "union" {
		return nil
	}
	if name == "bool" || name == "boolean" {
		return &Type{Kind: "boolean"}
	}
	switch sqliteAffinity(t.Label) {
	case "integer":
		return &Type{Kind: "integer", Bits: 64}
	case "text":
		return &Type{Kind: "string"}
	case "blob":
		return &Type{Kind: "bytes"}
	case "real":
		return &Type{Kind: "float", MantissaBits: 52, Infinity: true}
	}
	return nil
}

var sqliteSize = regexp.MustCompile(`\(\s*[0-9]+\s*\)`)

// sqliteName is a declared type's name, as sqlite_name in engine/core/src/structured.rs reads it: in
// lower case, a space between its words, and without its size.
func sqliteName(declared string) string {
	return strings.Join(strings.Fields(sqliteSize.ReplaceAllString(strings.ToLower(declared), "")), " ")
}

// sqliteAffinity is SQLite's affinity of a declared type, by its five rules.
func sqliteAffinity(declared string) string {
	d := strings.ToUpper(declared)
	has := func(words ...string) bool {
		for _, w := range words {
			if strings.Contains(d, w) {
				return true
			}
		}
		return false
	}
	switch {
	case has("INT"):
		return "integer"
	case has("CHAR", "CLOB", "TEXT"):
		return "text"
	case has("BLOB"), d == "":
		return "blob"
	case has("REAL", "FLOA", "DOUB"):
		return "real"
	}
	return "numeric"
}

// number says whether a type is an integer or a float by its value, as SQLite's NUMERIC cast gives.
func (t *Type) number() bool {
	return t.Kind == "union" && len(t.Members) > 0 && !slices.ContainsFunc(t.Members, func(one *Type) bool { return one.Kind != "integer" && one.Kind != "float" })
}

// undecided refuses a SQLite value whose declared type doesn't say what it holds, with the casts to
// what one of its name does, the likelier first.
func undecided(t *Type, at place) error {
	written := at.name
	switch {
	case at.param && strings.Trim(at.name, "0123456789") == "":
		written = "?" + at.name
	case at.param:
		written = ":" + at.name
	}
	cast := func(to, when string) string { return fmt.Sprintf("cast(%s as %s)%s", written, to, when) }
	if t.Label == "" {
		return fmt.Errorf("%s is one of several types, by its value: cast it in the statement to the one it holds, as %s, or %s for text", at.where, cast("real", " for a number"), cast("text", ""))
	}
	name := sqliteName(t.Label)
	var casts []string
	switch {
	case name == "numeric" || name == "num":
		casts = []string{cast("real", ""), cast("integer", " for whole numbers"), cast("text", " for a date or other text")}
	case strings.HasPrefix(name, "num") || strings.HasPrefix(name, "dec") || strings.Contains(name, "money"):
		casts = []string{cast("real", ""), cast("integer", " for whole numbers")}
	case strings.Contains(name, "date") || strings.Contains(name, "time"):
		casts = []string{cast("text", ""), cast("integer", " for Unix time")}
	case strings.Contains(name, "uuid") || strings.Contains(name, "guid"):
		casts = []string{cast("text", ""), cast("blob", " for its 16 bytes")}
	case strings.Contains(name, "binary") || name == "bytea":
		casts = []string{cast("blob", "")}
	default:
		casts = []string{cast("text", ""), cast("real", " for a number")}
	}
	return fmt.Errorf("%s is declared %s, which can hold an integer, a real, text or bytes: cast it in the statement to the one it holds, as %s", at.where, t.Label, strings.Join(casts, ", or "))
}
