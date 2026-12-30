package gen

import (
	"fmt"
	"strings"
)

// pgx doesn't know a composite, pgvector's types or an array of a type the database defines until the
// program registers them, and reads an array of JSON documents its own way. A value of one reaches its row as Postgres
// sends it: its text, or its binary form where the program did register its type. The readers and the
// writers here, which reylo.go declares, build on each other, so that one inside another, at any depth,
// is read as it is outside.

// wired says whether a value of t outside a JSON document goes through those readers and writers.
func (m *mapper) wired(t *Type) bool {
	if m.pkg.target != pgx || t == nil {
		return false
	}
	if isVector(t) || isComposite(t) {
		return true
	}
	if t.Kind != "array" || t.Element == nil || t.Element.Type == nil || postgresText(t) {
		return false
	}
	e := t.Element.Type
	// An array of a type the database defines, whose label its schema qualifies, of the one built-in's
	// pgx leaves out, or of JSON.
	return strings.Contains(e.Label, ".") || e.Label == "macaddr8" || e.Kind == "json" || m.checkedDuration(e) || m.clock(e) || m.wired(e)
}

// clock says whether t is a time read as a civil.Time or a civil.DateTime, which are finer than the
// database's.
func (m *mapper) clock(t *Type) bool {
	c := m.pkg.codec(t)
	return strings.HasPrefix(c, civilPath+".") && c != civilPath+".Date"
}

// nested says whether t is an array of arrays, whose text or bytes the readers here take for one array's.
func nested(t *Type) bool {
	array := func(t *Type) bool { return t != nil && t.Kind == "array" && t.Element != nil && !isVector(t) }
	return array(t) && array(t.Element.Type)
}

// isVector says whether t is a vector of floats: pgvector's vector or halfvec, a domain over one, whose
// elements no null can be, or MySQL's VECTOR.
func isVector(t *Type) bool {
	if t.Kind != "array" {
		return false
	}
	schema := strings.LastIndex(t.Label, ".") + 1
	bare := t.Label[schema:]
	domain := schema > 0 && !strings.HasPrefix(bare, "_") && bare != "sparsevec" && t.Element != nil && !t.Element.Nullable && t.Element.Type != nil && t.Element.Type.Kind == "float"
	return bare == "vector" || bare == "halfvec" || domain
}

// isComposite says whether t is a composite type, a table's row included, and no struct Postgres itself
// writes as text.
func isComposite(t *Type) bool {
	return t.Kind == "struct" && t.Label != "" && !postgresText(t)
}

// checkedDuration says whether t is an interval read as a time.Duration, of which pgx would read a
// month as 30 days.
func (m *mapper) checkedDuration(t *Type) bool {
	return t.Kind == "duration" && m.pkg.target == pgx && m.pkg.codec(t) == "time.Duration"
}

// composite is a composite type declared once for the package, in reylo.go.
type composite struct {
	label, decl string
}

// compositeType declares a struct for a composite type in reylo.go, named after it as an enum is, with
// the methods that read and write it. Every field of one may be null.
func (m *mapper) compositeType(t *Type, at place) (string, error) {
	for _, f := range t.Fields {
		if !f.Nullable || t.Label == "record" || m.pkg.tables[t.Label] {
			// A table's row, by a column that takes no null or by the name of a table the package reads, which no
			// other type can have, or a row of no declared type. Postgres sends its fields by position alone, and
			// a table made by migrations often has them in another order than one made by its schema's file.
			return "", fmt.Errorf("%s is %s, whose fields Postgres sends by position alone, and another database may hold in another order: select them, read them by name with to_jsonb(...), or cast it to text", at.where, t.Label)
		}
	}
	goName := typeName(t)
	if c, ok := m.pkg.composites[goName]; ok && c.label == t.Label {
		return goName, nil
	} else if ok {
		return "", fmt.Errorf("the composites %s and %s are both the Go type %s: read each from a package of its own", c.label, t.Label, goName)
	}
	if err := m.pkg.declare(goName, "the composite "+t.Label); err != nil {
		return "", err
	}
	imports := m.file.imports
	m.file.imports = m.pkg.imports
	defer func() { m.file.imports = imports }()
	// A field is the same type in a parameter as in a column, so that a value read goes back in.
	at.param = false
	var fields, read, write strings.Builder
	seen := map[string]string{}
	for _, f := range t.Fields {
		f.Type = unchecked(f.Type)
		field := exported(f.Name)
		if other, ok := seen[field]; ok {
			return "", fmt.Errorf("%s has the fields %q and %q, which are both the Go field %s", at.where, other, f.Name, field)
		}
		seen[field] = f.Name
		if nested(f.Type) {
			return "", fmt.Errorf("%s's field %q is an array of arrays, which has no Go type here: cast it to text in the statement", at.where, f.Name)
		}
		ft, err := m.slotType(f, at.inside(f.Name, fmt.Sprintf("%s's field %q", at.where, f.Name)))
		if err != nil {
			return "", err
		}
		tag, err := jsonTag(f.Name, "")
		if err != nil {
			return "", fmt.Errorf("%s: %w", at.where, err)
		}
		if f.Comment != "" {
			fields.WriteString(comment(f.Comment, "\t"))
		}
		fmt.Fprintf(&fields, "\t%s %s %s\n", field, ft, tag)
		fmt.Fprintf(&read, "\t\treyloField(%q, &v.%s, %s),\n", f.Name, field, m.readAs(f.Type, ft))
		fmt.Fprintf(&write, "\t\treyloPart(%q, v.%s, %s),\n", f.Name, field, m.writeAs(f.Type, ft))
	}
	for _, h := range []string{"reyloReadRecord", "reyloWriteRecord", "reyloField", "reyloPart"} {
		m.pkg.uses[h] = true
	}
	m.pkg.composites[goName] = &composite{label: t.Label, decl: fmt.Sprintf("// %s is the composite %s.\ntype %[1]s struct {\n%[3]s}\n\nfunc (v *%[1]s) reyloRead(format int16, src []byte) error {\n\treturn reyloReadRecord(format, src,\n%[4]s\t)\n}\n\nfunc (v %[1]s) reyloWrite() (*string, error) {\n\treturn reyloWriteRecord(\n%[5]s\t)\n}\n", goName, t.Label, &fields, &read, &write)}
	return goName, nil
}

