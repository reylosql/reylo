package gen

import (
	"fmt"
	"sort"
	"strings"
)

// sqlBase is what every database/sql package declares: DBTX, and the readers of a statement's rows.
const sqlBase = `// DBTX is what this package's statements run on: *sql.DB, *sql.Tx and *sql.Conn all have these
// methods.
type DBTX interface {
	ExecContext(ctx context.Context, query string, args ...any) (sql.Result, error)
	QueryContext(ctx context.Context, query string, args ...any) (*sql.Rows, error)
}

// ErrTooManyRows is the error of a statement that returns one row, or none, and found more.
var ErrTooManyRows = errors.New("the statement returned more than one row")

// exactlyOne reads the row of a statement that returns exactly one: sql.ErrNoRows when there is none.
func exactlyOne[T any](rows *sql.Rows, scan func(*sql.Rows) (T, error)) (T, error) {
	r, err := atMostOne(rows, scan)
	if err != nil || r == nil {
		var zero T
		if err == nil {
			err = sql.ErrNoRows
		}
		return zero, err
	}
	return *r, nil
}

// atMostOne reads the row of a statement that returns at most one: nil when there is none.
func atMostOne[T any](rows *sql.Rows, scan func(*sql.Rows) (T, error)) (*T, error) {
	defer rows.Close()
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

// collect reads every row of a statement.
func collect[T any](rows *sql.Rows, scan func(*sql.Rows) (T, error)) ([]T, error) {
	defer rows.Close()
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

// each runs a statement and yields its rows as they arrive, then its error, if any.
func each[T any](ctx context.Context, db DBTX, query string, args []any, scan func(*sql.Rows) (T, error)) iter.Seq2[T, error] {
	return func(yield func(T, error) bool) {
		var zero T
		rows, err := db.QueryContext(ctx, query, args...)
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
		}
	}
}
`

// sqlHelper is a declaration reylo.go holds only where a statement of the package uses it, with
// the imports it needs and the other helpers it calls.
type sqlHelper struct {
	imports []string
	needs   []string
	src     string
}

