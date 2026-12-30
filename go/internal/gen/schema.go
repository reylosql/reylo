package gen

import (
	"bytes"
	"encoding/json"
	"math"
	"strconv"
	"strings"
)

// schemaNode is a JSON Schema object, each keyword's value as it is written.
type schemaNode map[string]json.RawMessage

// schemaMember is one kind of value a JSON Schema admits: a `type` with the keywords beside it, an
// `enum`'s values, or any JSON.
type schemaMember struct {
	kind     string
	keywords schemaNode
	values   []any
	any      bool
}

// schemaMembers is the kinds raw admits, an `anyOf`'s and a `type` list's each one, and whether it
// admits null.
func schemaMembers(raw json.RawMessage) (members []schemaMember, null bool) {
	text := bytes.TrimSpace(raw)
	switch {
	case len(text) == 0 || string(text) == "true":
		return []schemaMember{{any: true}}, true
	case string(text) == "false":
		return nil, false
	}
	var n schemaNode
	if json.Unmarshal(text, &n) != nil {
		return []schemaMember{{any: true}}, true
	}
	if not, ok := n["not"]; ok {
		var b bool
		if json.Unmarshal(not, &b) == nil && b {
			return nil, false
		}
		var empty map[string]any
		if json.Unmarshal(not, &empty) == nil && len(empty) == 0 {
			return nil, false
		}
	}
	if all, ok := n["anyOf"]; ok {
		var each []json.RawMessage
		_ = json.Unmarshal(all, &each)
		for _, s := range each {
			m, nul := schemaMembers(s)
			members, null = append(members, m...), null || nul
		}
		return members, null
	}
	if list, ok := n["enum"]; ok {
		d := json.NewDecoder(bytes.NewReader(list))
		d.UseNumber()
		var values []any
		_ = d.Decode(&values)
		var kept []any
		for _, v := range values {
			if v == nil {
				null = true
			} else {
				kept = append(kept, v)
			}
		}
		if len(kept) == 0 {
			return members, null
		}
		// Numbers listed over their type, as a statement's constants are (1 over an int4), are read as
		// any number of it: an integer's of its width, and a float's as a float, which a document may
		// write 1.0.
		if kind := n.str("type"); kind == "number" || kind == "integer" && n.str("format") != "" {
			return append(members, schemaMember{kind: kind, keywords: n}), null
		}
		if kind := numberKind(kept); kind != "" && n["type"] == nil {
			// A CHECK's numbers, listed with no type: any number, since a document may write 1.0 for 1.
			return append(members, schemaMember{kind: kind}), null
		}
		return append(members, schemaMember{values: kept}), null
	}
	var kinds []string
	if json.Unmarshal(n["type"], &kinds) != nil {
		var kind string
		if json.Unmarshal(n["type"], &kind) == nil {
			kinds = []string{kind}
		}
	}
	if len(kinds) == 0 {
		// No type: any JSON, as an extension's type of no known form is.
		return []schemaMember{{any: true}}, true
	}
	for _, k := range kinds {
		if k == "null" {
			null = true
		} else {
			members = append(members, schemaMember{kind: k, keywords: n})
		}
	}
	return members, null
}

// numberKind is the kind of a list's values where each is a number, or "".
func numberKind(values []any) string {
	kind := "integer"
	for _, v := range values {
		n, ok := v.(json.Number)
		if !ok {
			return ""
		}
		if _, err := n.Int64(); err != nil {
			kind = "number"
		}
	}
	return kind
}

// admitsNull says whether a JSON value raw describes may be null; with no schema, it may.
func admitsNull(raw json.RawMessage) bool {
	_, null := schemaMembers(raw)
	return null
}

func (n schemaNode) str(key string) string {
	var s string
	_ = json.Unmarshal(n[key], &s)
	return s
}

