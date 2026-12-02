package gen

import (
	"fmt"
	"sort"
	"strings"
)

// pkg is what one package's files share: the Postgres enum types, declared once in reylo.go.
type pkg struct {
	name  string
	enums map[string]*enum // by Go name
}

type enum struct {
	name   string
	label  string // the database's name for it, empty for a CHECK's list
	values []EnumValue
}

// file collects one generated file's imports and the types it declares beside its query.
type file struct {
	imports map[string]bool
	decls   []string
	names   map[string]bool
}

func newFile() *file { return &file{imports: map[string]bool{}, names: map[string]bool{}} }

// mapper writes the Go type of each slot of one statement.
type mapper struct {
	pkg   *pkg
	file  *file
	query string // the statement's Go name, which names its nested types
}

// slotType is the Go type of a parameter, a column or a field: a pointer where it may be null,
// except a slice or raw JSON, whose nil is the null.
func (m *mapper) slotType(s Slot, name, where string, param bool) (string, error) {
	t, err := m.goType(s.Type, name, where, param)
	if err != nil {
		return "", err
	}
	if (s.Nullable || (param && s.Optional)) && !strings.HasPrefix(t, "[]") && t != "json.RawMessage" {
		return "*" + t, nil
	}
	return t, nil
}

func (m *mapper) goType(t *Type, name, where string, param bool) (string, error) {
	if t == nil {
		return "", fmt.Errorf("%s has no type", where)
	}
	if t.Label == "inet" || t.Label == "cidr" {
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
	case "date", "datetime", "instant", "zoned_datetime":
		m.file.imports["time"] = true
		return "time.Time", nil
	case "enum":
		return m.enumType(t, name)
	case "array":
		if t.Element == nil {
			return "", fmt.Errorf("%s is an array with no element type", where)
		}
		el := *t.Element
		if param {
			// A slice bound as a parameter holds no nulls.
			el.Nullable = false
		}
		inner, err := m.slotType(el, singular(name), "each element of "+where, param)
		if err != nil {
			return "", err
		}
		return "[]" + inner, nil
	case "struct":
		return m.structType(t.Fields, name, where, param)
	case "json":
		if t.Content == nil {
			m.file.imports["encoding/json"] = true
			return "json.RawMessage", nil
		}
		return m.slotType(*t.Content, name, where, param)
	case "decimal":
		// Exact, with infinity and NaN; which decimal package to offer instead is still open.
		m.file.imports["github.com/jackc/pgx/v5/pgtype"] = true
		return "pgtype.Numeric", nil
	case "duration":
		// Exact: months, days and microseconds apart, since a month has no fixed length.
		m.file.imports["github.com/jackc/pgx/v5/pgtype"] = true
		return "pgtype.Interval", nil
	}
	label := t.Label
	if label == "" {
		label = t.Kind
	}
	return "", fmt.Errorf("%s is %s, which has no Go type yet: cast it to text in the statement", where, label)
}

// structType declares a struct for an object inside JSON or a row of a rows parameter, named after
// the statement and the field that holds it.
func (m *mapper) structType(fields []Slot, name, where string, param bool) (string, error) {
	goName := m.query + exported(name)
	if m.file.names[goName] {
		for i := 2; ; i++ {
			if n := fmt.Sprintf("%s%d", goName, i); !m.file.names[n] {
				goName = n
				break
			}
		}
	}
	m.file.names[goName] = true
	var b strings.Builder
	fmt.Fprintf(&b, "// %s is %s.\ntype %s struct {\n", goName, describe(where), goName)
	seen := map[string]string{}
	for _, f := range fields {
		field := exported(f.Name)
		if other, ok := seen[field]; ok {
			return "", fmt.Errorf("%s has the keys %q and %q, which are both the Go field %s", where, other, f.Name, field)
		}
		seen[field] = f.Name
		ft, err := m.slotType(f, f.Name, fmt.Sprintf("%s's key %q", where, f.Name), param)
		if err != nil {
			return "", err
		}
		tag := f.Name
		if param && f.Optional {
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

// enumType is a database enum type, declared once per package and named after it, or the values a
// CHECK lists, declared beside the statement and named after the column.
func (m *mapper) enumType(t *Type, name string) (string, error) {
	if t.Label != "" {
		label := strings.TrimPrefix(t.Label, "public.")
		goName := exported(label)
		if e, ok := m.pkg.enums[goName]; ok {
			if e.label != t.Label {
				return "", fmt.Errorf("the enums %s and %s are both the Go type %s", e.label, t.Label, goName)
			}
			return goName, nil
		}
		m.pkg.enums[goName] = &enum{name: goName, label: t.Label, values: t.Values}
		return goName, nil
	}
	goName := m.query + exported(name)
	m.file.names[goName] = true
	m.file.decls = append(m.file.decls, enumDecl(&enum{name: goName, values: t.Values}))
	return goName, nil
}

func enumDecl(e *enum) string {
	var b strings.Builder
	if e.label != "" {
		fmt.Fprintf(&b, "// %s is the database enum %s.\n", e.name, e.label)
	} else {
		fmt.Fprintf(&b, "// %s is one of the values the column's CHECK constraint allows.\n", e.name)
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