var sqlHelpers = map[string]sqlHelper{
	"scanFunc": {src: `// scanFunc is a column's destination in rows.Scan that reads the driver's value itself.
type scanFunc func(src any) error

func (f scanFunc) Scan(src any) error { return f(src) }
`},
	"discard": {src: `// discard is the destination of a column with nothing to read.
type discard struct{}

func (discard) Scan(any) error { return nil }
`},
	"scanInto": {imports: []string{"database/sql", "fmt"}, needs: []string{"scanFunc"}, src: `// scanInto fills a field that holds no null through a reader of the driver's value.
func scanInto[T any](dst *T, read func(any) (T, error)) sql.Scanner {
	return scanFunc(func(src any) error {
		if src == nil {
			return fmt.Errorf("reylo: NULL read into %T, a column inferred never to be NULL", *dst)
		}
		v, err := read(src)
		if err != nil {
			return err
		}
		*dst = v
		return nil
	})
}
`},
	"scanIntoNull": {imports: []string{"database/sql"}, needs: []string{"scanFunc"}, src: `// scanIntoNull fills a pointer field, nil for a null, through a reader of the driver's value.
func scanIntoNull[T any](dst **T, read func(any) (T, error)) sql.Scanner {
	return scanFunc(func(src any) error {
		if src == nil {
			*dst = nil
			return nil
		}
		v, err := read(src)
		if err != nil {
			return err
		}
		*dst = &v
		return nil
	})
}
`},
	"scanOrNil": {imports: []string{"database/sql"}, needs: []string{"scanFunc"}, src: `// scanOrNil fills a field whose nil is the null, a slice or raw JSON, through a reader of the
// driver's value.
func scanOrNil[T any](dst *T, read func(any) (T, error)) sql.Scanner {
	return scanFunc(func(src any) error {
		if src == nil {
			var zero T
			*dst = zero
			return nil
		}
		v, err := read(src)
		if err != nil {
			return err
		}
		*dst = v
		return nil
	})
}
`},
	"text": {imports: []string{"fmt"}, src: `// text is the text a driver gives a value as.
func text(src any) (string, error) {
	switch v := src.(type) {
	case []byte:
		return string(v), nil
	case string:
		return v, nil
	}
	return "", fmt.Errorf("reylo: the driver gave %T where text was expected", src)
}
`},
	"parseTime": {imports: []string{"fmt", "time"}, needs: []string{"text"}, src: `// parseTime reads a date or a time: the driver's time.Time, or its text, which MySQL's driver gives
// unless its DSN sets parseTime. A time with no zone is read as UTC.
func parseTime(src any) (time.Time, error) {
	if t, ok := src.(time.Time); ok {
		return t, nil
	}
	s, err := text(src)
	if err != nil {
		return time.Time{}, err
	}
	for _, layout := range []string{time.RFC3339Nano, "2006-01-02 15:04:05.999999999Z07:00", "2006-01-02 15:04:05.999999999", "2006-01-02T15:04:05.999999999", "2006-01-02"} {
		if t, err := time.Parse(layout, s); err == nil {
			return t, nil
		}
	}
	return time.Time{}, fmt.Errorf("reylo: can't read %q as a time", s)
}
`},
	"parseDuration": {imports: []string{"fmt", "strconv", "strings", "time"}, needs: []string{"text"}, src: `// parseDuration reads MySQL's TIME, [-]H:MM:SS[.ffffff], which may pass 24 hours or be negative.
func parseDuration(src any) (time.Duration, error) {
	s, err := text(src)
	if err != nil {
		return 0, err
	}
	whole, frac, _ := strings.Cut(strings.TrimPrefix(s, "-"), ".")
	parts := strings.Split(whole, ":")
	if len(parts) != 3 {
		return 0, fmt.Errorf("reylo: can't read %q as a TIME", s)
	}
	var d time.Duration
	for i, unit := range []time.Duration{time.Hour, time.Minute, time.Second} {
		n, err := strconv.ParseInt(parts[i], 10, 64)
		if err != nil {
			return 0, fmt.Errorf("reylo: can't read %q as a TIME", s)
		}
		d += time.Duration(n) * unit
	}
	if frac != "" {
		n, err := strconv.ParseInt((frac + "000000000")[:9], 10, 64)
		if err != nil {
			return 0, fmt.Errorf("reylo: can't read %q as a TIME", s)
		}
		d += time.Duration(n)
	}
	if strings.HasPrefix(s, "-") {
		d = -d
	}
	return d, nil
}
`},
	"durationArg": {imports: []string{"fmt", "time"}, src: `// durationArg writes a duration as MySQL's TIME, [-]H:MM:SS.ffffff, or nil for a nil pointer.
func durationArg[T time.Duration | *time.Duration](v T) any {
	var d time.Duration
	switch v := any(v).(type) {
	case time.Duration:
		d = v
	case *time.Duration:
		if v == nil {
			return nil
		}
		d = *v
	}
	sign := ""
	if d < 0 {
		sign, d = "-", -d
	}
	return fmt.Sprintf("%s%d:%02d:%02d.%06d", sign, d/time.Hour, d/time.Minute%60, d/time.Second%60, d%time.Second/time.Microsecond)
}
`},
	"parseRaw": {imports: []string{"encoding/json"}, needs: []string{"text"}, src: `// parseRaw reads a JSON document as it is, in a copy of the driver's bytes.
func parseRaw(src any) (json.RawMessage, error) {
	s, err := text(src)
	return json.RawMessage(s), err
}
`},
	"rawArg": {imports: []string{"encoding/json"}, src: `// rawArg binds a JSON document as its text, or NULL for nil.
func rawArg(v json.RawMessage) any {
	if v == nil {
		return nil
	}
	return string(v)
}
`},
	"parseJSON": {imports: []string{"encoding/json"}, needs: []string{"text"}, src: `// parseJSON reads a JSON document into the type the statement's analysis gave it.
func parseJSON[T any](src any) (T, error) {
	var v T
	s, err := text(src)
	if err != nil {
		return v, err
	}
	err = json.Unmarshal([]byte(s), &v)
	return v, err
}
`},
	"jsonArg": {imports: []string{"database/sql/driver", "encoding/json", "reflect"}, src: `// jsonArg binds a value as JSON text, or NULL for a nil pointer, slice or map.
func jsonArg(v any) driver.Valuer { return jsonValue{v} }

type jsonValue struct{ v any }

func (j jsonValue) Value() (driver.Value, error) {
	if rv := reflect.ValueOf(j.v); !rv.IsValid() || (rv.Kind() == reflect.Pointer || rv.Kind() == reflect.Slice || rv.Kind() == reflect.Map) && rv.IsNil() {
		return nil, nil
	}
	b, err := json.Marshal(j.v)
	return string(b), err
}
`},
	"parseSet": {imports: []string{"strings"}, needs: []string{"text"}, src: `// parseSet reads MySQL's SET, its members joined by commas.
func parseSet[S ~[]E, E ~string](src any) (S, error) {
	s, err := text(src)
	if err != nil || s == "" {
		return S{}, err
	}
	var out S
	for _, m := range strings.Split(s, ",") {
		out = append(out, E(m))
	}
	return out, nil
}
`},
	"setArg": {imports: []string{"strings"}, src: `// setArg binds MySQL's SET as its members joined by commas, or NULL for nil.
func setArg[S ~[]E, E ~string](v S) any {
	if v == nil {
		return nil
	}
	parts := make([]string, len(v))
	for i, m := range v {
		parts[i] = string(m)
	}
	return strings.Join(parts, ",")
}
`},
	"parseUUID": {imports: []string{"fmt", "github.com/google/uuid"}, src: `// parseUUID reads a UUID: SQL Server's driver gives a uniqueidentifier's 16 bytes in SQL Server's
// order, its first three groups little-endian.
func parseUUID(src any) (uuid.UUID, error) {
	switch v := src.(type) {
	case []byte:
		if len(v) == 16 {
			var u uuid.UUID
			copy(u[:], v)
			u[0], u[1], u[2], u[3] = u[3], u[2], u[1], u[0]
			u[4], u[5] = u[5], u[4]
			u[6], u[7] = u[7], u[6]
			return u, nil
		}
		return uuid.ParseBytes(v)
	case string:
		return uuid.Parse(v)
	}
	return uuid.UUID{}, fmt.Errorf("reylo: the driver gave %T where a UUID was expected", src)
}
`},
}

