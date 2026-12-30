package gen

import (
	"fmt"
	"slices"
	"strings"
)

// A value in a document that a statement builds has the Go type its column has. No column holds it, though, so
// that the readers here take it from the JSON its database writes for it: a number, a truth value and text as
// encoding/json reads them, and any other through what reads its column's text.

// docType is the Go type of a value in a document where it isn't the one its column has: an object, a list or a
// map of its parts, what holds each of several types, or, where no Go type does, its JSON. "" is its column's.
func (m *mapper) docType(t *Type, at place) (string, error) {
	raw := func() (string, error) { return m.file.named("encoding/json.RawMessage"), nil }
	switch {
	case t.Kind == "json" || m.pkg.builtIn(t) != "" || m.pkg.money(t) || t.network() != "":
		return "", nil
	case t.Kind == "struct" && !postgresText(t):
		return m.structType(t.Fields, nil, at)
	case t.Kind == "map" && t.Value != nil:
		v, err := m.slotType(*t.Value, at.element("each value"))
		if err != nil {
			return "", err
		}
		return "map[string]" + v, nil
	case written(t) && (t.Label == "" || !m.pkg.deep(t)):
		if t.Element == nil || t.Element.Type == nil || t.Element.Type.Kind == "never" {
			m.file.imports["encoding/json"] = true
			return "[]json.RawMessage", nil
		}
		el, err := m.slotType(*t.Element, at.element("each element"))
		if err != nil {
			return "", err
		}
		return "[]" + el, nil
	case t.Kind == "union" && !t.declared:
		if one := m.oneOf(t); one != nil {
			return m.goType(one, at)
		}
		return raw()
	case slices.Contains([]string{"tuple", "tagged_union", "intersection", "table", "null", "never", "unknown", "opaque", "geometry"}, t.Kind):
		return raw()
	}
	return "", nil
}

// written says whether t is a list a document is written as: one a statement makes of JSON, or an array of the
// database's, whose elements are each written by their own type.
func written(t *Type) bool {
	return t.Kind == "array" && t.Label != "bit" && !isSet(t) && !isVector(t) && !postgresText(t) && pgxType(t) == ""
}

// inQuotes says whether a database writes a value of t in a document as text.
func (m *mapper) inQuotes(t *Type) bool {
	switch t.Kind {
	case "string", "enum", "uuid":
		return true
	case "bytes", "date", "datetime", "instant", "zoned_datetime", "time", "duration", "range", "multirange", "xml":
		// SQLite writes what its column stores, which may be a number.
		return m.pkg.dialect != "sqlite"
	}
	return m.pkg.dialect == "postgres" && postgresText(t) || isSet(t)
}

// oneOf is the type that holds a value of any of a union's: the text or the number it is written as. JSON doesn't
// say which type one came from. nil is for those no type holds.
func (m *mapper) oneOf(t *Type) *Type {
	var texts, integers, decimals, floats int
	var signed, unsigned int // the widest of each
	for _, one := range t.Members {
		switch one = valueKind(one); {
		case m.inQuotes(one):
			texts++
		case one.Kind == "integer" && one.Bits > 0 && one.Bits <= 64:
			integers++
			if one.Unsigned {
				unsigned = max(unsigned, one.Bits)
			} else {
				signed = max(signed, one.Bits)
			}
		case one.Kind == "decimal":
			decimals++
		case one.Kind == "float":
			floats++
		}
	}
	switch n := len(t.Members); {
	case texts == n:
		return &Type{Kind: "string"}
	case integers == n && signed == 0:
		return &Type{Kind: "integer", Bits: unsigned, Unsigned: true}
	case integers == n && 2*unsigned <= 64:
		// A signed type of twice an unsigned one's width holds it.
		return &Type{Kind: "integer", Bits: max(signed, 2*unsigned)}
	case integers+decimals == n:
		return &Type{Kind: "decimal", Label: "numeric"}
	case integers+decimals+floats == n:
		return &Type{Kind: "number"}
	}
	return nil
}

