package gen

import (
	"fmt"
	"strings"
)

// clickhouseBase is what every go-clickhouse package declares: DBTX, and the readers of a statement's rows.
const clickhouseBase = `// DBTX is what this package's statements run on: what clickhouse.Open returns has these methods.
type DBTX interface {
	Exec(ctx context.Context, query string, args ...any) error
	Query(ctx context.Context, query string, args ...any) (driver.Rows, error)
}

// ErrNoRows is the error of a statement that returns one row, and found none.
var ErrNoRows = errors.New("the statement returned no row")

// ErrTooManyRows is the error of a statement that returns one row, or none, and found more.
var ErrTooManyRows = errors.New("the statement returned more than one row")

// reyloExactlyOne reads the row of a statement that returns exactly one: ErrNoRows when there is none.
func reyloExactlyOne[T any](rows driver.Rows, scan func(driver.Rows) (T, error)) (T, error) {
	r, err := reyloAtMostOne(rows, scan)
	if err != nil || r == nil {
		var zero T
		if err == nil {
			err = ErrNoRows
		}
		return zero, err
	}
	return *r, nil
}

// reyloAtMostOne reads the row of a statement that returns at most one: nil when there is none.
func reyloAtMostOne[T any](rows driver.Rows, scan func(driver.Rows) (T, error)) (_ *T, err error) {
	defer reyloCloseRows(rows, &err)
	if !rows.Next() {
		return nil, rows.Err()
	}
	r, err := scan(rows)
	if err != nil {
		return nil, err
	}
	if rows.Next() {
		return nil, ErrTooManyRows
	}
	return &r, rows.Err()
}

// reyloCollect reads every row of a statement.
func reyloCollect[T any](rows driver.Rows, scan func(driver.Rows) (T, error)) (_ []T, err error) {
	defer reyloCloseRows(rows, &err)
	out := []T{}
	for rows.Next() {
		r, err := scan(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

// reyloCloseRows closes rows, keeping the error a driver reports there, as an error the server sends
// after the rows, where no earlier one was returned.
func reyloCloseRows(rows driver.Rows, err *error) {
	if cerr := rows.Close(); *err == nil {
		*err = cerr
	}
}

// reyloEach runs a statement and yields its rows as they arrive, then its error, if any.
func reyloEach[T any](ctx context.Context, db DBTX, query string, args []any, scan func(driver.Rows) (T, error)) iter.Seq2[T, error] {
	return func(yield func(T, error) bool) {
		var zero T
		rows, err := db.Query(ctx, query, args...)
		if err != nil {
			yield(zero, err)
			return
		}
		defer rows.Close()
		for rows.Next() {
			r, err := scan(rows)
			if !yield(r, err) || err != nil {
				return
			}
		}
		if err := rows.Err(); err != nil {
			yield(zero, err)
		} else if err := rows.Close(); err != nil {
			yield(zero, err)
		}
	}
}
`

// reading is how a ClickHouse value is read. clickhouse-go fills a destination of one exact type, which isn't always
// the type a program is given: a date comes at midnight in the machine's own zone, and a DateTime64 far from 1970 as
// another time (reyloCHInstant). Read into any, it loses some values with no error, so nothing is.
type reading struct {
	typ  string // the Go type a program is given
	raw  string // the Go type clickhouse-go fills
	read string // the function from raw to typ, or "" where the two are one
}

// clickhouseSlot is the Go type of a ClickHouse parameter, column or field, a pointer where it may be null, and keeps
// how it is read.
func (m *mapper) clickhouseSlot(s Slot, at place) (string, error) {
	r, err := m.clickhouseReading(s.Type, at)
	if err != nil {
		return "", err
	}
	if s.Nullable && r.typ != "*big.Int" {
		if r.read != "" {
			r.read = m.helper("reyloCHMaybe") + "(" + r.read + ")"
		}
		r.typ, r.raw = "*"+r.typ, "*"+r.raw
	}
	if m.reads == nil {
		m.reads = map[string]reading{}
	}
	m.reads[at.where] = r
	return r.typ, nil
}

