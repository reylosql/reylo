package gen

import (
	"fmt"
	"sort"
	"strings"
)

// target is the Go database library a package's statements run on: pgx for Postgres, and the
// standard library's database/sql for MySQL, SQLite and SQL Server.
type target string

const (
	pgx    target = "go-pgx"
	sqlLib target = "go-sql"
)

// pkg is what one package's files share: the target, the database enums declared once in reylo.go,
// the helpers its statements use there, and every name the package declares.
type pkg struct {
	name    string
	target  target
	dialect string
	enums   map[string]*enum  // by Go name
	uses    map[string]bool   // helpers reylo.go declares, by name
	names   map[string]string // each name the package declares, and what declares it
}

// newPkg is a package with reylo.go's own names taken, every helper's among them, used or not.
func newPkg(name string, t target) *pkg {
	p := &pkg{name: name, target: t, enums: map[string]*enum{}, uses: map[string]bool{}, names: map[string]string{}}
	shared := []string{"DBTX", "atMostOne", "each"}
	if t == pgx {
		shared = append(shared, "Queued", "ErrNotRun")
	} else {
		shared = append(shared, "ErrTooManyRows", "exactlyOne", "collect", "jsonValue")
		for h := range sqlHelpers {
			shared = append(shared, h)
		}
	}
	for _, n := range shared {
		p.names[n] = "reylo.go"
	}
	return p
}

// declare takes name for by, or says what already declares it.
func (p *pkg) declare(name, by string) error {
	if other, ok := p.names[name]; ok && other != by {
		return fmt.Errorf("%s would declare %s, which %s declares: rename one", by, name, other)
	}
	p.names[name] = by
	return nil
}

type enum struct {
	name   string
	label  string // the database's name for it, empty for a column's own list
	values []EnumValue
}

// file collects one generated file's imports and the types it declares beside its query.
type file struct {
	source  string // the .sql file's base name
	imports map[string]bool
	decls   []string
}

func newFile(source string) *file { return &file{source: source, imports: map[string]bool{}} }

// mapper writes the Go type of each slot of one statement.
type mapper struct {
	pkg   *pkg
	file  *file
	query string // the statement's Go name, which names its nested types
}

// place is where a type stands: its name, how an error names it, and whether it is a parameter's
// or a value inside a JSON document, which encoding/json reads rather than the driver.
type place struct {
	name   string
	where  string
	param  bool
	inJSON bool
}

func (p place) inside(name, where string) place {
	return place{name: name, where: where, param: p.param, inJSON: p.inJSON}
}

// slotType is the Go type of a parameter, a column or a field: a pointer where it may be null,
// except a slice, raw JSON or a value of no known type, whose nil is the null.
func (m *mapper) slotType(s Slot, at place) (string, error) {
	t, err := m.goType(s.Type, at)
	if err != nil {
		return "", err
	}
	if (s.Nullable || (at.param && s.Optional)) && !strings.HasPrefix(t, "[]") && t != "json.RawMessage" && t != "any" {
		return "*" + t, nil
	}
	return t, nil
}

func (m *mapper) goType(t *Type, at place) (string, error) {
	if t == nil {
		return "", fmt.Errorf("%s has no type", at.where)
	}
	if m.pkg.target == pgx && (t.Label == "inet" || t.Label == "cidr") {
		// An address and its prefix length, IPv4 or IPv6: pgx's own choice for both.
		m.file.imports["net/netip"] = true
		return "netip.Prefix", nil
	}
	switch t.Kind {
	case "boolean":
		return "bool", nil
	case "integer":
		bits := t.Bits
		switch {
		case bits <= 8:
			bits = 8
		case bits <= 16:
			bits = 16
		case bits <= 32:
			bits = 32
		default:
			bits = 64
		}
		if t.Unsigned {
			return fmt.Sprintf("uint%d", bits), nil
		}
		return fmt.Sprintf("int%d", bits), nil
	case "float":
		if t.MantissaBits > 0 && t.MantissaBits <= 23 {
			return "float32", nil
		}
		return "float64", nil
	case "text":
		return "string", nil
	case "bytes":
		return "[]byte", nil
	case "uuid":
		m.file.imports["github.com/google/uuid"] = true
		return "uuid.UUID", nil
	case "instant", "zoned_datetime":
		if at.inJSON && m.pkg.target != pgx {
			// MySQL writes a TIMESTAMP into a document with no offset, which encoding/json can't read.
			return "string", nil
		}
		m.file.imports["time"] = true
		return "time.Time", nil
	case "date", "datetime", "time":
		if at.inJSON {
			// Its text as the database writes it into the document: encoding/json reads a time.Time
			// only from text with an offset.
			return "string", nil
		}
		if t.Kind == "time" {
			break
		}
		m.file.imports["time"] = true
		return "time.Time", nil
	case "enum":
		return m.enumType(t, at.name)
	case "array":
		if t.Element == nil {
			return "", fmt.Errorf("%s is an array with no element type", at.where)
		}
		if m.pkg.target == sqlLib && !at.inJSON && !(t.Distinct && t.Element.Type != nil && t.Element.Type.Kind == "enum") {
			// database/sql reads no array but MySQL's SET, whose members it splits.
			break
		}
		el := *t.Element
		if at.param {
			// A slice bound as a parameter holds no nulls.
			el.Nullable = false
		}
		inner, err := m.slotType(el, at.inside(singular(at.name), "each element of "+at.where))
		if err != nil {
			return "", err
		}
		return "[]" + inner, nil
	case "struct":
		return m.structType(t.Fields, at)
	case "json":
		if t.Content == nil {
			m.file.imports["encoding/json"] = true
			return "json.RawMessage", nil
		}
		inner := at
		inner.inJSON = true
		return m.slotType(*t.Content, inner)
	case "decimal":
		if m.pkg.target == pgx {
			// Exact, with infinity and NaN.
			m.file.imports["github.com/jackc/pgx/v5/pgtype"] = true
			return "pgtype.Numeric", nil
		}
		// Exact: the number as the database writes it, which it reads back the same way.
		return "string", nil
	case "duration":
		if m.pkg.target == pgx {
			// Exact: months, days and microseconds apart, since a month has no fixed length.
			m.file.imports["github.com/jackc/pgx/v5/pgtype"] = true
			return "pgtype.Interval", nil
		}
		if at.inJSON {
			return "string", nil
		}
		m.file.imports["time"] = true
		return "time.Duration", nil
	case "unknown":
		if at.param {
			break
		}
		if at.inJSON {
			m.file.imports["encoding/json"] = true
			return "json.RawMessage", nil
		}
		// A value whose type the analysis can't infer: whatever the driver gives.
		return "any", nil
	}
	label := t.Label
	if label == "" {
		label = t.Kind
	}
	return "", fmt.Errorf("%s is %s, which has no Go type yet: cast it to text in the statement", at.where, label)
}

