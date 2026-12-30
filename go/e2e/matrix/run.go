package matrix

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"maps"
	"math/big"
	"os"
	"path/filepath"
	"reflect"
	"regexp"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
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
			check := func() error { return d.document(ctx, conn, c, p, id, v) }
			if p.Want == "" {
				check = func() error { return nulls(row) }
			}
			if err := check(); err != nil {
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
		if v.Kind() == reflect.String && d.Name == "postgres" && c.Kind == "" {
			// What a write can hide: Postgres reads an xid8 of -1 as its largest.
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
		// A time of day's text, to the millisecond.
		past = v + "4"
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
			case v.Kind() == reflect.Struct && null(v.Type()) || v.Type().PkgPath() == "net":
				found = true
			case v.Kind() == reflect.Slice && (d.Name != "clickhouse" && v.Type().Elem().Kind() == reflect.Slice || v.Type().Elem().Kind() == reflect.Struct && null(v.Type().Elem())):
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
		return (v.Kind() == reflect.Pointer || v.Kind() == reflect.Slice || v.Kind() == reflect.Map) && v.IsNil()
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

// document says how the JSON encoding/json writes for a document read differs from the database's: as it reads
// both back itself on Postgres, and value by value elsewhere.
func (d *Dialect) document(ctx context.Context, conn Conn, c Case, p Place, id int, v reflect.Value) error {
	b, err := json.Marshal(v.Interface())
	if err != nil {
		return err
	}
	from := fmt.Sprintf("from in_%s where id = %d", c.Name, id)
	if d.Name == "postgres" {
		read := func(doc string) string { return fmt.Sprintf("jsonb_populate_record(null::r_%s, %s)", c.Name, doc) }
		own := "(" + p.Want + ")::jsonb"
		if same, err := conn.Text(ctx, "select ($1::text::jsonb = "+own+")::text "+from, string(b)); err == nil && *same == "true" {
			return nil
		}
		want, err := conn.Text(ctx, "select "+read(own)+"::text "+from)
		if err != nil {
			return err
		}
		got, err := conn.Text(ctx, "select "+read("$1::text::jsonb")+"::text "+from, string(b))
		if err != nil {
			return err
		}
		if *got != *want && !(c.Kind == "decimal" && trimmed(*got) == trimmed(*want)) {
			return fmt.Errorf("the document %s is %s, not %s", b, *got, *want)
		}
		return nil
	}
	own, err := conn.Text(ctx, "select "+p.Want+" "+from)
	if err != nil || own == nil {
		return fmt.Errorf("no document: %v", err)
	}
	got, want := decoded(string(b)), decoded(*own)
	if !same(got, want) {
		return fmt.Errorf("the document %s is not %s", b, *own)
	}
	return nil
}

func decoded(text string) (v any) {
	dec := json.NewDecoder(strings.NewReader(text))
	dec.UseNumber()
	if err := dec.Decode(&v); err != nil {
		return err
	}
	return v
}

func same(a, b any) bool {
	switch a := a.(type) {
	case map[string]any:
		b, ok := b.(map[string]any)
		return ok && maps.EqualFunc(a, b, same)
	case []any:
		b, ok := b.([]any)
		return ok && slices.EqualFunc(a, b, same)
	case json.Number, string:
		// A decimal.Decimal writes itself as text.
		x, xok := new(big.Rat).SetString(fmt.Sprint(a))
		y, yok := new(big.Rat).SetString(fmt.Sprint(b))
		if xok && yok {
			return x.Cmp(y) == 0
		}
		if x, y := fmt.Sprint(a), fmt.Sprint(b); uuids.MatchString(x) {
			return strings.EqualFold(x, y)
		}
	}
	return reflect.DeepEqual(a, b)
}

var uuids = regexp.MustCompile(`^(?i)[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$`)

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