// unchecked is a composite's field's type by the database's types alone. The row of a table, which may
// hold no column that takes no null, knows its CHECKs' values and JSON Schemas too, which a value of the
// type from elsewhere need not keep to.
func unchecked(t *Type) *Type {
	if t == nil {
		return nil
	}
	u := *t
	switch {
	case u.Kind == "json":
		u.Schema = nil
	case u.Kind == "enum" && u.Label == "" && u.Of != nil:
		return u.Of
	case u.Kind == "array" && u.Element != nil:
		element := *u.Element
		element.Type = unchecked(element.Type)
		u.Element = &element
	}
	return &u
}

// readAs is the reader of a value of t into typ, a pointer where it may be null.
func (m *mapper) readAs(t *Type, typ string) string {
	return m.wire(t, typ, "reyloAs", map[string]string{
		"null": "reyloOrNil", "vector": "reyloReadVector", "composite": "reyloReadComposite", "json": "reyloReadJSON", "duration": "reyloReadDuration", "list": "reyloReadList",
	})
}

// writeAs is the writer of a value of t from typ as the text Postgres reads, nil for a null.
func (m *mapper) writeAs(t *Type, typ string) string {
	return m.wire(t, typ, "reyloTextOf", map[string]string{
		"null": "reyloOrNull", "vector": "reyloWriteVector", "composite": "reyloWriteComposite", "json": "reyloWriteJSON", "interval": "reyloWriteInterval", "civil": "reyloWriteCivil", "list": "reyloWriteList",
	})
}

// wire builds a reader or a writer of t from reylo.go's: known, for a type pgx knows by a name, and
// those of each kind it doesn't.
func (m *mapper) wire(t *Type, typ, known string, kinds map[string]string) string {
	use := func(kind string) string {
		m.pkg.uses[kinds[kind]] = true
		return kinds[kind]
	}
	t = valueKind(t)
	kind, base := "", strings.TrimPrefix(typ, "*")
	switch {
	case isVector(t):
		kind = "vector"
	case isComposite(t):
		kind = "composite"
	case t.Kind == "json":
		kind = "json"
	case t.Kind == "array":
		kind = "list"
	case t.Kind == "duration" && base == "time.Duration":
		kind = "duration"
	case t.Kind == "duration":
		kind = "interval"
	case m.clock(t):
		kind = "civil"
	}
	if kinds[kind] == "" {
		m.pkg.uses[known] = true
		return fmt.Sprintf("%s[%s](%q)", known, typ, pgxName(t))
	}
	switch kind {
	case "json":
		// A nil document is a null.
		return use("json") + "[" + typ + "]"
	case "list":
		return use("list") + "(" + m.wire(t.Element.Type, strings.TrimPrefix(typ, "[]"), known, kinds) + ")"
	}
	value := use(kind)
	if kind == "composite" || kind == "civil" {
		value += "[" + base + "]"
	}
	if base != typ {
		return use("null") + "(" + value + ")"
	}
	return value
}

// pgxName is the name pgx knows a type by that reads and writes t's values as Postgres sends them.
func pgxName(t *Type) string {
	switch t.Label {
	case "inet", "cidr", "oid", "macaddr", "macaddr8":
		return t.Label
	}
	switch t.Kind {
	case "boolean":
		return "bool"
	case "integer":
		switch {
		case t.Bits <= 16:
			return "int2"
		case t.Bits <= 32:
			return "int4"
		}
		return "int8"
	case "float":
		if t.MantissaBits > 0 && t.MantissaBits <= 23 {
			return "float4"
		}
		return "float8"
	case "decimal":
		return "numeric"
	case "bytes":
		return "bytea"
	case "uuid", "date", "time":
		return t.Kind
	case "datetime":
		return "timestamp"
	case "instant", "zoned_datetime":
		return "timestamptz"
	case "duration":
		return "interval"
	}
	// Text, and an enum's, which Postgres sends as its label's text.
	return "text"
}