// structType declares a struct for an object inside JSON or a row of a rows parameter, named after
// the statement and the field that holds it.
func (m *mapper) structType(fields []Slot, at place) (string, error) {
	goName := m.fresh(m.query + exported(at.name))
	var b strings.Builder
	fmt.Fprintf(&b, "// %s is %s.\ntype %s struct {\n", goName, describe(at.where), goName)
	seen := map[string]string{}
	for _, f := range fields {
		field := exported(f.Name)
		if other, ok := seen[field]; ok {
			return "", fmt.Errorf("%s has the keys %q and %q, which are both the Go field %s", at.where, other, f.Name, field)
		}
		seen[field] = f.Name
		ft, err := m.slotType(f, at.inside(f.Name, fmt.Sprintf("%s's key %q", at.where, f.Name)))
		if err != nil {
			return "", err
		}
		tag := f.Name
		if at.param && f.Optional {
			tag += ",omitempty"
		}
		if f.Comment != "" {
			b.WriteString(comment(f.Comment, "\t"))
		}
		fmt.Fprintf(&b, "\t%s %s `json:%q`\n", field, ft, tag)
	}
	b.WriteString("}\n")
	m.file.decls = append(m.file.decls, b.String())
	return goName, nil
}

// fresh is name, or name with a number after it where the package already declares name.
func (m *mapper) fresh(name string) string {
	if _, ok := m.pkg.names[name]; ok {
		for i := 2; ; i++ {
			if _, ok := m.pkg.names[fmt.Sprintf("%s%d", name, i)]; !ok {
				name = fmt.Sprintf("%s%d", name, i)
				break
			}
		}
	}
	m.pkg.names[name] = m.file.source
	return name
}

// enumType is a Postgres enum type, declared once per package and named after it, or the values of
// one column (a MySQL ENUM, a CHECK's list), declared beside the statement and named after it.
func (m *mapper) enumType(t *Type, name string) (string, error) {
	if m.pkg.target == pgx && t.Label != "" {
		label := strings.TrimPrefix(t.Label, "public.")
		goName := exported(label)
		if e, ok := m.pkg.enums[goName]; ok {
			if e.label != t.Label {
				return "", fmt.Errorf("the enums %s and %s are both the Go type %s", e.label, t.Label, goName)
			}
			return goName, nil
		}
		if err := m.pkg.declare(goName, "the enum "+t.Label); err != nil {
			return "", err
		}
		m.pkg.enums[goName] = &enum{name: goName, label: t.Label, values: t.Values}
		return goName, nil
	}
	goName := m.fresh(m.query + exported(name))
	m.file.decls = append(m.file.decls, enumDecl(&enum{name: goName, values: t.Values}))
	return goName, nil
}

func enumDecl(e *enum) string {
	var b strings.Builder
	if e.label != "" {
		fmt.Fprintf(&b, "// %s is the database enum %s.\n", e.name, e.label)
	} else {
		fmt.Fprintf(&b, "// %s is one of the values its column allows.\n", e.name)
	}
	fmt.Fprintf(&b, "type %s string\n\nconst (\n", e.name)
	used := map[string]bool{}
	for _, v := range e.values {
		c := e.name + exported(v.Value)
		if v.Value == "" {
			c = e.name + "Empty"
		}
		for used[c] {
			c += "_"
		}
		used[c] = true
		fmt.Fprintf(&b, "\t%s %s = %q\n", c, e.name, v.Value)
	}
	b.WriteString(")\n")
	return b.String()
}

func sortedEnums(p *pkg) []*enum {
	out := make([]*enum, 0, len(p.enums))
	for _, e := range p.enums {
		out = append(out, e)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].name < out[j].name })
	return out
}

// describe turns an error's name for a place into a doc comment's: column "profile" is the object
// in the column profile, and each element of parameter :users is each element of the parameter :users.
func describe(where string) string {
	where = strings.ReplaceAll(where, `"`, "")
	where = strings.Replace(where, "column ", "the column ", 1)
	where = strings.Replace(where, "parameter ", "the parameter ", 1)
	if strings.HasPrefix(where, "each element of ") {
		return "each element of " + strings.TrimPrefix(where, "each element of ")
	}
	return "the object in " + where
}

// comment writes text as a Go comment, a line per line.
func comment(text, indent string) string {
	var b strings.Builder
	for _, line := range strings.Split(strings.TrimSpace(text), "\n") {
		line = strings.TrimRight(line, " \t")
		if line == "" {
			b.WriteString(indent + "//\n")
			continue
		}
		b.WriteString(indent + "// " + line + "\n")
	}
	return b.String()
}
