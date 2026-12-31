package matrix

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"maps"
	"math"
	"math/big"
	"os"
	"path/filepath"
	"reflect"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/jackc/pgx/v5/pgtype"
	"github.com/shopspring/decimal"
)

var update = flag.Bool("update", false, "rewrite the lists of what is refused")

// Conn is a mode's connection, or pool.
type Conn struct {
	DB     any                                                                 // what the queries run on
	Text   func(ctx context.Context, sql string, args ...any) (*string, error) // one value, as text
	Exec   func(ctx context.Context, sql string) error
	Server func(error) bool // whether an error is the database's own, which says what it refused in its own words
}

// SQL is a mode's pool on database/sql.
func SQL(t *testing.T, driver, source string, server func(error) bool) Conn {
	db, err := sql.Open(driver, source)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { db.Close() })
	return Conn{
		DB: db,
		Text: func(ctx context.Context, statement string, args ...any) (s *string, err error) {
			err = db.QueryRowContext(ctx, statement, args...).Scan(&s)
			return s, err
		},
		Exec: func(ctx context.Context, statement string) error {
			_, err := db.ExecContext(ctx, statement)
			return err
		},
		Server: server,
	}
}

// results are what became of each value in each place: the modes that refused it, under its codecs, type and value.
type results struct {
	sync.Mutex
	exact   int
	refused map[[3]string]map[string]map[string]bool // by place, then mode
}

func (r *results) refuse(e Entry, value, place, mode string) {
	r.Lock()
	defer r.Unlock()
	key := [3]string{e.Codecs, e.Case, value}
	if r.refused[key] == nil {
		r.refused[key] = map[string]map[string]bool{}
	}
	if r.refused[key][place] == nil {
		r.refused[key][place] = map[string]bool{}
	}
	r.refused[key][place][mode] = true
}