// schemaType is the Go type encoding/json reads a JSON value into, from the JSON Schema raw that
// describes it, as the engine writes it for a document a statement builds (each database's JSON
// there) or a CHECK holds a column to: its kinds' Go types, a struct of an object's properties, an
// enum of a text's values, and json.RawMessage for what no one Go type holds.
func (m *mapper) schemaType(raw json.RawMessage, at place) (string, error) {
	members, _ := schemaMembers(raw)
	anyJSON := func() (string, error) {
		m.file.imports["encoding/json"] = true
		return "json.RawMessage", nil
	}
	has := func(kind string) bool {
		for _, mm := range members {
			if mm.kind == kind {
				return true
			}
		}
		return false
	}
	text := func(mm schemaMember) bool {
		for _, v := range mm.values {
			if _, ok := v.(string); !ok {
				return false
			}
		}
		return mm.values != nil
	}
	nonFinite := func(mm schemaMember) bool {
		for _, v := range mm.values {
			if v != "NaN" && v != "Infinity" && v != "-Infinity" {
				return false
			}
		}
		return mm.values != nil
	}
	// Text beside a string: the string, which is plain text.
	plain := false
	if has("string") {
		kept := members[:0:0]
		for _, mm := range members {
			if !text(mm) {
				kept = append(kept, mm)
				continue
			}
			plain = true
		}
		members = kept
	}
	for _, mm := range members {
		if mm.kind == "number" && mm.keywords.str("format") == "decimal" {
			return m.jsonDecimal(), nil
		}
	}
	if len(members) == 2 {
		number, other := members[0], members[1]
		if number.kind != "number" {
			number, other = other, number
		}
		switch {
		case number.kind == "number" && other.kind == "integer":
			// A number that may be an integer or a float, as SQLite writes an INTEGER column's: as written.
			m.file.imports["encoding/json"] = true
			return "json.Number", nil
		case number.kind == "number" && nonFinite(other) && m.pkg.dialect != "sqlite":
			// A float beside the text of its NaN and infinities, as Postgres writes one. SQLite writes none, so
			// there it is a schema's own number or text.
			return m.jsonFloat(), nil
		}
	}
	if len(members) != 1 {
		return anyJSON()
	}
	mm := members[0]
	switch {
	case mm.any:
		return anyJSON()
	case mm.values != nil:
		return m.valuesType(mm.values, at)
	}
	switch mm.kind {
	case "boolean":
		return "bool", nil
	case "integer":
		t := schemaInteger(mm.keywords)
		switch {
		case at.written && (t == "JSONInt" || t == "json.Number"):
			// A list of ids, or one number: any int64 is one. An object's field has the type a row's has.
			return "int64", nil
		case t == "JSONInt":
			m.pkg.uses["JSONInt"] = true
		case t == "json.Number":
			m.file.imports["encoding/json"] = true
		}
		return t, nil
	case "number":
		switch mm.keywords.str("format") {
		case "float":
			return "float32", nil
		case "double":
			return "float64", nil
		case "int64":
			// A SQLite BIGINT column's value, an integer or the float it could not store as one: as written.
			m.file.imports["encoding/json"] = true
			return "json.Number", nil
		}
		if m.pkg.dialect == "sqlite" {
			// Which writes an infinity as a number past float64's range.
			return m.jsonFloat(), nil
		}
		// JSON has no NaN and no infinity, and encoding/json writes neither from a float64.
		return "float64", nil
	case "string":
		if plain {
			return "string", nil
		}
		switch mm.keywords.str("format") {
		case "postgres-timestamptz":
			// A timestamptz, whose text RFC 3339 doesn't hold all of (an offset with seconds, a BC
			// date, a year past 9999).
			m.pkg.uses["JSONTime"] = true
			return "JSONTime", nil
		case "date-time":
			// An instant as RFC 3339 writes it, which time.Time's JSON reads: SQL Server's datetimeoffset.
			// Text a CHECK's schema gives the format may have more digits than a time.Time keeps.
			if m.pkg.dialect != "sqlserver" {
				return "string", nil
			}
			m.file.imports["time"] = true
			return "time.Time", nil
		case "uuid":
			return m.file.named(m.pkg.codec(&Type{Kind: "uuid"})), nil
		case "bytea":
			// Postgres writes a bytea as its text in bytea_output, and reads one back from it.
			m.pkg.uses["JSONBytes"] = true
			return "JSONBytes", nil
		}
		return "string", nil
	case "array":
		if _, ok := mm.keywords["prefixItems"]; ok {
			// A tuple, which Go has no type for.
			return anyJSON()
		}
		items, ok := mm.keywords["items"]
		if !ok {
			m.file.imports["encoding/json"] = true
			return "[]json.RawMessage", nil
		}
		el, err := m.slotType(schemaSlot("", items, nil, false), at.element("each element"))
		if err != nil {
			return "", err
		}
		return "[]" + el, nil
	case "object":
		return m.schemaObject(mm.keywords, at)
	}
	return anyJSON()
}

// postgresInstantText is the pattern of a finite timestamptz's text inside a document Postgres builds,
// engine/core/src/schema.rs's, which TestPostgresInstantText holds it to.
const postgresInstantText = `^[0-9]{4,}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?[+-][0-9]{2,3}:[0-9]{2}(:[0-9]{2})?( BC)?$`

// valuesType is the Go type of one of an enum's values: an enum of its text, else the kind they
// all are.
func (m *mapper) valuesType(values []any, at place) (string, error) {
	var texts []EnumValue
	ints, numbers, bools := true, true, true
	for _, v := range values {
		switch x := v.(type) {
		case string:
			texts = append(texts, EnumValue{Value: x})
			ints, numbers, bools = false, false, false
		case json.Number:
			if _, err := x.Int64(); err != nil {
				ints = false
			}
			bools = false
		case bool:
			ints, numbers = false, false
		default:
			ints, numbers, bools = false, false, false
		}
	}
	switch {
	case len(texts) == len(values):
		return m.enumType(&Type{Kind: "enum", Of: &Type{Kind: "string"}, Values: texts}, at)
	case ints:
		return "int64", nil
	case numbers:
		return "float64", nil
	case bools:
		return "bool", nil
	}
	m.file.imports["encoding/json"] = true
	return "json.RawMessage", nil
}

