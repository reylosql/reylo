package gen

import (
	"fmt"
	"maps"
	"regexp"
	"slices"
	"strconv"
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
	if m.pkg.builtIn(t) != "" || m.pkg.deep(t) || t.hardware() != "" || t.network() != "" && strings.Contains(t.Label, ".") {
		// pgx takes a net.HardwareAddr for a bytea where it asks for no types, and knows no domain and no
		// extension's type.
		return true
	}
	if isVector(t) || isSparse(t) || isComposite(t) || m.civil(t) || m.pkg.money(t) || isRange(t) || m.via(t) != "" || t.Kind == "geometry" || t.Kind == "duration" || t.Kind == "time" && m.pkg.codec(t) == "string" {
		return true
	}
	if t.Kind != "array" || t.Element == nil || t.Element.Type == nil || postgresText(t) {
		return false
	}
	e := t.Element.Type
	// An array of a type the database defines, whose label its schema qualifies, of the one built-in's
	// pgx leaves out, or of JSON. And one that pgx can't write where it asks the server for no types, as a
	// connection through PgBouncer has it do: of a Go type it doesn't know, or of time.Time for a date or a time
	// with no zone, which it takes for an instant there and moves to UTC.
	return strings.Contains(e.Label, ".") || e.Label == "timetz" || e.Kind == "json" || e.Kind == "json_encoded" || e.Kind == "uuid" || m.pkg.codec(e) == shopspring || (e.Kind == "date" || e.Kind == "datetime") && m.pkg.codec(e) == "time.Time" || m.wired(e)
}

// civil says whether t is a date or a time read as one of package civil's: a time finer than the database's,
// or a year before 1, written another way there.
func (m *mapper) civil(t *Type) bool { return strings.HasPrefix(m.pkg.codec(t), civilPath+".") }

// via is the reader of a value of t from pgx's own type of it, which pgx itself wouldn't read into the
// project's type for it, or would round, or "".
func (m *mapper) via(t *Type) string {
	switch c := m.pkg.codec(t); {
	case t.Kind == "decimal" && c == "float64":
		return "reyloExactNumeric"
	case t.Kind == "date" && c == "string":
		return "reyloDateText"
	case t.Kind == "datetime" && c == "string":
		return "reyloTimestampText"
	case t.Kind == "instant" && c == "string":
		return "reyloInstantText"
	}
	return ""
}

// isSparse says whether t is pgvector's sparsevec.
func isSparse(t *Type) bool {
	return t.Kind == "array" && t.Label[strings.LastIndex(t.Label, ".")+1:] == "sparsevec"
}

// isRange says whether t is a range or a multirange. pgx reads Postgres's own itself, and can't write one from
// each Go type a bound has.
func isRange(t *Type) bool { return t.Kind == "range" || t.Kind == "multirange" }

// ownRange says whether t is a range the database defines, or a domain over one, which pgx doesn't know.
func ownRange(t *Type) bool { return isRange(t) && strings.Contains(t.Label, ".") }

// joiner is what stands between the elements of an array whose text has no comma there, and quotes none: a
// box's, or PostGIS's.
func joiner(t *Type) string {
	switch {
	case t.Kind != "array" || t.Element == nil || t.Element.Type == nil || postgresText(t):
	case t.Element.Type.Kind == "geometry":
		return ":"
	case t.Element.Type.Label == "box":
		return ";"
	}
	return ""
}

// nested says whether t is an array of arrays, whose text or bytes the readers here take for one array's.
func nested(t *Type) bool {
	array := func(t *Type) bool {
		return t != nil && t.Kind == "array" && t.Element != nil && !postgresText(t) && !isVector(t) && pgxType(t) == ""
	}
	return array(t) && array(t.Element.Type)
}

// isVector says whether t is a vector of floats: pgvector's vector or halfvec, a domain over one, whose
// elements no null can be, or MySQL's VECTOR.
func isVector(t *Type) bool {
	if t.Kind != "array" {
		return false
	}
	bare := unqualified(t.Label)
	domain := listDomain(t) && bare != "sparsevec" && t.Element.Type.Kind == "float" && t.Element.Type.MantissaBits <= 23
	return bare == "vector" || bare == "halfvec" || domain
}