// helper is the name of one of reylo.go's functions, which it then declares.
func (m *mapper) helper(name string) string {
	m.pkg.uses[name] = true
	return name
}

func (m *mapper) clickhouseReading(t *Type, at place) (r reading, err error) {
	same := func(typ string) (reading, error) { return reading{typ: typ, raw: typ}, nil }
	if t == nil {
		return r, fmt.Errorf("%s has no type", at.where)
	}
	switch t.Kind {
	case "boolean":
		return same("bool")
	case "integer":
		if t.Bits > 64 {
			return same("*" + m.file.named("math/big.Int"))
		}
		return same(map[bool]string{true: "uint", false: "int"}[t.Unsigned] + fmt.Sprint(t.Bits))
	case "float":
		// A BFloat16 too, whose every value a float32 holds.
		return same(map[bool]string{true: "float32", false: "float64"}[t.MantissaBits <= 23])
	case "decimal":
		if m.pkg.codecs.Decimal == "string" {
			return reading{"string", m.file.named(shopspring), m.helper("reyloCHDecimalString")}, nil
		}
		return same(m.file.named(shopspring))
	case "uuid":
		if c := m.pkg.codecs.UUID; c != "" && c != googleUUID+".UUID" {
			return reading{m.file.named(c), "[16]byte", m.helper("reyloUUIDOf")}, nil
		}
		return same(m.file.named(googleUUID + ".UUID"))
	case "string":
		if t.Format == "ipv4" || t.Format == "ipv6" {
			return reading{m.file.named("net/netip.Addr"), m.file.named("net.IP"), fmt.Sprintf("%s(%t)", m.helper("reyloCHAddr"), t.Format == "ipv4")}, nil
		}
		return same("string")
	case "enum":
		name, err := m.enumType(t, at)
		return reading{name, "string", m.helper("reyloCHLabelOf") + "[" + name + "]"}, err
	case "date":
		if m.pkg.codecs.Date == civilPath+".Date" {
			return reading{m.file.named(civilPath + ".Date"), m.file.named("time.Time"), m.helper("reyloCHCivilDay")}, nil
		}
		return reading{m.file.named("time.Time"), m.file.named("time.Time"), m.helper("reyloCHDay")}, nil
	case "instant":
		return reading{m.file.named("time.Time"), m.file.named("time.Time"), fmt.Sprintf("%s(%d)", m.helper("reyloCHInstant"), max(t.seconds(), 0))}, nil
	case "array":
		if t.Label == "Map" {
			return m.clickhouseMap(t, at)
		}
		e, err := m.clickhouseElement(*t.Element, at.element("each element"))
		if err != nil {
			return r, err
		}
		r = reading{typ: "[]" + e.typ, raw: "[]" + e.raw}
		if e.read != "" {
			r.read = m.helper("reyloCHEachOf") + "(" + e.read + ")"
		}
		return r, nil
	}
	return r, fmt.Errorf("%s is %s, which has no Go type yet: select it as text, as toString(x)", at.where, t.Kind)
}

// clickhouseElement is how a value inside another is read.
func (m *mapper) clickhouseElement(s Slot, at place) (reading, error) {
	if isMapType(s.Type) {
		// clickhouse-go gives one inside an array, a tuple or a map as a Go map, which has dropped each entry whose key
		// comes again (https://github.com/ClickHouse/clickhouse-go/issues/1976).
		return reading{}, fmt.Errorf("%s is a Map inside another value, of which clickhouse-go drops a repeated key's entries: cast it in the statement, as x::Array(Tuple(key K, value V))", at.where)
	}
	_, err := m.clickhouseSlot(s, at)
	return m.reads[at.where], err
}

func isMapType(t *Type) bool { return t != nil && t.Kind == "array" && t.Label == "Map" }