// schemaObject is the Go type of an object: a struct of the keys it names, each one it may leave
// out or that may be null a pointer, with any other keys it admits in a map beside them, so that a
// value read and written back loses none; a map alone, where it names no key; or raw JSON, where it
// admits others and Go has no field for one it names.
func (m *mapper) schemaObject(n schemaNode, at place) (string, error) {
	keys := orderedKeys(n["properties"])
	others := schemaSlot("additional_property", n["additionalProperties"], nil, false)
	if len(keys) == 0 {
		v, err := m.slotType(others, at.element("each value"))
		if err != nil {
			return "", err
		}
		return "map[string]" + v, nil
	}
	open := strings.TrimSpace(string(n["additionalProperties"])) != "false"
	if open && !fieldPerKey(keys) {
		m.file.imports["encoding/json"] = true
		return "json.RawMessage", nil
	}
	var properties map[string]json.RawMessage
	_ = json.Unmarshal(n["properties"], &properties)
	var required []string
	_ = json.Unmarshal(n["required"], &required)
	needed := map[string]bool{}
	for _, k := range required {
		needed[k] = true
	}
	fields := make([]Slot, 0, len(keys))
	for _, k := range keys {
		fields = append(fields, schemaSlot(k, properties[k], needed, true))
	}
	if open {
		return m.structType(fields, &others, at)
	}
	return m.structType(fields, nil, at)
}

// fieldPerKey says whether a struct that reads and writes its own JSON has a field for each of keys:
// one of its own, whose tag encoding/json reads.
func fieldPerKey(keys []string) bool {
	taken := map[string]bool{"UnmarshalJSON": true, "MarshalJSON": true}
	for _, k := range keys {
		field := exported(k)
		if _, err := jsonTag(k, ""); err != nil || taken[field] {
			return false
		}
		taken[field] = true
	}
	return true
}

// schemaSlot is a value a JSON Schema describes as a slot: a JSON value of that schema, null where
// it admits null, and, of an object's key, left out where `required` doesn't name it.
func schemaSlot(name string, raw json.RawMessage, required map[string]bool, keyed bool) Slot {
	var description string
	var n schemaNode
	if json.Unmarshal(raw, &n) == nil {
		description = n.str("description")
	}
	return Slot{Name: name, Type: &Type{Kind: "json", Schema: raw}, Nullable: admitsNull(raw), Optional: keyed && !required[name], Comment: description}
}

// orderedKeys is an object's keys in the order it writes them.
func orderedKeys(raw json.RawMessage) []string {
	d := json.NewDecoder(bytes.NewReader(raw))
	if t, err := d.Token(); err != nil || t != json.Delim('{') {
		return nil
	}
	var keys []string
	for d.More() {
		t, err := d.Token()
		if err != nil {
			return keys
		}
		k, _ := t.(string)
		keys = append(keys, k)
		var skip json.RawMessage
		if d.Decode(&skip) != nil {
			return keys
		}
	}
	return keys
}

// schemaInteger is the Go integer of the values an integer's JSON Schema admits. The engine writes a
// format or MEDIUMINT's bounds for an integer a database holds, which is written as one. A CHECK's schema
// admits 1.0 too, so an integer it bounds to 64 bits, or doesn't bound, is a JSONInt, and one it bounds
// past them a uint64 or a json.Number.
func schemaInteger(n schemaNode) string {
	switch f := n.str("format"); f {
	case "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64":
		return f
	case "sqlite-integer":
		// SQLite's own INTEGER, of up to 64 bits.
		return "int64"
	}
	min, max := string(n["minimum"]), string(n["maximum"])
	if (min == "-8388608" && max == "8388607") || (min == "0" && max == "16777215") {
		return "int64"
	}
	// past says whether a bound admits an integer no int64 holds.
	past := func(bound string) bool {
		_, err := strconv.ParseInt(bound, 10, 64)
		f, _ := strconv.ParseFloat(bound, 64)
		return bound != "" && err != nil && math.Abs(f) >= 1<<63
	}
	if past(min) || past(max) {
		_, minErr := strconv.ParseUint(min, 10, 64)
		_, maxErr := strconv.ParseUint(max, 10, 64)
		if minErr == nil && maxErr == nil {
			return "uint64"
		}
		return "json.Number"
	}
	return "JSONInt"
}

// jsonFloat is the type of a float inside a document that may be more than a JSON number: Postgres writes a NaN
// and an infinity there as text, and SQLite an infinity as a number past float64's range.
func (m *mapper) jsonFloat() string {
	if m.pkg.dialect == "sqlite" {
		m.pkg.uses["sqliteFloat"] = true
	} else {
		m.pkg.uses["JSONFloat"] = true
	}
	return "JSONFloat"
}