// listDomain says whether t is a domain whose values are lists that hold no null, by its label: an array's own
// starts with an underscore.
func listDomain(t *Type) bool {
	bare := unqualified(t.Label)
	return t.Kind == "array" && bare != t.Label && !strings.HasPrefix(bare, "_") && t.Element != nil && !t.Element.Nullable && t.Element.Type != nil
}

// either is what t may be, as a parameter of its own that is a domain over a vector, or a bit string, of no size, or
// over an array of floats or booleans: a parameter's elements are no null in any, so that the format says the same
// of the two. "" where it's one.
func either(t *Type) string {
	if !listDomain(t) || t.Size != nil || postgresText(t) {
		return ""
	}
	switch e := t.Element.Type; {
	case e.Kind == "float" && e.MantissaBits <= 23:
		return "real[] or vector"
	case e.Kind == "boolean":
		return "boolean[] or varbit"
	}
	return ""
}

// isComposite says whether t is a composite type, a table's row included, and no struct Postgres itself
// writes as text.
func isComposite(t *Type) bool {
	return t.Kind == "struct" && t.Label != "" && !postgresText(t)
}

// composite is a composite type, or a table's row, declared once for the package, in reylo.go.
type composite struct {
	label, decl string
	fields      []string          // in the order the database it was generated on has them
	inner       map[string]string // the label of each field that is a composite, or an array of one
	slots       []compositeField
	members     string // its fields as a row parameter's JSON has them, where one holds it
}

// compositeField is a field of a composite, with its Go type and name.
type compositeField struct {
	Slot
	goType, field string
}

// compositeIn is the composite type t is, or an array of which it is, or nil.
func compositeIn(t *Type) *Type {
	for t != nil && t.Kind == "array" && t.Element != nil && !isVector(t) {
		t = t.Element.Type
	}
	if t == nil || !isComposite(t) {
		return nil
	}
	return t
}

// compositesIn are the labels of the composite types slots hold, sorted. One inside another isn't among them.
func compositesIn(slots ...Slot) []string {
	var labels []string
	for _, s := range slots {
		if t := compositeIn(s.Type); t != nil {
			labels = append(labels, t.Label)
		}
	}
	slices.Sort(labels)
	return slices.Compact(labels)
}

// rowTypes declares what reylo.go knows of each composite type the package uses.
func rowTypes(p *pkg) string {
	var b strings.Builder
	b.WriteString("// reyloComposites are the composite types this package uses, as the database it was generated on has\n// them: each one's name, its fields in order, and those that hold another.\nvar reyloComposites = map[string]reyloComposite{\n")
	for _, name := range slices.Sorted(maps.Keys(p.composites)) {
		c := p.composites[name]
		fmt.Fprintf(&b, "\t%q: {%q, []string{", c.label, unqualified(c.label))
		for i, f := range c.fields {
			if i > 0 {
				b.WriteString(", ")
			}
			b.WriteString(strconv.Quote(f))
		}
		b.WriteString("}, ")
		if len(c.inner) == 0 {
			b.WriteString("nil},\n")
			continue
		}
		b.WriteString("map[string]string{")
		for i, f := range slices.Sorted(maps.Keys(c.inner)) {
			if i > 0 {
				b.WriteString(", ")
			}
			fmt.Fprintf(&b, "%q: %q", f, c.inner[f])
		}
		b.WriteString("}},\n")
	}
	b.WriteString("}\n")
	return b.String()
}

var qualified = regexp.MustCompile(`^(?:"(?:[^"]|"")*"|[^."]*)\.(?:"((?:[^"]|"")*)"|(.*))$`)

// unqualified is a type's name as the catalog has it, from its label, which quotes one that needs it.
func unqualified(label string) string {
	m := qualified.FindStringSubmatch(label)
	if m == nil {
		return label
	}
	return strings.ReplaceAll(m[1], `""`, `"`) + m[2]
}