// emitSQLPackage writes reylo.go for database/sql: DBTX, the row readers, and the helpers the
// package's statements use.
func emitSQLPackage(p *pkg) ([]byte, error) {
	used := map[string]bool{}
	var add func(string)
	add = func(name string) {
		if used[name] {
			return
		}
		used[name] = true
		for _, n := range sqlHelpers[name].needs {
			add(n)
		}
	}
	for name := range p.uses {
		if _, ok := sqlHelpers[name]; !ok {
			return nil, fmt.Errorf("reylo.go has no helper %s", name)
		}
		add(name)
	}
	names := make([]string, 0, len(used))
	imports := map[string]bool{"context": true, "database/sql": true, "errors": true, "iter": true}
	for name := range used {
		names = append(names, name)
		for _, imp := range sqlHelpers[name].imports {
			imports[imp] = true
		}
	}
	sort.Strings(names)
	var b strings.Builder
	fmt.Fprintf(&b, "%s %s. DO NOT EDIT.\n\npackage %s\n\nimport (\n", header, p.target, p.name)
	for _, imp := range sortedImports(imports) {
		fmt.Fprintf(&b, "\t%q\n", imp)
	}
	b.WriteString(")\n\n" + sqlBase)
	for _, name := range names {
		b.WriteString("\n" + sqlHelpers[name].src)
	}
	return gofmt("reylo.go", b.String())
}