// fromJSON is the reader of a value in a document, of the slot s and the Go type typ: a func(*typ, []byte) error.
func (m *mapper) fromJSON(s Slot, typ string) string {
	use := func(name string) string {
		m.pkg.uses[name] = true
		return name
	}
	t := valueKind(s.Type)
	nullable := s.Nullable || t.Kind == "json" && admitsNull(t.Schema)
	switch {
	case strings.HasPrefix(typ, "*"):
		return use("reyloJSONOrNil") + "(" + m.fromJSON(Slot{Type: s.Type}, typ[1:]) + ")"
	case typ == "json.RawMessage":
		return use("reyloJSONRaw")
	case nullable && isSlice(typ):
		// A stored value's schema says that it may be null, whatever its slot says.
		read := use("reyloJSON") + "[" + typ + "]"
		if t.Kind != "json" {
			read = m.fromJSON(Slot{Type: s.Type}, typ)
		}
		return use("reyloJSONOrZero") + "(" + read + ")"
	case t.Kind == "json" || typ == hstore:
		return use("reyloJSON") + "[" + typ + "]"
	case t.Kind == "struct" && !postgresText(t):
		return "(*" + typ + ").reyloKeys"
	case t.Kind == "map" && strings.HasPrefix(typ, "map["):
		return use("reyloJSONMap") + "(" + m.fromJSON(*t.Value, strings.TrimPrefix(typ, "map[string]")) + ")"
	case written(t):
		if typ == "[]json.RawMessage" {
			return use("reyloJSONList") + "(" + use("reyloJSONRaw") + ")"
		}
		if element, ok := strings.CutPrefix(typ, "pgtype.Array["); ok {
			array := "reyloJSONArray"
			if valueKind(t.Element.Type).Kind == "json" {
				// A list in it is a value as well as one more dimension, and JSON doesn't say which.
				array = "reyloJSONArrayOfJSON"
			}
			return use(array) + "(" + m.fromJSON(*t.Element, strings.TrimSuffix(element, "]")) + ")"
		}
		return use("reyloJSONList") + "(" + m.fromJSON(*t.Element, strings.TrimPrefix(typ, "[]")) + ")"
	case t.Kind == "union" && !t.declared && t.network() == "" && m.pkg.builtIn(t) == "":
		if t = m.oneOf(t); t.Kind == "number" {
			return use("reyloJSON") + "[" + typ + "]"
		}
	}
	plain := t.Kind == "string" && m.pkg.builtIn(t) == "" || t.Kind == "enum" || t.Kind == "uuid"
	if m.pkg.target == pgx {
		if plain || t.Kind == "boolean" || t.Kind == "integer" && !postgresText(t) {
			return use("reyloJSON") + "[" + typ + "]"
		}
		read := m.readAs(t, typ, "")
		switch t.Kind {
		case "datetime", "instant":
			read = use("reyloSpaced") + "(" + read + ")"
		case "bytes":
			if t.hardware() == "" {
				read = use("reyloReadBytea")
			}
		}
		return use("reyloInJSON") + "(" + read + ")"
	}
	parse := m.reader(t, typ)
	switch {
	case t.Kind == "decimal" && typ == "string" || m.pkg.money(t) && typ == "string":
		return use("reyloJSONDigits")
	case t.Kind == "float" && m.pkg.dialect == "sqlite":
		return use("reyloJSONReal") + "[" + typ + "]"
	case t.Kind == "time" && m.pkg.dialect == "sqlserver" && typ == "string":
		parse = "reyloParseWrittenClock"
	case m.pkg.dialect == "mysql" && (t.Kind == "bytes" || t.Label == "bit"):
		if parse == "" {
			parse = "reyloParseBytes"
		}
		return use("reyloOfBytes") + "(" + use(parse) + ")"
	case typ == "bool" && m.pkg.dialect != "sqlserver":
		return use("reyloJSONTruth")
	case plain || parse == "" || t.Kind == "uuid":
		return use("reyloJSON") + "[" + typ + "]"
	case parse == "reyloParseSet" || parse == "reyloSQLiteStored":
		parse += "[" + typ + "]"
		m.pkg.uses[strings.TrimSuffix(parse, "["+typ+"]")] = true
		return use("reyloOfText") + "(" + parse + ")"
	}
	return use("reyloOfText") + "(" + use(parse) + ")"
}

// keyReader is the reader of an object's key, one of a JSONOptional's value where it may be left out or null.
func (m *mapper) keyReader(s Slot, typ string) string {
	held, both := strings.CutPrefix(typ, "JSONOptional[")
	if !both {
		return m.fromJSON(s, typ)
	}
	m.pkg.uses["reyloJSONKept"] = true
	return "reyloJSONKept(" + m.fromJSON(Slot{Type: s.Type}, strings.TrimSuffix(held, "]")) + ")"
}

// keysOf is the method that reads an object a statement builds into goName, and the list, called name, of what reads
// each of its keys.
func keysOf(goName, name, keys string) string {
	return fmt.Sprintf("\nvar %[2]s = []reyloJSONKey[%[1]s]{\n%[3]s}\n\nfunc (v *%[1]s) reyloKeys(b []byte) error { return reyloReadKeys(v, b, %[2]s) }\n", goName, name, keys)
}
