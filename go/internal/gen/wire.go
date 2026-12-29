package gen

import (
	"fmt"
	"maps"
	"strings"
)

// pgx doesn't know an array of an enum, a composite or pgvector's types until the program registers
// them, and reads an array of JSON documents its own way. A value of one reaches its row as Postgres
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
	return e.Kind == "enum" && e.Label != "" || e.Kind == "json" || m.checkedDuration(e) || m.wired(e)
}

// isVector says whether t is a vector of floats: pgvector's vector or halfvec, or MySQL's VECTOR.
func isVector(t *Type) bool {
	bare := t.Label[strings.LastIndex(t.Label, ".")+1:]
	return t.Kind == "array" && (bare == "vector" || bare == "halfvec")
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
	label, shape, decl string
}

// compositeType declares a struct for a composite value, with the methods that read and write it. One
// whose every field may be null, as a type create type makes has them, is the package's own, named after
// the database's type as an enum is. A table's row, whose fields a statement may know more of, is named
// after the statement and what holds it, and shared where two statements know the same.
func (m *mapper) compositeType(t *Type, at place) (string, error) {
	imports := m.file.imports
	m.file.imports = map[string]bool{}
	defer func() { m.file.imports = imports }()
	// A field is the same type in a parameter as in a column, so that a value read goes back in.
	at.param = false
	var fields, shape, read, write strings.Builder
	seen, own := map[string]string{}, true
	for _, f := range t.Fields {
		field := exported(f.Name)
		if other, ok := seen[field]; ok {
			return "", fmt.Errorf("%s has the fields %q and %q, which are both the Go field %s", at.where, other, f.Name, field)
		}
		seen[field] = f.Name
		own = own && f.Nullable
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
		fmt.Fprintf(&shape, "%s %s %s\n", field, m.pkg.canonical(ft), tag)
		fmt.Fprintf(&read, "\t\treyloField(%q, &v.%s, %s),\n", f.Name, field, m.readAs(f.Type, ft))
		fmt.Fprintf(&write, "\t\treyloPart(%q, v.%s, %s),\n", f.Name, field, m.writeAs(f.Type, ft))
	}
	for _, h := range []string{"reyloReadRecord", "reyloWriteRecord", "reyloField", "reyloPart"} {
		m.pkg.uses[h] = true
	}
	declare := func(goName string) string {
		return fmt.Sprintf("// %s is the composite %s.\ntype %[1]s struct {\n%[3]s}\n\nfunc (v *%[1]s) reyloRead(format int16, src []byte) error {\n\treturn reyloReadRecord(format, src,\n%[4]s\t)\n}\n\nfunc (v %[1]s) reyloWrite() (*string, error) {\n\treturn reyloWriteRecord(\n%[5]s\t)\n}\n", goName, t.Label, &fields, &read, &write)
	}
	if goName := typeName(t); own {
		c, declared := m.pkg.composites[goName]
		if !declared {
			if err := m.pkg.declare(goName, "the composite "+t.Label); err != nil {
				return "", err
			}
			c = &composite{label: t.Label, shape: shape.String(), decl: declare(goName)}
			m.pkg.composites[goName] = c
			maps.Copy(m.pkg.imports, m.file.imports)
		}
		if c.label != t.Label {
			return "", fmt.Errorf("the composites %s and %s are both the Go type %s", c.label, t.Label, goName)
		}
		if c.shape == shape.String() {
			return goName, nil
		}
	}
	goName := m.fresh(m.query + nameSuffix(at.name))
	decl := declare(goName)
	if first := m.pkg.share("composite "+t.Label, shape.String(), goName); first != "" {
		decl = fmt.Sprintf("// %s is the composite %s, the same type as %s.\ntype %[1]s = %[3]s\n", goName, t.Label, first)
	} else {
		maps.Copy(imports, m.file.imports)
	}
	m.file.decls = append(m.file.decls, decl)
	return goName, nil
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
		"null": "reyloOrNull", "vector": "reyloWriteVector", "composite": "reyloWriteComposite", "json": "reyloWriteJSON", "list": "reyloWriteList",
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
	custom := isVector(t) || isComposite(t) || m.checkedDuration(t) && kinds["duration"] != ""
	if base, ok := strings.CutPrefix(typ, "*"); ok && custom {
		return use("null") + "(" + m.wire(t, base, known, kinds) + ")"
	}
	switch {
	case isVector(t):
		return use("vector")
	case isComposite(t):
		return use("composite") + "[" + typ + "]"
	case t.Kind == "json":
		return use("json") + "[" + typ + "]"
	case custom:
		return use("duration")
	case t.Kind == "array" && m.wired(t) && t.Element.Type.Kind != "enum":
		return use("list") + "(" + m.wire(t.Element.Type, strings.TrimPrefix(typ, "[]"), known, kinds) + ")"
	}
	m.pkg.uses[known] = true
	return fmt.Sprintf("%s[%s](%q)", known, typ, pgxName(t))
}

// pgxName is the name pgx knows a type by that reads and writes t's values as Postgres sends them.
func pgxName(t *Type) string {
	switch t.Label {
	case "inet", "cidr", "oid":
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
	case "array":
		return "_" + pgxName(valueKind(t.Element.Type))
	}
	// Text, and an enum's, which Postgres sends as its label's text.
	return "text"
}