// clickhouseMap is how a Map is read: entry by entry, since it may hold a key twice, which a Go map can't.
func (m *mapper) clickhouseMap(t *Type, at place) (r reading, err error) {
	var parts [2]reading
	for i, f := range t.Element.Type.Fields {
		if parts[i], err = m.clickhouseElement(f, at.element("each "+f.Name)); err != nil {
			return r, err
		}
	}
	key, value := parts[0], parts[1]
	read := func(p reading) string {
		if p.read == "" {
			return m.helper("reyloCHAs") + "[" + p.raw + "]"
		}
		return fmt.Sprintf("%s(%s)", m.helper("reyloCHThen"), p.read)
	}
	return reading{"map[" + key.typ + "]" + value.typ, "reyloCHEntries", fmt.Sprintf("%s(%s, %s)", m.helper("reyloCHMapOf"), read(key), read(value))}, nil
}

// clickhouseScan is a row's scan on clickhouse-go: each column into the type it fills, then into the row's field.
func (m *mapper) clickhouseScan(q query, cols []column) string {
	m.file.imports["fmt"] = true
	m.file.imports["github.com/ClickHouse/clickhouse-go/v2/lib/driver"] = true
	var vars, targets, reads strings.Builder
	for i, c := range cols {
		if i > 0 {
			targets.WriteString(", ")
		}
		r := m.reads[fmt.Sprintf("column %q", c.slot.Name)]
		if r.read == "" {
			targets.WriteString("&r." + c.field)
			continue
		}
		fmt.Fprintf(&vars, "\tvar c%d %s\n", i, r.raw)
		fmt.Fprintf(&targets, "&c%d", i)
		fmt.Fprintf(&reads, "\tif r.%s, err = %s(c%d); err != nil {\n\t\treturn r, fmt.Errorf(%q, err)\n\t}\n", c.field, r.read, i, strings.ReplaceAll(fmt.Sprintf("%s: column %q", q.source, c.slot.Name), "%", "%%")+": %w")
	}
	return fmt.Sprintf("func scan%[1]sRow(rows driver.Rows) (r %[1]sRow, err error) {\n%s\tif err = rows.Scan(%s); err != nil {\n\t\treturn r, fmt.Errorf(%q, err)\n\t}\n%s\treturn r, nil\n}\n", q.name, vars.String(), targets.String(), strings.ReplaceAll(q.source, "%", "%%")+": %w", reads.String())
}

// clickhouseBody writes Run, All and the row's scan on clickhouse-go.
func clickhouseBody(m *mapper, q query, card, sqlConst string, args []string, cols []column) (string, error) {
	queryName, rowName, scan := q.name+"Query", q.name+"Row", "scan"+q.name+"Row"
	list := ""
	if len(args) > 0 {
		list = ", " + strings.Join(args, ", ")
	}
	var b strings.Builder
	run := func(doc, result, failed, collect string) {
		fmt.Fprintf(&b, "// Run runs the statement and returns %s.\nfunc (q %s) Run(ctx context.Context, db DBTX) (%s, error) {\n\trows, err := db.Query(ctx, %s%s)\n\tif err != nil {\n\t\treturn %s, err\n\t}\n\treturn %s(rows, %s)\n}\n\n", doc, queryName, result, sqlConst, list, failed, collect, scan)
	}
	switch card {
	case "none":
		// ClickHouse says nothing of how many rows a write changed.
		fmt.Fprintf(&b, "// Run runs the statement.\nfunc (q %s) Run(ctx context.Context, db DBTX) error {\n\treturn db.Exec(ctx, %s%s)\n}\n", queryName, sqlConst, list)
		return b.String(), nil
	case "one":
		run("its one row", rowName, rowName+"{}", "reyloExactlyOne")
	case "at_most_one":
		run("its row, or nil when it finds none", "*"+rowName, "nil", "reyloAtMostOne")
	case "many":
		m.file.imports["iter"] = true
		run("every row", "[]"+rowName, "nil", "reyloCollect")
		fmt.Fprintf(&b, "// All runs the statement and yields its rows as they arrive.\nfunc (q %s) All(ctx context.Context, db DBTX) iter.Seq2[%s, error] {\n\treturn reyloEach(ctx, db, %s, []any{%s}, %s)\n}\n\n", queryName, rowName, sqlConst, strings.Join(args, ", "), scan)
	default:
		return "", fmt.Errorf("the statement's cardinality %q is new to this generator", card)
	}
	return b.String() + m.clickhouseScan(q, cols), nil
}