// Run reads and writes each value in each place, in each mode, and compares what is refused with the list
// refused/<list>.txt, which `go test -update` rewrites. A value that comes back as another fails the test.
func Run(t *testing.T, dialect, list string, entries []Entry, modes map[string]func(t *testing.T) Conn) {
	d := Dialects[dialect]
	// A driver that reads a time in the process's zone is caught where that isn't the session's.
	local, err := time.LoadLocation("America/New_York")
	if err != nil {
		t.Fatal(err)
	}
	time.Local = local
	r := &results{refused: map[[3]string]map[string]map[string]bool{}}
	t.Run("modes", func(t *testing.T) {
		for mode, connect := range modes {
			t.Run(mode, func(t *testing.T) {
				t.Parallel()
				conn := connect(t)
				for _, e := range entries {
					d.check(t, conn, mode, e, r)
				}
			})
		}
	})
	n := 0
	lines := []string{"# What the generated Go refuses of " + dialect + "'s types: the codecs, the type, the value (* where no code is written for", "# the type) and the places, with the modes where only some refuse it. Every other value comes back exactly."}
	for _, key := range slices.SortedFunc(maps.Keys(r.refused), func(a, b [3]string) int { return slices.Compare(a[:], b[:]) }) {
		var places []string
		for _, place := range slices.Sorted(maps.Keys(r.refused[key])) {
			in := r.refused[key][place]
			n += len(in)
			if key[2] != "*" && len(in) < len(modes) {
				place += "[" + strings.Join(slices.Sorted(maps.Keys(in)), " ") + "]"
			}
			places = append(places, place)
		}
		lines = append(lines, fmt.Sprintf("%s | %s | %s | %s", key[0], key[1], strings.ReplaceAll(key[2], "\n", `\n`), strings.Join(places, " ")))
	}
	t.Logf("%s: %d exact, %d refused", list, r.exact, n)
	path, text := filepath.Join("..", "refused", list+".txt"), strings.Join(lines, "\n")+"\n"
	if *update {
		if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	if os.Getenv("REYLO_GO_OLDEST") != "" {
		// An older driver may refuse more, though not most values, and stores nothing wrong either.
		if n > r.exact {
			t.Errorf("%d refused of %d", n, n+r.exact)
		}
		return
	}
	want, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	before, after := strings.Split(string(want), "\n"), strings.Split(text, "\n")
	for _, line := range after {
		if !slices.Contains(before, line) {
			t.Errorf("refused, and not in %s: %s", path, line)
		}
	}
	for _, line := range before {
		if c := strings.Split(line, " | "); len(c) > 1 && !slices.ContainsFunc(entries, func(e Entry) bool { return e.Case == c[1] }) {
			continue // of a type this server doesn't have
		}
		if !slices.Contains(after, line) {
			t.Errorf("in %s, and not refused as it says: %s", path, line)
		}
	}
}

// check runs one type in one place, on each of its values.
func (d *Dialect) check(t *testing.T, conn Conn, mode string, e Entry, r *results) {
	ctx := t.Context()
	c := d.Cases[slices.IndexFunc(d.Cases, func(c Case) bool { return c.Name == e.Case })]
	places := d.In(e.Codecs, c)
	p := places[slices.IndexFunc(places, func(p Place) bool { return p.Name == e.Place })]
	if e.Read == nil {
		r.refuse(e, "*", p.Name, mode)
		return
	}
	if e.Write == nil && p.Write != "" {
		r.refuse(e, "*", p.Name+"(write)", mode)
	}
	text := func(column, table string, id int) (string, error) {
		s, err := conn.Text(ctx, fmt.Sprintf("select %s from %s where id = %d", column, table, id))
		if s == nil {
			return "NULL", err
		}
		return *s, err
	}
	if e.Write != nil {
		if err := d.unset(ctx, conn, e); err != nil {
			t.Errorf("%s: a %s with no value, as %s: %v", e.Codecs, c.Type, p.Name, err)
		}
		if by, ok := d.Finer[c.Name]; ok && p.Name == "compared" {
			table, _, _ := strings.Cut(p.Got, ".")
			if err := d.finer(ctx, conn, e, table, by); err != nil {
				t.Errorf("%s: a %s: %v", e.Codecs, c.Type, err)
			}
		}
	}
	for i, value := range c.Values {
		id := i + 1
		wrong := func(format string, a ...any) {
			t.Errorf("%s: a %s, %s, as %s: %s", e.Codecs, c.Type, value, p.Name, fmt.Sprintf(format, a...))
		}
		row, err := run(ctx, e.Read, conn.DB, func(q reflect.Value) error { set(q.FieldByName("ID"), id); return nil })
		if err != nil {
			if want := e.Case + "_" + p.Name + "_read.sql: "; !conn.Server(err) && !strings.Contains(err.Error(), want) {
				wrong("the error doesn't name the statement: %v", err)
			}
			r.refuse(e, value, p.Name, mode)
			continue
		}
		if row.Kind() == reflect.Pointer {
			if row.IsNil() {
				wrong("no row")
				continue
			}
			row = row.Elem()
		}
		v := row.FieldByName("V")
		if p.Write == "" {
			how := loose{clock: d.Name == "mysql" && mode == "parsed", zeros: c.Kind == "decimal", digits: d.Name == "sqlserver"}
			check := func() error { return document(row, how) }
			if strings.HasPrefix(p.Name, "null") {
				check = func() error { return nulls(row) }
			}
			if err := check(); errors.Is(err, errJSON) {
				r.refuse(e, "*", p.Name+"(as JSON)", mode)
				continue
			} else if err != nil {
				wrong("%v", err)
				continue
			}
			r.Lock()
			r.exact++
			r.Unlock()
			continue
		}
		if e.Write == nil {
			continue
		}
		want, err := text(d.Text(c, p.Want), "in_"+c.Name, id)
		if err != nil {
			t.Fatal(err)
		}
		if v.Kind() == reflect.String && d.Name == "postgres" && c.Kind == "" && e.Codecs != "plain" {
			// What a write can hide: Postgres reads an xid8 of -1 as its largest. A string of plain's is a date in ISO 8601.
			if own, err := text(fmt.Sprintf(d.Written, p.Want), "in_"+c.Name, id); err != nil || own != v.String() {
				wrong("read %q, not %q, %v", v, own, err)
			}
		}
		if d.Own != nil && p.Name == "column" {
			if err := d.Own(c, v, func(column string) (string, error) { return text(column, "in_"+c.Name, id) }); err != nil {
				wrong("%v", err)
			}
		}
		nn, stored, _ := strings.Cut(p.Got, ".")
		if err := conn.Exec(ctx, d.empty(nn)); err != nil {
			t.Fatal(err)
		}
		n, err := run(ctx, e.Write, conn.DB, func(q reflect.Value) error { return give(q, id, v, row) })
		if errors.Is(err, errNull) {
			wrong("it holds a null, which its parameter takes none of")
			continue
		}
		if errors.As(err, new(typeError)) {
			// A type of another form there, as a member that takes a value's text: what the database writes.
			s, failed := text(fmt.Sprintf(d.Written, p.Want), "in_"+c.Name, id)
			if failed != nil {
				t.Fatal(failed)
			}
			n, err = run(ctx, e.Write, conn.DB, func(q reflect.Value) error { return give(q, id, reflect.ValueOf(s), row) })
			if errors.As(err, new(typeError)) {
				// Two types of the database, as a cidr's compared with an inet's parameter.
				r.refuse(e, value, p.Name+"(another type)", mode)
				continue
			}
		}
		if err != nil {
			if !conn.Server(err) && !strings.Contains(err.Error(), e.Case+"_"+p.Name+"_write.sql: parameter :") {
				wrong("the error doesn't name the parameter: %v", err)
			}
			r.refuse(e, value, p.Name, mode)
			continue
		}
		got, err := text(d.Text(c, stored), nn, id)
		if err != nil {
			wrong("nothing stored where %s was given, %v rows: %v", want, n, err)
			continue
		}
		if got != want && !(c.Kind == "decimal" && trimmed(got) == trimmed(want)) {
			wrong("stored %s, not %s, from %v", got, want, v)
			continue
		}
		r.Lock()
		r.exact++
		r.Unlock()
	}
}

// empty is the statement that deletes a table's rows.
func (d *Dialect) empty(table string) string {
	if d.Name == "clickhouse" {
		return "truncate table " + table
	}
	return "delete from " + table
}

// finer compares a column with a time just past the one it holds, which it can't hold itself, and says what matched:
// one rounded to the column first would.
func (d *Dialect) finer(ctx context.Context, conn Conn, e Entry, table string, by time.Duration) error {
	row, err := run(ctx, e.Read, conn.DB, func(q reflect.Value) error { set(q.FieldByName("ID"), 1); return nil })
	if err != nil {
		return err
	}
	var past any
	switch v := reflect.Indirect(row).FieldByName("V").Interface().(type) {
	case time.Time:
		past = v.Add(by)
	case string:
		// A time's text, with a digit past the ones it has.
		text, zone := strings.CutSuffix(v, "Z")
		if !strings.Contains(text, ".") {
			text += "."
		}
		if past = text + "4"; zone {
			past = text + "4Z"
		}
	default:
		return nil
	}
	if err := conn.Exec(ctx, d.empty(table)); err != nil {
		return err
	}
	_, err = run(ctx, e.Write, conn.DB, func(q reflect.Value) error {
		set(q.FieldByName("ID"), 1)
		return put(q.FieldByName("V"), reflect.ValueOf(past))
	})
	if err != nil {
		return fmt.Errorf("compared with %v, which it doesn't hold: %v", past, err)
	}
	if stored, err := conn.Text(ctx, "select 'a row' from "+table); err == nil {
		return fmt.Errorf("compared with %v, which it doesn't hold, %s matched", past, *stored)
	}
	return nil
}

// unset gives a parameter that takes no null a Go value that is one without being nil, as a pgtype value that isn't
// Valid is, alone or in a list, and says how it isn't refused by the parameter's name.
func (d *Dialect) unset(ctx context.Context, conn Conn, e Entry) error {
	null := func(t reflect.Type) bool {
		_, valid := t.FieldByName("Valid")
		return valid || t.PkgPath() == "net/netip" || t.PkgPath() == "net"
	}
	try := func(at func(q reflect.Value) reflect.Value) error {
		found := false
		_, err := run(ctx, e.Write, conn.DB, func(q reflect.Value) error {
			v := at(q)
			switch {
			case !v.IsValid() || v.Kind() == reflect.Pointer:
				return errNull
			case v.Kind() == reflect.Interface:
				// A nil one is a null where the column takes one.
				found = e.Place == "column" || e.Place == "row"
			case v.Kind() == reflect.Struct && null(v.Type()) || v.Type().PkgPath() == "net":
				found = true
			case v.Kind() == reflect.Slice && (d.Name != "clickhouse" && v.Type().Elem().Kind() == reflect.Slice || v.Type().Elem().Kind() == reflect.Interface || v.Type().Elem().Kind() == reflect.Struct && null(v.Type().Elem())):
				found = true
				v.Set(reflect.MakeSlice(v.Type(), 1, 1))
			}
			if !found {
				return errNull
			}
			return nil
		})
		if found && (err == nil || !strings.Contains(err.Error(), "_write.sql: parameter :") || !strings.Contains(err.Error(), " null")) {
			return fmt.Errorf("%s was given as a null, with the error %v", e.Place, err)
		}
		return nil
	}
	member := func(name string) func(q reflect.Value) reflect.Value {
		return func(q reflect.Value) reflect.Value {
			p := q.FieldByName("P")
			if !p.IsValid() {
				return q.FieldByName(name)
			}
			if p.Kind() == reflect.Slice {
				p.Set(reflect.MakeSlice(p.Type(), 1, 1))
				p = p.Index(0)
			}
			return p.FieldByName(name)
		}
	}
	return errors.Join(try(member("V")), try(member("A")))
}

// run calls a query's Run with its fields set.
func run(ctx context.Context, query, db any, fill func(reflect.Value) error) (reflect.Value, error) {
	q := reflect.New(reflect.TypeOf(query)).Elem()
	if err := fill(q); err != nil {
		return reflect.Value{}, err
	}
	out := q.MethodByName("Run").Call([]reflect.Value{reflect.ValueOf(ctx), reflect.ValueOf(db)})
	err, _ := out[len(out)-1].Interface().(error)
	return out[0], err
}

func set(f reflect.Value, id int) {
	if f.IsValid() {
		f.Set(reflect.ValueOf(id).Convert(f.Type()))
	}
}

var errNull = errors.New("a null for a type that has none")

// typeError is a value of a type that doesn't go into another as it is, or by Go's own conversion.
type typeError struct{ given, wanted reflect.Type }

func (e typeError) Error() string { return fmt.Sprintf("a %s is no %s", e.given, e.wanted) }

// give sets a query's parameters to the value read: v itself, or a member of p.
func give(q reflect.Value, id int, v, row reflect.Value) error {
	set(q.FieldByName("ID"), id)
	p := q.FieldByName("P")
	if !p.IsValid() {
		return put(q.FieldByName("V"), v)
	}
	if p.Kind() == reflect.Slice {
		p.Set(reflect.Append(p, reflect.New(p.Type().Elem()).Elem()))
		p = p.Index(0)
	}
	set(p.FieldByName("ID"), id)
	if a := p.FieldByName("A"); a.IsValid() {
		if err := put(a, row.FieldByName("A")); err != nil {
			return err
		}
	}
	return put(p.FieldByName("V"), v)
}

// put sets dst to v, through a pointer to it or to what it points to, each element of a list on its own.
func put(dst, v reflect.Value) error {
	pointer, held := dst.Kind() == reflect.Pointer, v.Kind() == reflect.Pointer
	switch {
	case v.Type().AssignableTo(dst.Type()):
		dst.Set(v)
	case generated(v.Type()) && generated(dst.Type()):
		// A tuple's struct, which each statement has its own of.
		for i := range v.NumField() {
			if err := put(dst.FieldByName(v.Type().Field(i).Name), v.Field(i)); err != nil {
				return err
			}
		}
	case generated(v.Type()) && !pointer:
		// A Variant's, with a pointer for each type, one of them set.
		for i := range v.NumField() {
			if f := v.Field(i); !f.IsNil() {
				return put(dst, f.Elem())
			}
		}
		return errNull
	case v.Kind() == reflect.Map && dst.Kind() == reflect.Map:
		dst.Set(reflect.MakeMap(dst.Type()))
		for _, k := range v.MapKeys() {
			key, value := reflect.New(dst.Type().Key()).Elem(), reflect.New(dst.Type().Elem()).Elem()
			if err := errors.Join(put(key, k), put(value, v.MapIndex(k))); err != nil {
				return err
			}
			dst.SetMapIndex(key, value)
		}
	case held && v.IsNil() && (pointer || dst.Kind() == reflect.Slice):
		// Nil, which a slice that takes no null stores as an empty one.
	case held && v.IsNil():
		return errNull
	case held:
		return put(dst, v.Elem())
	case pointer:
		p := reflect.New(dst.Type().Elem())
		if err := put(p.Elem(), v); err != nil {
			return err
		}
		dst.Set(p)
	case v.Kind() == reflect.Slice && dst.Kind() == reflect.Slice:
		if v.IsNil() {
			return nil
		}
		out := reflect.MakeSlice(dst.Type(), v.Len(), v.Len())
		for i := range v.Len() {
			if err := put(out.Index(i), v.Index(i)); err != nil {
				return err
			}
		}
		dst.Set(out)
	case v.Kind() == reflect.String && dst.Kind() == reflect.String:
		dst.Set(v.Convert(dst.Type()))
	case v.Kind() == reflect.Struct && v.FieldByName("Elements").IsValid() && dst.Kind() == reflect.Struct && dst.FieldByName("Elements").IsValid():
		// pgx's array, of pointers and of what they point to.
		for _, same := range []string{"Dims", "Valid"} {
			dst.FieldByName(same).Set(v.FieldByName(same))
		}
		return put(dst.FieldByName("Elements"), v.FieldByName("Elements"))
	case v.Kind() == reflect.Array && dst.Type() == reflect.TypeFor[[]byte]():
		// A UUID's bytes.
		b := reflect.New(v.Type()).Elem()
		b.Set(v)
		dst.Set(b.Slice(0, b.Len()).Convert(dst.Type()))
	case v.CanInt() && dst.CanInt() && !dst.OverflowInt(v.Int()), v.CanInt() && dst.CanUint() && v.Int() >= 0 && !dst.OverflowUint(uint64(v.Int())),
		v.CanUint() && dst.CanUint() && !dst.OverflowUint(v.Uint()), v.CanUint() && dst.CanInt() && int64(v.Uint()) >= 0 && !dst.OverflowInt(int64(v.Uint())),
		v.CanFloat() && dst.Kind() == reflect.Float64:
		dst.Set(v.Convert(dst.Type()))
	default:
		return typeError{v.Type(), dst.Type()}
	}
	return nil
}

// generated says whether a type is a struct of the generated code's own.
func generated(t reflect.Type) bool {
	return t.Kind() == reflect.Struct && strings.Contains(t.PkgPath(), "/matrixdb/")
}

// nulls says how a row's lists differ from x and a null, in v, and from a null and x, in w: of one dimension, or both
// in v as two.
func nulls(row reflect.Value) error {
	var elements []reflect.Value
	for _, name := range []string{"V", "W"} {
		list := reflect.Indirect(row.FieldByName(name))
		if list.IsValid() && list.Kind() == reflect.Struct {
			list = list.FieldByName("Elements")
		}
		if list.IsValid() && list.Kind() == reflect.Slice {
			for i := range list.Len() {
				elements = append(elements, list.Index(i))
			}
		}
	}
	null := func(v reflect.Value) bool {
		return slices.Contains([]reflect.Kind{reflect.Pointer, reflect.Slice, reflect.Map, reflect.Interface}, v.Kind()) && v.IsNil()
	}
	x := row.FieldByName("X")
	if len(elements) != 4 || !null(elements[1]) || !null(elements[2]) {
		return fmt.Errorf("read %v, not %v, two nulls and it again", elements, x)
	}
	for _, e := range []reflect.Value{elements[0], elements[3]} {
		one, x := reflect.Indirect(e), reflect.Indirect(x)
		if null(e) || fmt.Sprintf("%+v", one) != fmt.Sprintf("%+v", x) && !reflect.DeepEqual(one.Interface(), x.Interface()) {
			return fmt.Errorf("read %+v, not %+v", one, x)
		}
	}
	return nil
}

// loose is how a value in a document may differ from its column's, and be the same.
type loose struct {
	clock  bool // a time in the zone MySQL's DSN names, where text, which names none, is read in UTC
	zeros  bool // a decimal, whose trailing zeros pgx's binary form may lose
	digits bool // a float of which SQL Server writes 16 digits
}

// document says how a document a statement builds differs from the values it is built of, which the row has beside it
// as columns: x, y and z, by those keys, or x alone. A value that has its JSON alone there is errJSON.
func document(row reflect.Value, how loose) error {
	v, x := reflect.Indirect(row.FieldByName("V")), row.FieldByName("X")
	if v.IsValid() && v.Kind() == reflect.Slice && v.Len() == 1 && v.Type().Elem().Kind() == reflect.Struct && v.Index(0).FieldByName("X").IsValid() && v.Type() != x.Type() {
		// The one row of SQL Server's for json.
		v = v.Index(0)
	}
	switch {
	case !v.IsValid():
		return alike(v, x, how)
	case v.Kind() == reflect.Struct && v.FieldByName("X").IsValid() && v.Type() != x.Type():
		var raw error
		for _, name := range []string{"X", "Y", "Z"} {
			if of := row.FieldByName(name); of.IsValid() {
				if err := alike(v.FieldByName(name), of, how); errors.Is(err, errJSON) {
					raw = err
				} else if err != nil {
					return fmt.Errorf("%s: %w", name, err)
				}
			}
		}
		return raw
	case v.Kind() == reflect.Slice && v.Len() == 1 && (v.Type() != x.Type() || alike(v.Index(0), x, how) == nil):
		// A list of x alone.
		return alike(v.Index(0), x, how)
	}
	return alike(v, x, how)
}

// errJSON is a value whose Go type in a document is its JSON, where its column has another.
var errJSON = errors.New("the document has its JSON")

// alike says how two values differ, of one type or of two structs with the same fields.
func alike(a, b reflect.Value, how loose) error {
	for a.IsValid() && a.Kind() == reflect.Pointer {
		a = a.Elem()
	}
	for b.IsValid() && b.Kind() == reflect.Pointer {
		b = b.Elem()
	}
	differ := func() error {
		if !a.IsValid() || !b.IsValid() {
			return fmt.Errorf("one is null: %v and %v", a, b)
		}
		return fmt.Errorf("%#v is not %#v", a.Interface(), b.Interface())
	}
	if a.IsValid() && !b.IsValid() {
		if raw, ok := a.Interface().(json.RawMessage); ok && string(raw) == "null" {
			return nil
		}
	}
	if !a.IsValid() || !b.IsValid() {
		if a.IsValid() != b.IsValid() {
			return differ()
		}
		return nil
	}
	if raw, ok := a.Interface().(json.RawMessage); ok && a.Type() != b.Type() {
		if b.Kind() == reflect.Slice && b.IsNil() != (string(raw) == "null") {
			return differ()
		}
		return errJSON
	}
	if a.Type() == b.Type() {
		switch x := a.Interface().(type) {
		case time.Time:
			const clock = "2006-01-02 15:04:05.999999999"
			if y := b.Interface().(time.Time); !x.Equal(y) && !(how.clock && x.Format(clock) == y.Format(clock)) {
				return differ()
			}
			return nil
		case pgtype.Numeric:
			y := b.Interface().(pgtype.Numeric)
			if x.Valid != y.Valid || x.NaN != y.NaN || x.InfinityModifier != y.InfinityModifier || x.Int != nil && y.Int != nil && rat(x).Cmp(rat(y)) != 0 {
				return differ()
			}
			return nil
		case json.Number:
			// SQLite writes an infinity in JSON as 9.0e+999.
			y := b.Interface().(json.Number)
			f, _ := x.Float64()
			if g, _ := y.Float64(); x != y && !(math.IsInf(f, 0) && f == g) {
				return differ()
			}
			return nil
		case interface{ Cmp(decimal.Decimal) int }:
			if x.Cmp(b.Interface().(decimal.Decimal)) != 0 {
				return differ()
			}
			return nil
		}
	}
	switch {
	case a.Kind() == reflect.String && b.Kind() == reflect.String && a.String() == b.String():
		// Of a type each, as the labels each statement declares are.
		return nil
	case how.zeros && a.Kind() == reflect.String && b.Kind() == reflect.String && trimmed(a.String()) == trimmed(b.String()):
		return nil
	case a.Kind() == reflect.Float32 || a.Kind() == reflect.Float64:
		// A jsonb has no -0, which equals 0.
		if !b.CanFloat() || a.Float() != b.Float() && !(math.IsNaN(a.Float()) && math.IsNaN(b.Float())) && !(how.digits && strconv.FormatFloat(a.Float(), 'e', 15, 64) == strconv.FormatFloat(b.Float(), 'e', 15, 64)) {
			return differ()
		}
		return nil
	case a.Kind() == reflect.Slice && b.Kind() == reflect.Slice:
		if a.Len() != b.Len() || a.IsNil() != b.IsNil() {
			return differ()
		}
		for i := range a.Len() {
			if err := alike(a.Index(i), b.Index(i), how); err != nil {
				return err
			}
		}
		return nil
	case a.Kind() == reflect.Struct && b.Kind() == reflect.Struct && a.NumField() > 0 && a.Type().Field(0).IsExported():
		var raw error
		for i := range a.NumField() {
			of := b.FieldByName(a.Type().Field(i).Name)
			if !of.IsValid() {
				return differ()
			}
			if err := alike(a.Field(i), of, how); errors.Is(err, errJSON) {
				raw = err
			} else if err != nil {
				return fmt.Errorf("%s: %w", a.Type().Field(i).Name, err)
			}
		}
		return raw
	}
	if a.Type() != b.Type() || !reflect.DeepEqual(a.Interface(), b.Interface()) {
		return differ()
	}
	return nil
}

// rat is a finite numeric as a fraction.
func rat(n pgtype.Numeric) *big.Rat {
	r := new(big.Rat).SetInt(n.Int)
	scale := new(big.Rat).SetInt(new(big.Int).Exp(big.NewInt(10), big.NewInt(int64(max(n.Exp, -n.Exp))), nil))
	if n.Exp < 0 {
		return r.Quo(r, scale)
	}
	return r.Mul(r, scale)
}

var number = regexp.MustCompile(`\d+(\.\d+)?`)

// trimmed is text with the zeros its numbers end in after the point left out.
func trimmed(text string) string {
	return number.ReplaceAllStringFunc(text, func(n string) string {
		if strings.Contains(n, ".") {
			n = strings.TrimRight(strings.TrimRight(n, "0"), ".")
		}
		return n
	})
}