// compositeType declares a struct for a composite type or a table's row in reylo.go, named after it as an
// enum is, with the method that reads it. Every field of one may be null: a value of a table's
// row type that is in no table keeps to none of its constraints.
func (m *mapper) compositeType(t *Type, at place) (string, error) {
	if t.Label == "record" {
		return "", fmt.Errorf("%s is a row of no declared type, whose fields' names Postgres doesn't send: select them, read them with to_jsonb(...), or cast it to a type of its own", at.where)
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
	at.param, at.member = false, false
	var fields, read strings.Builder
	seen := map[string]string{}
	c := &composite{label: t.Label, inner: map[string]string{}}
	for _, f := range t.Fields {
		f.Type, f.Nullable = unchecked(f.Type), true
		c.fields = append(c.fields, f.Name)
		if inner := compositeIn(f.Type); inner != nil {
			c.inner[f.Name] = inner.Label
		}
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
		c.slots = append(c.slots, compositeField{f, ft, field})
		tag, err := jsonTag(f.Name, "")
		if err != nil {
			return "", fmt.Errorf("%s: %w", at.where, err)
		}
		if f.Comment != "" {
			fields.WriteString(comment(f.Comment, "\t"))
		}
		fmt.Fprintf(&fields, "\t%s %s %s\n", field, ft, tag)
		fmt.Fprintf(&read, "\t\treyloField(%q, &v.%s, %s),\n", f.Name, field, m.readAs(f.Type, ft, fmt.Sprintf("at.field(%q)", f.Name)))
	}
	for _, h := range []string{"reyloReadRecord", "reyloField", "reyloRows"} {
		m.pkg.uses[h] = true
	}
	c.decl = fmt.Sprintf("// %s is the composite %[5]s.\ntype %[1]s struct {\n%[3]s}\n\nfunc (v *%[1]s) reyloRead(at reyloAt, format int16, src []byte) error {\n\treturn reyloReadRecord(%[2]q, at, format, src,\n%[4]s\t)\n}\n", goName, t.Label, &fields, &read, oneLine(t.Label))
	m.pkg.composites[goName] = c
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

// readAs is the reader of a value of t into typ, a pointer where it may be null, that a composite's reader
// is told comes from at.
func (m *mapper) readAs(t *Type, typ, at string) string {
	return m.wire(t, typ, at, "reyloAs", map[string]string{
		"null": "reyloOrNil", "via": "reyloVia", "pgvector": "reyloReadPgvector", "geom": "reyloReadGeom", "geometry": "reyloReadGeometry", "joined": "reyloReadJoined", "array": "reyloReadArray", "hstore": "reyloReadHstore", "text": "reyloReadText", "range": "reyloReadRange", "multirange": "reyloReadMultirange", "vector": "reyloReadVector", "composite": "reyloReadComposite", "json": "reyloReadJSON", "duration": "reyloReadDuration", "interval": "reyloReadInterval", "clock": "reyloReadClock", "money": "reyloReadMoney", "list": "reyloReadList",
	})
}

// writeAs is the writer of a value of t from typ as the text Postgres reads, nil for a null.
func (m *mapper) writeAs(t *Type, typ string) string {
	return m.wire(t, typ, "", "reyloTextOf", map[string]string{
		"null": "reyloOrNull", "exact": "reyloWriteExact", "pgvector": "reyloWritePgvector", "geom": "reyloWriteGeom", "geometry": "reyloWriteGeometry", "joined": "reyloWriteJoined", "array": "reyloWriteArray", "hstore": "reyloWriteHstore", "vector": "reyloWriteVector", "json": "reyloWriteJSON", "interval": "reyloWriteInterval", "civil": "reyloWriteCivil", "money": "reyloWriteMoney", "range": "reyloWriteRange", "multirange": "reyloWriteMultirange", "list": "reyloWriteList",
	})
}

// wire builds a reader or a writer of t from reylo.go's: known, for a type pgx knows by a name, and
// those of each kind it doesn't. A writer of a row's member holds a value to the member's own type.
func (m *mapper) wire(t *Type, typ, at, known string, kinds map[string]string) string {
	value := m.unlimited(t, typ, at, known, kinds)
	if m.own && known == "reyloTextOf" {
		return m.kept(t, value)
	}
	return value
}

func (m *mapper) unlimited(t *Type, typ, at, known string, kinds map[string]string) string {
	use := func(kind string) string {
		m.pkg.uses[kinds[kind]] = true
		return kinds[kind]
	}
	t = valueKind(t)
	if t.Kind == "json_encoded" {
		// One in an array, or a composite's.
		m.pkg.uses["reyloReadDocument"] = true
		return "reyloReadDocument(" + m.fromJSON(Slot{Type: t.Value.Type, Nullable: true}, typ) + ")"
	}
	kind, base := "", strings.TrimPrefix(typ, "*")
	switch {
	case strings.HasPrefix(base, "pgvector."):
		kind = "pgvector"
	case t.Kind == "geometry":
		kind = "geometry"
		if base == "geom.T" {
			kind = "geom"
		}
	case m.via(t) != "" && known == "reyloAs":
		kind = "via"
	case t.Kind == "decimal" && base == "float64":
		kind = "exact"
	case joiner(t) != "":
		kind = "joined"
	case m.pkg.deep(t):
		kind = "array"
	case base == hstore:
		kind = "hstore"
	case m.pkg.builtIn(t) == "string":
		// Written as it is, by the known writer of text.
		if kinds["text"] != "" {
			kind = "text"
		}
	case pgxType(t) != "":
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
	case m.civil(t):
		kind = "civil"
	case t.Kind == "time" && base == "string" && !t.Offset:
		kind = "clock"
	case m.pkg.money(t):
		kind = "money"
	case isRange(t) && (ownRange(t) || known == "reyloTextOf" || m.via(t.Subtype) != ""):
		// pgx reads Postgres's own.
		kind = t.Kind
	}
	if kinds[kind] == "" {
		m.pkg.uses[known] = true
		if known == "reyloTextOf" && base == "string" && (isStamp(t) || t.Kind == "time") {
			writer := fmt.Sprintf("reyloWriteStamp(%q)", t.Kind)
			if t.Kind == "time" {
				writer = fmt.Sprintf("reyloWriteClock(%t)", t.Offset)
			}
			m.pkg.uses[writer[:strings.Index(writer, "(")]] = true
			if base != typ {
				return use("null") + "(" + writer + ")"
			}
			return writer
		}
		if known == "reyloTextOf" && base == "string" {
			// Its text already, whatever its type.
			return fmt.Sprintf("%s[%s](%q)", known, typ, "text")
		}
		return fmt.Sprintf("%s[%s](%q)", known, typ, pgxName(t))
	}
	switch kind {
	case "json":
		// A nil document is a null.
		return use("json") + "[" + typ + "]"
	case "list":
		return use(kind) + "(" + m.wire(t.Element.Type, strings.TrimPrefix(typ, "[]"), at, known, kinds) + ")"
	case "joined":
		return fmt.Sprintf("%s(%q, %s)", use(kind), joiner(t), m.wire(t.Element.Type, strings.TrimPrefix(typ, "[]"), at, known, kinds))
	}
	value := use(kind)
	switch kind {
	case "array":
		value += "(" + m.wire(t.Element.Type, strings.TrimSuffix(strings.TrimPrefix(base, "pgtype.Array["), "]"), at, known, kinds) + ")"
	case "text":
		value += "(" + strconv.Quote(t.Label) + ")"
	}
	if kind == "composite" || kind == "civil" || kind == "pgvector" {
		value += "[" + base + "]"
	}
	switch kind {
	case "money":
		value += "(" + m.wire(&Type{Kind: "decimal", Label: "numeric"}, base, at, known, kinds) + ")"
	case "via":
		m.pkg.uses[m.via(t)] = true
		value += fmt.Sprintf("(%q, %s)", pgxName(t), m.via(t))
	}
	if isRange(t) {
		bound := strings.TrimSuffix(strings.TrimPrefix(strings.TrimPrefix(base, "pgtype.Multirange["), "pgtype.Range["), "]")
		if t.Kind == "multirange" {
			bound = strings.TrimSuffix(bound, "]")
		}
		value += "(" + m.wire(t.Subtype, bound, at, known, kinds) + ")"
	}
	if kind == "composite" && at != "" {
		value += "(" + at + ")"
	}
	if base != typ {
		return use("null") + "(" + value + ")"
	}
	return value
}

// pgxName is the name pgx knows a type by that reads and writes t's values as Postgres sends them.
func pgxName(t *Type) string {
	if isRange(t) {
		return t.Label
	}
	if name := pgxType(t); name != "" {
		return name
	}
	if name := t.network() + t.hardware(); name != "" {
		return name
	}
	switch t.Label {
	case "timetz":
		return "text"
	case "oid":
		return "oid"
	}
	switch t.Kind {
	case "boolean":
		return "bool"
	case "integer":
		switch {
		case t.Unsigned:
			return "oid"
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
