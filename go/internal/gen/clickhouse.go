package gen

import (
	"fmt"
	"regexp"
	"slices"
	"strconv"
	"strings"
)

// clickhouseBase is what every go-clickhouse package declares: DBTX, and the readers of a statement's rows.
const clickhouseBase = `// This package needs clickhouse-go v2.52 or later, and doesn't build with an earlier one, which gives some of an enum's
// labels and of a LowCardinality's floats as others, and before v2.48 sends text that holds a backslash as another.
const _ = uint(clickhouse.ClientVersionMinor - 52)

// DBTX is what this package's statements run on: what clickhouse.Open returns has these methods.
type DBTX interface {
	Exec(ctx context.Context, query string, args ...any) error
	Query(ctx context.Context, query string, args ...any) (driver.Rows, error)
}

// reyloCHText is a parameter's text, which ClickHouse reads as the type the statement declares it, or why it has none.
type reyloCHText struct {
	name, text string
	err        error
}

// reyloWith is ctx with a statement's parameters. The driver is given their text, since it would escape a value again.
func reyloWith(ctx context.Context, file string, params []reyloCHText) (context.Context, error) {
	texts := make(clickhouse.Parameters, len(params))
	for _, p := range params {
		if p.err != nil {
			return nil, fmt.Errorf("%s: parameter :%s: %w", file, p.name, p.err)
		}
		texts[p.name] = p.text
	}
	if len(params) == 0 {
		return ctx, nil
	}
	return clickhouse.Context(ctx, clickhouse.WithParameters(texts)), nil
}

// reyloQuery runs a statement that returns rows of columns.
func reyloQuery(ctx context.Context, db DBTX, file, query string, columns []reyloCHColumn, params ...reyloCHText) (driver.Rows, error) {
	ctx, err := reyloWith(ctx, file, params)
	if err != nil {
		return nil, err
	}
	rows, err := db.Query(ctx, query)
	if err != nil {
		return nil, err
	}
	read, err := reyloCHColumns(rows, columns)
	if err != nil {
		rows.Close()
		return nil, fmt.Errorf("%s: %w", file, err)
	}
	return read, nil
}

// reyloExec runs a statement that returns none.
func reyloExec(ctx context.Context, db DBTX, file, query string, params ...reyloCHText) error {
	ctx, err := reyloWith(ctx, file, params)
	if err != nil {
		return err
	}
	return db.Exec(ctx, query)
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
	return &r, reyloCHEnd(rows)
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
	return out, reyloCHEnd(rows)
}

// reyloCHEnd is the error a result ended with, or one where its last rows weren't its own: with the setting extremes on,
// clickhouse-go gives the least and the greatest value of each column over its native protocol as two rows more.
func reyloCHEnd(rows driver.Rows) error {
	if err := rows.Err(); err != nil {
		return err
	}
	if named, ok := rows.(*reyloCHRows); ok {
		rows = named.Rows
	}
	const extremes = 8 // the packet they come in, which only the driver's own block says
	if own := reflect.ValueOf(rows); own.Kind() == reflect.Pointer && own.Elem().Kind() == reflect.Struct {
		if block := own.Elem().FieldByName("block"); block.Kind() == reflect.Pointer && !block.IsNil() && block.Elem().Kind() == reflect.Struct {
			if packet := block.Elem().FieldByName("Packet"); packet.CanUint() && packet.Uint() == extremes {
				return errors.New("the setting extremes is on, whose rows clickhouse-go gives as the statement's own: turn it off for this query")
			}
		}
	}
	return nil
}

// reyloCloseRows closes rows, keeping the error a driver reports there, as an error the server sends
// after the rows, where no earlier one was returned.
func reyloCloseRows(rows driver.Rows, err *error) {
	if cerr := rows.Close(); *err == nil {
		*err = cerr
	}
}

// reyloEach runs a statement and yields its rows as they arrive, then its error, if any. It cancels a statement whose
// loop ends early, since closing its rows would read the rest of them.
func reyloEach[T any](ctx context.Context, db DBTX, file, query string, columns []reyloCHColumn, params []reyloCHText, scan func(driver.Rows) (T, error)) iter.Seq2[T, error] {
	return func(yield func(T, error) bool) {
		var zero T
		ctx, cancel := context.WithCancel(ctx)
		defer cancel()
		rows, err := reyloQuery(ctx, db, file, query, columns, params...)
		if err != nil {
			yield(zero, err)
			return
		}
		for rows.Next() {
			r, err := scan(rows)
			if !yield(r, err) || err != nil {
				cancel()
				rows.Close()
				return
			}
		}
		if err := reyloCHEnd(rows); err != nil {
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
	if s.Nullable && !at.param && clickhouseTupled(s.Type) {
		return "", fmt.Errorf("%s is a Nullable(Tuple), which clickhouse-go can't read yet: select its elements, as x.a", at.where)
	}
	if s.Nullable && r.typ != "*big.Int" && s.Type.Kind != "union" {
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
	// raw is a type clickhouse-go fills, which a parameter has no use for.
	raw := func(typ string) string {
		if at.param {
			return typ
		}
		return m.file.named(typ)
	}
	if t == nil {
		return r, fmt.Errorf("%s has no type", at.where)
	}
	if g, ok := orbTypes[t.Label]; ok && (t.Kind == "tuple" || t.Kind == "array") {
		return same(m.file.named("github.com/paulmach/orb." + g.typ))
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
			return reading{"string", raw(shopspring), m.helper("reyloCHDecimalString")}, nil
		}
		return same(m.file.named(shopspring))
	case "uuid":
		if c := m.pkg.codecs.UUID; c != "" && c != googleUUID+".UUID" {
			typ := m.file.named(c)
			return reading{typ, "reyloCHUUIDRaw", m.helper("reyloCHUUIDOf") + "[" + typ + "]"}, nil
		}
		return same(m.file.named(googleUUID + ".UUID"))
	case "string":
		if t.Format == "ipv4" || t.Format == "ipv6" {
			return reading{m.file.named("net/netip.Addr"), raw("net.IP"), fmt.Sprintf("%s(%t)", m.helper("reyloCHAddr"), t.Format == "ipv4")}, nil
		}
		return same("string")
	case "enum":
		name, err := m.enumType(t, at)
		return reading{name, "string", m.helper("reyloCHLabelOf") + "[" + name + "]"}, err
	case "date":
		if m.pkg.codecs.Date == civilPath+".Date" {
			return reading{m.file.named(civilPath + ".Date"), raw("time.Time"), m.helper("reyloCHCivilDay")}, nil
		}
		return reading{m.file.named("time.Time"), m.file.named("time.Time"), m.helper("reyloCHDay")}, nil
	case "instant":
		return reading{m.file.named("time.Time"), m.file.named("time.Time"), fmt.Sprintf("%s(%d)", m.helper("reyloCHInstant"), max(t.seconds(), 0))}, nil
	case "struct":
		return m.clickhouseTuple(t, at)
	case "tuple":
		return m.clickhouseUnnamed(t, at)
	case "union":
		return m.clickhouseVariant(t, at)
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

// orbTypes are the Go types of ClickHouse's geometric types, those clickhouse-go fills, each with the one it is a list of.
var orbTypes = map[string]struct{ typ, of string }{
	"Point": {"Point", ""}, "Ring": {"Ring", "Point"}, "LineString": {"LineString", "Point"}, "Polygon": {"Polygon", "Ring"},
	"MultiLineString": {"MultiLineString", "LineString"}, "MultiPolygon": {"MultiPolygon", "Polygon"},
}

// clickhouseFields gives a tuple's elements the names ClickHouse knows them by, 1 and up, or a Variant's types their own.
func clickhouseFields(t *Type) []Slot {
	var fields []Slot
	for i, e := range t.Elements {
		e.Name = fmt.Sprint(i + 1)
		fields = append(fields, e)
	}
	for _, one := range t.Members {
		name := one.Label
		if name == "" {
			name = one.Kind
		}
		fields = append(fields, Slot{Name: name, Type: one, Nullable: true})
	}
	return fields
}

// clickhouseUnnamed is how a Tuple whose elements have no names is read: as a struct of X1, X2 and so on.
func (m *mapper) clickhouseUnnamed(t *Type, at place) (r reading, err error) {
	if strings.Contains(at.where, "'s key \"") && !at.param {
		return r, fmt.Errorf("%s is a Tuple of unnamed elements inside another, which clickhouse-go can't read: name them in the statement, as x::Tuple(a UInt8, b String)", at.where)
	}
	fields := clickhouseFields(t)
	name, err := m.structType(fields, nil, at)
	if err != nil || at.param {
		return reading{name, "[]any", ""}, err
	}
	var fills strings.Builder
	for i, f := range fields {
		if clickhouseTupled(f.Type) || f.Type.Bits > 64 && !f.Nullable {
			return r, fmt.Errorf("%s holds another tuple, or an integer of more than 64 bits, and its elements have no names, so clickhouse-go can't read it whole: name them in the statement, as x::Tuple(a UInt8, b Int256)", at.where)
		}
		one := m.reads[fmt.Sprintf("%s's key %q", at.where, f.Name)]
		m.file.imports["fmt"] = true
		fmt.Fprintf(&fills, "\tif v.%s, err = %s(raw[%d]); err != nil {\n\t\treturn v, fmt.Errorf(\"%d: %%w\", err)\n\t}\n", exported(f.Name), m.clickhouseAny(one, f.Nullable), i, i+1)
	}
	read := "read" + name
	if err := m.pkg.declare(read, m.file.source); err != nil {
		return r, err
	}
	m.file.imports["fmt"] = true
	m.file.decls = append(m.file.decls, fmt.Sprintf("func %s(raw []any) (v %s, err error) {\n\tif len(raw) != %d {\n\t\treturn v, fmt.Errorf(\"a tuple of %%d elements, not %d\", len(raw))\n\t}\n%s\treturn v, nil\n}\n", read, name, len(fields), len(fields), fills.String()))
	return reading{name, "[]any", read}, nil
}

// clickhouseScalar says whether a type holds no other.
func clickhouseScalar(t *Type) bool {
	return t.Kind != "array" && t.Kind != "tuple" && t.Kind != "struct" && t.Kind != "union"
}

// clickhouseTupled says whether a type is a tuple, but for a geometry's, or holds one. clickhouse-go fills a struct for
// a column's, or for one in a list or in a tuple with names, and gives any other as a map of any.
func clickhouseTupled(t *Type) bool {
	if _, ok := orbTypes[t.Label]; ok {
		return false
	}
	return t.Kind == "tuple" || t.Kind == "struct" || t.Kind == "array" && clickhouseTupled(t.Element.Type)
}

// clickhouseAny is the function that reads a value clickhouse-go gives as any, a big.Int and no pointer to one where it
// takes no null.
func (m *mapper) clickhouseAny(r reading, nullable bool) string {
	if r.raw == "*big.Int" && !nullable {
		r.raw, r.read = "big.Int", m.helper("reyloCHBigOf")
	}
	if r.read == "" {
		return m.helper("reyloCHAs") + "[" + r.raw + "]"
	}
	return fmt.Sprintf("%s(%s)", m.helper("reyloCHThen"), r.read)
}

// clickhouseVariant is how a Variant is read: as a struct with a pointer for each type it may hold, one of them set, and
// nil for a null.
func (m *mapper) clickhouseVariant(t *Type, at place) (r reading, err error) {
	if at.param {
		return r, fmt.Errorf("%s is a Variant, whose text ClickHouse reads as the first of its types that takes it: pass the one it holds, and cast it in the statement", at.where)
	}
	fields := clickhouseFields(t)
	for _, f := range fields {
		if !clickhouseScalar(f.Type) {
			return r, fmt.Errorf("%s is a Variant that may hold a list or a tuple, which has no Go type yet: select one of its types, as x.String", at.where)
		}
	}
	name, err := m.structType(fields, nil, at)
	if err != nil {
		return r, err
	}
	var kinds []string
	for _, f := range fields {
		one, err := m.clickhouseReading(f.Type, at.inside(f.Name, fmt.Sprintf("%s's key %q", at.where, f.Name)))
		if err != nil {
			return r, err
		}
		if one.typ == "*big.Int" {
			one.typ, one.raw = "big.Int", "big.Int"
		}
		kinds = append(kinds, fmt.Sprintf("%q: %s(func(v *%s) **%s { return &v.%s }, %s)", clickhouseShape(Slot{Type: f.Type}), "reyloCHInto", name, one.typ, exported(f.Name), m.clickhouseAny(one, true)))
	}
	m.file.imports["github.com/ClickHouse/clickhouse-go/v2/lib/chcol"] = true
	return reading{"*" + name, "chcol.Variant", fmt.Sprintf("%s(map[string]func(*%s, any) error{%s})", m.helper("reyloCHVariantOf"), name, strings.Join(kinds, ", "))}, nil
}

// clickhouseElement is how a value inside another is read.
func (m *mapper) clickhouseElement(s Slot, at place) (reading, error) {
	if isMapType(s.Type) && !at.param {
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
	var reads [2]string
	for i, f := range t.Element.Type.Fields {
		if parts[i], err = m.clickhouseElement(f, at.element("each "+f.Name)); err != nil {
			return r, err
		}
		if i == 0 && (parts[i].typ == "*big.Int" || parts[i].typ == "decimal.Decimal") {
			return r, fmt.Errorf("%s is a Map whose keys are %s, which a Go map compares by their pointers: %s", at.where, parts[i].typ, map[bool]string{true: "declare it as Array(Tuple(K, V)), and cast it to the Map", false: "cast it in the statement, as x::Array(Tuple(key K, value V))"}[at.param])
		}
		if !at.param && (clickhouseTupled(f.Type) || i == 0 && strings.HasPrefix(f.Type.Format, "ipv")) {
			return r, fmt.Errorf("%s is a Map keyed by an address, or that holds a tuple, which clickhouse-go can't read whole: cast it in the statement, as x::Array(Tuple(key K, value V))", at.where)
		}
		reads[i] = m.clickhouseAny(parts[i], f.Nullable)
	}
	return reading{"map[" + parts[0].typ + "]" + parts[1].typ, "reyloCHEntries", fmt.Sprintf("%s(%s, %s)", m.helper("reyloCHMapOf"), reads[0], reads[1])}, nil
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
	columns := strings.TrimSuffix(sqlConst, "SQL") + "Columns"
	if card != "none" {
		if err := m.pkg.declare(columns, m.file.source); err != nil {
			return "", err
		}
		fmt.Fprintf(&b, "// %s are the columns this code reads, by name, and their types.\nvar %[1]s = []reyloCHColumn{\n", columns)
		for _, c := range cols {
			fmt.Fprintf(&b, "\t{%q, %q},\n", c.slot.Name, clickhouseShape(c.slot))
		}
		b.WriteString("}\n\n")
	}
	run := func(doc, result, failed, collect string) {
		fmt.Fprintf(&b, "// Run runs the statement and returns %s.\nfunc (q %s) Run(ctx context.Context, db DBTX) (%s, error) {\n\trows, err := reyloQuery(ctx, db, %q, %s, %s%s)\n\tif err != nil {\n\t\treturn %s, err\n\t}\n\treturn %s(rows, %s)\n}\n\n", doc, queryName, result, q.source, sqlConst, columns, list, failed, collect, scan)
	}
	switch card {
	case "none":
		// ClickHouse says nothing of how many rows a write changed.
		fmt.Fprintf(&b, "// Run runs the statement.\nfunc (q %s) Run(ctx context.Context, db DBTX) error {\n\treturn reyloExec(ctx, db, %q, %s%s)\n}\n", queryName, q.source, sqlConst, list)
		return b.String(), nil
	case "one":
		run("its one row", rowName, rowName+"{}", "reyloExactlyOne")
	case "at_most_one":
		run("its row, or nil when it finds none", "*"+rowName, "nil", "reyloAtMostOne")
	case "many":
		m.file.imports["iter"] = true
		run("every row", "[]"+rowName, "nil", "reyloCollect")
		fmt.Fprintf(&b, "// All runs the statement and yields its rows as they arrive.\nfunc (q %s) All(ctx context.Context, db DBTX) iter.Seq2[%s, error] {\n\treturn reyloEach(ctx, db, %q, %s, %s, []reyloCHText{%s}, %s)\n}\n\n", queryName, rowName, q.source, sqlConst, columns, strings.Join(args, ", "), scan)
	default:
		return "", fmt.Errorf("the statement's cardinality %q is new to this generator", card)
	}
	return b.String() + m.clickhouseScan(q, cols), nil
}

// clickhouseShape is a column's type as far as its Go type follows it: reyloCHShape's of the type's own text.
func clickhouseShape(s Slot) string {
	t, shape := s.Type, s.Type.Label
	if _, ok := orbTypes[t.Label]; ok {
		return t.Label
	}
	switch {
	case t.Kind == "instant" && t.Label == "DateTime64":
		// How its count is read turns on its digits.
		shape = fmt.Sprintf("DateTime64(%d)", t.seconds())
	case t.Kind == "tuple" || t.Kind == "union":
		var parts []string
		for _, f := range clickhouseFields(t) {
			f.Nullable = f.Nullable && t.Kind == "tuple"
			parts = append(parts, clickhouseShape(f))
		}
		if t.Kind == "union" {
			slices.Sort(parts)
			return "Variant(" + strings.Join(parts, ", ") + ")"
		}
		shape = "Tuple(" + strings.Join(parts, ", ") + ")"
	case isMapType(t):
		shape = "Map(" + clickhouseShape(t.Element.Type.Fields[0]) + ", " + clickhouseShape(t.Element.Type.Fields[1]) + ")"
	case t.Kind == "array":
		shape = "Array(" + clickhouseShape(*t.Element) + ")"
	case t.Kind == "struct":
		fields := make([]string, len(t.Fields))
		for i, f := range t.Fields {
			fields[i] = strconv.Quote(f.Name) + " " + clickhouseShape(f)
		}
		slices.Sort(fields)
		shape = "Tuple(" + strings.Join(fields, ", ") + ")"
	}
	if s.Nullable {
		return "Nullable(" + shape + ")"
	}
	return shape
}

// utcTimes says whether each DateTime64 in the type a statement writes for a parameter, {name:Type}, names UTC as its
// zone. ClickHouse loses the sign of a time in the second before 1970, which only such a type can be given otherwise.
func utcTimes(sql, name string) bool {
	_, rest, ok := strings.Cut(sql, "{"+name+":")
	written, _, _ := strings.Cut(rest, "}")
	times := dateTimes.FindAllStringSubmatch(written, -1)
	for _, m := range times {
		if m[1] == "" {
			return false
		}
	}
	return ok && len(times) > 0
}

var dateTimes = regexp.MustCompile(`(?i)datetime(?:64)?\s*(?:\(\s*\d+\s*(?:,\s*(\\?'(?:Etc/)?(?:UTC|UCT|Universal|Zulu)\\?')\s*)?\))?`)

// clickhouseTuple is how a named Tuple is read: into a struct of what clickhouse-go fills, which its fields come from.
func (m *mapper) clickhouseTuple(t *Type, at place) (r reading, err error) {
	for _, f := range t.Fields {
		if isMapType(f.Type) {
			if _, err := m.clickhouseElement(f, at.inside(f.Name, fmt.Sprintf("%s's key %q", at.where, f.Name))); err != nil {
				return r, err
			}
		}
	}
	name, err := m.structType(t.Fields, nil, at)
	if err != nil {
		return r, err
	}
	raw, read := unexported(name)+"Raw", "read"+name
	for _, n := range []string{raw, read} {
		if err := m.pkg.declare(n, m.file.source); err != nil {
			return r, err
		}
	}
	var fields, fills strings.Builder
	for _, f := range t.Fields {
		one, field := m.reads[fmt.Sprintf("%s's key %q", at.where, f.Name)], exported(f.Name)
		if one.raw == "*big.Int" && !f.Nullable {
			// Inside a tuple, clickhouse-go fills a big.Int and no pointer to one.
			one.raw, one.read = "big.Int", m.helper("reyloCHBigOf")
		}
		fmt.Fprintf(&fields, "\t%s %s `ch:%s`\n", field, one.raw, strconv.Quote(f.Name))
		if one.read == "" {
			fmt.Fprintf(&fills, "\tv.%[1]s = raw.%[1]s\n", field)
			continue
		}
		m.file.imports["fmt"] = true
		fmt.Fprintf(&fills, "\tif v.%[1]s, err = %[2]s(raw.%[1]s); err != nil {\n\t\treturn v, fmt.Errorf(%[3]q, err)\n\t}\n", field, one.read, strings.ReplaceAll(f.Name, "%", "%%")+": %w")
	}
	if !at.param {
		m.file.decls = append(m.file.decls, fmt.Sprintf("// %[1]s is what clickhouse-go fills for a %[2]s.\ntype %[1]s struct {\n%[3]s}\n\nfunc %[4]s(raw %[1]s) (v %[2]s, err error) {\n%[5]s\treturn v, nil\n}\n", raw, name, fields.String(), read, fills.String()))
	}
	return reading{name, raw, read}, nil
}

// clickhouseWriter is the function that writes a parameter, or a value inside one, as the text ClickHouse reads its type
// from. ClickHouse changes some values that its types can't hold and says nothing, so each is held to its type first.
func (m *mapper) clickhouseWriter(s Slot, goType, where string) (string, error) {
	if s.Nullable && goType != "*big.Int" {
		s.Nullable = false
		w, err := m.clickhouseWriter(s, strings.TrimPrefix(goType, "*"), where)
		return m.helper("reyloCHOrNull") + "(" + w + ")", err
	}
	t := s.Type
	if _, ok := orbTypes[t.Label]; ok && !clickhouseScalar(t) {
		write := m.helper("reyloCHPoint")
		var wrap func(label string) string
		wrap = func(label string) string {
			if of := orbTypes[label].of; of != "" {
				return fmt.Sprintf("%s[orb.%s](%s)", m.helper("reyloCHSpan"), orbTypes[label].typ, wrap(of))
			}
			return write
		}
		return wrap(t.Label), nil
	}
	between := func() string { return fmt.Sprintf("%q, %q", t.Min, t.Max) }
	switch t.Kind {
	case "boolean":
		return m.helper("reyloCHBool"), nil
	case "integer":
		if t.Bits > 64 {
			return fmt.Sprintf("%s(%d, %t, %t)", m.helper("reyloCHBig"), t.Bits, t.Unsigned, s.Nullable), nil
		}
		return m.helper("reyloCHInt") + "[" + goType + "]", nil
	case "float":
		if t.Label == "BFloat16" {
			return m.helper("reyloCHBFloat16"), nil
		}
		return m.helper("reyloCHFloat") + "[" + goType + "]", nil
	case "decimal":
		if goType == "string" {
			return fmt.Sprintf("%s(%d, %d)", m.helper("reyloCHNumber"), t.Precision-t.Scale, t.Scale), nil
		}
		return fmt.Sprintf("%s(%d, %d)", m.helper("reyloCHDecimal"), t.Precision-t.Scale, t.Scale), nil
	case "uuid":
		return m.helper("reyloCHUUID") + "[" + goType + "]", nil
	case "string":
		if t.Format != "" {
			return fmt.Sprintf("%s(%t)", m.helper("reyloCHIP"), t.Format == "ipv4"), nil
		}
		if t.Size != nil && t.Size.Exact != nil {
			return fmt.Sprintf("%s(%d)", m.helper("reyloCHFixed"), *t.Size.Exact), nil
		}
		return m.helper("reyloCHString"), nil
	case "enum":
		return fmt.Sprintf("%s[%s](%s)", m.helper("reyloCHLabel"), goType, quotedValues(t.Values)), nil
	case "date":
		if strings.HasPrefix(goType, "civil.") {
			return m.helper("reyloCHCivilDate") + "(" + between() + ")", nil
		}
		return m.helper("reyloCHDate") + "(" + between() + ")", nil
	case "instant":
		return fmt.Sprintf("%s(%d, %s, %t)", m.helper("reyloCHTime"), max(t.seconds(), 0), between(), m.utc), nil
	case "array":
		if isMapType(t) {
			f := t.Element.Type.Fields
			k, err := m.clickhouseWriter(f[0], m.reads["each key of "+where].typ, "each key of "+where)
			if err != nil {
				return "", err
			}
			v, err := m.clickhouseWriter(f[1], m.reads["each value of "+where].typ, "each value of "+where)
			return fmt.Sprintf("%s(%s, %s)", m.helper("reyloCHMap"), k, v), err
		}
		w, err := m.clickhouseWriter(*t.Element, strings.TrimPrefix(goType, "[]"), "each element of "+where)
		return m.helper("reyloCHList") + "(" + w + ")", err
	case "struct", "tuple":
		if t.Kind == "tuple" {
			t = &Type{Kind: "struct", Fields: clickhouseFields(t)}
		}
		write := "write" + goType
		if err := m.pkg.declare(write, m.file.source); err != nil {
			return "", err
		}
		var parts strings.Builder
		for _, f := range t.Fields {
			at := fmt.Sprintf("%s's key %q", where, f.Name)
			w, err := m.clickhouseWriter(f, m.reads[at].typ, at)
			if err != nil {
				return "", err
			}
			fmt.Fprintf(&parts, "\t\t%s(%q, v.%s, %s),\n", m.helper("reyloCHField"), f.Name, exported(f.Name), w)
		}
		m.file.decls = append(m.file.decls, fmt.Sprintf("func %s(v %s, top bool) (string, error) {\n\treturn reyloCHTuple(\n%s\t)\n}\n", write, goType, parts.String()))
		m.helper("reyloCHTuple")
		return write, nil
	}
	return "", fmt.Errorf("%s is %s, which this generator can't write: pass its text, as {%s:String}", where, t.Kind, where)
}
