package gen

import (
	"fmt"
	"sort"
	"strconv"
)

// helper is a declaration reylo.go holds only where a statement of the package uses it, with the
// imports it needs and the other helpers it calls.
type helper struct {
	imports []string
	needs   []string
	src     string
}

// helpers are reylo.go's readers of a driver's values and writers of a parameter's, for both targets.
var helpers = map[string]helper{
	"reyloScanFunc": {src: `// reyloScanFunc is a column's destination in a row's Scan that reads the driver's value itself.
type reyloScanFunc func(src any) error

func (f reyloScanFunc) Scan(src any) error { return f(src) }
`},
	"reyloScanFields": {imports: []string{"github.com/jackc/pgx/v5"}, needs: []string{"reyloByName"}, src: `// reyloScanFields fills targets from the row's columns of those names.
func reyloScanFields(row pgx.CollectableRow, names []string, targets ...any) error {
	fields := row.FieldDescriptions()
	columns := make([]string, len(fields))
	for i, f := range fields {
		columns[i] = f.Name
	}
	targets, err := reyloByName(columns, names, targets, nil)
	if err != nil {
		return err
	}
	return row.Scan(targets...)
}
`},
	"reyloScanNamed": {imports: []string{"database/sql"}, needs: []string{"reyloByName", "reyloDiscard"}, src: `// reyloScanNamed fills targets from the row's columns of those names.
func reyloScanNamed(rows *sql.Rows, names []string, targets ...any) error {
	columns, err := rows.Columns()
	if err != nil {
		return err
	}
	if targets, err = reyloByName(columns, names, targets, reyloDiscard{}); err != nil {
		return err
	}
	return rows.Scan(targets...)
}
`},
	"reyloByName": {imports: []string{"fmt", "slices"}, src: `// reyloByName puts each name's target where its column is, and skip where a column is none of theirs. A
// statement that selects * returns its table's columns in the table's order, which can be another on
// another database, beside any added since this code was generated.
func reyloByName(columns, names []string, targets []any, skip any) ([]any, error) {
	placed, found := make([]any, len(columns)), make([]bool, len(names))
	for i, column := range columns {
		j := i
		if j >= len(names) || names[j] != column {
			j = slices.Index(names, column)
		}
		if j < 0 {
			placed[i] = skip
			continue
		}
		if found[j] {
			return nil, fmt.Errorf("reylo: two columns are named %q: alias one", column)
		}
		placed[i], found[j] = targets[j], true
	}
	if j := slices.Index(found, false); j >= 0 {
		return nil, fmt.Errorf("reylo: no column is named %q: run reylo generate again on this database's schema", names[j])
	}
	return placed, nil
}
`},
	"reyloDiscard": {src: `// reyloDiscard is the destination of a column with nothing to read.
type reyloDiscard struct{}

func (reyloDiscard) Scan(any) error { return nil }
`},
	"reyloScanInto": {imports: []string{"database/sql", "fmt"}, needs: []string{"reyloScanFunc"}, src: `// reyloScanInto fills a field that holds no null through a reader of the driver's value.
func reyloScanInto[T any](dst *T, read func(any) (T, error)) sql.Scanner {
	return reyloScanFunc(func(src any) error {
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
	"reyloScanIntoNull": {imports: []string{"database/sql"}, needs: []string{"reyloScanFunc"}, src: `// reyloScanIntoNull fills a pointer field, nil for a null, through a reader of the driver's value.
func reyloScanIntoNull[T any](dst **T, read func(any) (T, error)) sql.Scanner {
	return reyloScanFunc(func(src any) error {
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
	"reyloScanOrNil": {imports: []string{"database/sql"}, needs: []string{"reyloScanFunc"}, src: `// reyloScanOrNil fills a field whose nil is the null, a slice or raw JSON, through a reader of the
// driver's value.
func reyloScanOrNil[T any](dst *T, read func(any) (T, error)) sql.Scanner {
	return reyloScanFunc(func(src any) error {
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
	"reyloSQLiteTime": {imports: []string{"fmt", "strings", "time"}, src: `// reyloSQLiteTime reads a column declared a date or a time: the time.Time the driver makes of its text,
// or the text, as of a max(), in UTC where it has no offset. SQLite holds the column to neither. A number is an error,
// since it may count seconds, milliseconds or days, and so is the zero time, which mattn/go-sqlite3
// also gives for text it can't read.
func reyloSQLiteTime(src any) (time.Time, error) {
	switch v := src.(type) {
	case time.Time:
		if v.IsZero() {
			return v, fmt.Errorf("reylo: the driver gave the zero time, which may be text it can't read as a date: cast the column to blob in the statement to see it")
		}
		return v, nil
	case string:
		for _, layout := range []string{time.RFC3339Nano, "2006-01-02 15:04:05.999999999Z07:00", "2006-01-02 15:04:05.999999999", "2006-01-02T15:04:05.999999999", "2006-01-02", "2006-01-02 15:04", "2006-01-02T15:04"} {
			if t, err := time.Parse(layout, v); err == nil {
				return t, nil
			}
		}
		// How modernc.org/sqlite writes a time.Time: its String, whose zone is its offset again where it
		// has no name, and which ends in the monotonic clock's reading where it has one.
		if s, clock, _ := strings.Cut(v, " m="); strings.Trim(clock, "+-.0123456789") == "" {
			for _, layout := range []string{"2006-01-02 15:04:05.999999999 -0700 MST", "2006-01-02 15:04:05.999999999 -0700 -0700"} {
				if t, err := time.Parse(layout, s); err == nil {
					return t, nil
				}
			}
		}
		return time.Time{}, fmt.Errorf("reylo: can't read %q as a date", v)
	}
	return time.Time{}, fmt.Errorf("reylo: a column declared a date holds %v, a %T: cast it in the statement to what it holds", src, src)
}
`},
	"reyloSQLiteCivilDate": {imports: []string{civilPath, "fmt"}, needs: []string{"reyloSQLiteTime"}, src: `// reyloSQLiteCivilDate reads a column declared a date. A time at another offset than UTC's is a date where
// it is midnight there: at any other hour the driver may have moved it, as under mattn/go-sqlite3's _loc.
func reyloSQLiteCivilDate(src any) (civil.Date, error) {
	t, err := reyloSQLiteTime(src)
	if _, offset := t.Zone(); err == nil && offset != 0 && civil.TimeOf(t) != (civil.Time{}) {
		err = fmt.Errorf("reylo: %v is at an offset from UTC, which a civil.Date can't hold", t)
	}
	if err != nil {
		return civil.Date{}, err
	}
	return civil.DateOf(t), nil
}
`},
	"reyloSQLiteCivilDateTime": {imports: []string{civilPath, "fmt"}, needs: []string{"reyloSQLiteTime"}, src: `// reyloSQLiteCivilDateTime reads a column declared a date and a time with no zone.
func reyloSQLiteCivilDateTime(src any) (civil.DateTime, error) {
	t, err := reyloSQLiteTime(src)
	if _, offset := t.Zone(); err == nil && offset != 0 {
		err = fmt.Errorf("reylo: %v is at an offset from UTC, which a civil.DateTime can't hold", t)
	}
	if err != nil {
		return civil.DateTime{}, err
	}
	return civil.DateTimeOf(t), nil
}
`},
	"reyloSQLiteStored": {imports: []string{"fmt"}, src: `// reyloSQLiteStored reads a column declared an integer or a real, which can hold text or bytes too.
// database/sql would parse those by Go's own rules, 0x1p+4 as 16.
func reyloSQLiteStored[T int64 | float64](src any) (T, error) {
	v, ok := src.(T)
	if !ok {
		return v, fmt.Errorf("reylo: the column holds %v, a %T where %T was expected", src, src, v)
	}
	return v, nil
}
`},
	"reyloSQLiteBool": {imports: []string{"fmt"}, src: `// reyloSQLiteBool reads a column declared BOOLEAN, which SQLite stores as an integer: any but 0 is true,
// though mattn/go-sqlite3 up to v1.14.55 gives false for one below it.
func reyloSQLiteBool(src any) (bool, error) {
	switch v := src.(type) {
	case bool:
		return v, nil
	case int64:
		return v != 0, nil
	}
	return false, fmt.Errorf("reylo: the driver gave %T where a BOOLEAN was expected", src)
}
`},
	"reyloSQLiteUUID": {imports: []string{"fmt", "github.com/google/uuid"}, needs: []string{"reyloText"}, src: `// reyloSQLiteUUID reads a column declared UUID, which holds its text or its 16 bytes.
func reyloSQLiteUUID(src any) (uuid.UUID, error) {
	if b, ok := src.([]byte); ok && len(b) == 16 {
		return uuid.UUID(b), nil
	}
	s, err := reyloText(src)
	if err == nil && len(s) == 38 && (s[0] != '{' || s[37] != '}') {
		// uuid.Parse takes any two characters for the braces.
		err = fmt.Errorf("reylo: %q is no UUID", s)
	}
	var u uuid.UUID
	if err == nil {
		err = u.UnmarshalText([]byte(s))
	}
	return u, err
}
`},
	"reyloSQLiteBlob": {imports: []string{"fmt"}, src: `// reyloSQLiteBlob copies the driver's bytes. A zero-length BLOB can come as a nil
// []byte, distinct from the untyped nil of SQL NULL.
func reyloSQLiteBlob(src any) ([]byte, error) {
	b, ok := src.([]byte)
	if !ok {
		return nil, fmt.Errorf("reylo: the driver gave %T where a BLOB was expected", src)
	}
	return append([]byte{}, b...), nil
}
`},
	"reyloText": {imports: []string{"fmt"}, src: `// reyloText is the text a driver gives a value as.
func reyloText(src any) (string, error) {
	switch v := src.(type) {
	case []byte:
		return string(v), nil
	case string:
		return v, nil
	}
	return "", fmt.Errorf("reylo: the driver gave %T where text was expected", src)
}
`},
	"reyloParseTime": {imports: []string{"fmt", "time"}, needs: []string{"reyloText"}, src: `// reyloParseTime reads an instant: the driver's time.Time, or its text, which MySQL's driver gives unless
// its DSN sets parseTime. Text with no offset is read as UTC.
func reyloParseTime(src any) (time.Time, error) {
	if t, ok := src.(time.Time); ok {
		return t, nil
	}
	s, err := reyloText(src)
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
	"reyloParseWallClock": {imports: []string{"time"}, needs: []string{"reyloParseTime"}, src: `// reyloParseWallClock reads a date or a time with no zone as its wall clock in UTC, whatever zone the
// driver gives it in.
func reyloParseWallClock(src any) (time.Time, error) {
	t, err := reyloParseTime(src)
	if err != nil {
		return t, err
	}
	return time.Date(t.Year(), t.Month(), t.Day(), t.Hour(), t.Minute(), t.Second(), t.Nanosecond(), time.UTC), nil
}
`},
	"reyloWallClockArg": {imports: []string{"time"}, src: `// reyloWallClockArg binds a date or a time with no zone as the value's own wall clock, written as UTC so
// that no driver moves it to another zone first, or nil for a nil pointer.
func reyloWallClockArg[T time.Time | *time.Time](v T) any {
	var t time.Time
	switch v := any(v).(type) {
	case time.Time:
		t = v
	case *time.Time:
		if v == nil {
			return nil
		}
		t = *v
	}
	return time.Date(t.Year(), t.Month(), t.Day(), t.Hour(), t.Minute(), t.Second(), t.Nanosecond(), time.UTC)
}
`},
	"reyloParseClock": {imports: []string{"time"}, needs: []string{"reyloText"}, src: `// reyloParseClock reads a time of day as its text: go-mssqldb gives it as a time.Time.
func reyloParseClock(src any) (string, error) {
	if t, ok := src.(time.Time); ok {
		return t.Format("15:04:05.9999999"), nil
	}
	return reyloText(src)
}
`},
	"reyloParseCivilTime": {imports: []string{civilPath}, needs: []string{"reyloParseClock"}, src: `// reyloParseCivilTime reads a time of day.
func reyloParseCivilTime(src any) (civil.Time, error) {
	s, err := reyloParseClock(src)
	if err != nil {
		return civil.Time{}, err
	}
	return civil.ParseTime(s)
}
`},
	"reyloParseCivilDateTime": {imports: []string{civilPath}, needs: []string{"reyloParseWallClock"}, src: `// reyloParseCivilDateTime reads a date and a time with no zone: MySQL's driver gives its text, or a
// time.Time where its DSN sets parseTime.
func reyloParseCivilDateTime(src any) (civil.DateTime, error) {
	t, err := reyloParseWallClock(src)
	return civil.DateTimeOf(t), err
}
`},
	"reyloCivilArg": {imports: []string{civilPath, "database/sql/driver", "fmt", "time"}, src: `// reyloCivilArg binds a date or a time with no zone as its wall clock in UTC, as go-mssqldb takes it, or
// nil for a nil pointer. One that no calendar holds, as the zero date, or that SQL Server doesn't, past
// 9999, is an error: In and the driver would move it to another.
func reyloCivilArg[T civil.Date | civil.Time | civil.DateTime](v *T) any {
	if v == nil {
		return nil
	}
	at := civil.DateTime{Date: civil.Date{Year: 1, Month: 1, Day: 1}}
	switch v := any(*v).(type) {
	case civil.Date:
		at.Date = v
	case civil.Time:
		at.Time = v
	case civil.DateTime:
		at = v
	}
	if !at.IsValid() || at.Date.Year < 1 || at.Date.Year > 9999 {
		return reyloRefused{fmt.Errorf("reylo: %v is no %T", *v, *v)}
	}
	return at.In(time.UTC)
}

// reyloRefused is a parameter the statement isn't run with.
type reyloRefused struct{ err error }

func (r reyloRefused) Value() (driver.Value, error) { return nil, r.err }
`},
	"reyloDecimalText": {imports: []string{"github.com/shopspring/decimal"}, src: `// reyloDecimalText is a decimal's exact text, or nil for a nil pointer.
func reyloDecimalText(v *decimal.Decimal) *string {
	if v == nil {
		return nil
	}
	s := v.String()
	return &s
}
`},
	"reyloParseMySQLTime": {imports: []string{"fmt", "strconv", "strings", "time"}, needs: []string{"reyloText"}, src: `// reyloParseMySQLTime reads MySQL's TIME, [-]H:MM:SS[.ffffff], which may pass 24 hours or be negative.
func reyloParseMySQLTime(src any) (time.Duration, error) {
	s, err := reyloText(src)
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
	"reyloMySQLTimeArg": {imports: []string{"fmt", "time"}, src: `// reyloMySQLTimeArg writes a duration as MySQL's TIME, [-]H:MM:SS.ffffff, rounded to the microsecond as
// MySQL rounds, or nil for a nil pointer.
func reyloMySQLTimeArg[T time.Duration | *time.Duration](v T) any {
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
	d = d.Truncate(time.Microsecond)
	return fmt.Sprintf("%s%d:%02d:%02d.%06d", sign, d/time.Hour, d/time.Minute%60, d/time.Second%60, d%time.Second/time.Microsecond)
}
`},
	"reyloParseRaw": {imports: []string{"encoding/json"}, needs: []string{"reyloText"}, src: `// reyloParseRaw reads a JSON document as it is, in a copy of the driver's bytes.
func reyloParseRaw(src any) (json.RawMessage, error) {
	s, err := reyloText(src)
	return json.RawMessage(s), err
}
`},
	"reyloRawArg": {imports: []string{"encoding/json"}, src: `// reyloRawArg binds a JSON document that takes no SQL NULL as its text: JSON's null for nil.
func reyloRawArg(v json.RawMessage) any {
	if v == nil {
		return "null"
	}
	return string(v)
}
`},
	"reyloRawOrNull": {imports: []string{"encoding/json"}, src: `// reyloRawOrNull binds a JSON document as its text, or SQL NULL for nil.
func reyloRawOrNull(v json.RawMessage) any {
	if v == nil {
		return nil
	}
	return string(v)
}
`},
	"reyloParseJSON": {imports: []string{"encoding/json"}, needs: []string{"reyloText"}, src: `// reyloParseJSON reads a JSON document into the type the statement's analysis gave it.
func reyloParseJSON[T any](src any) (T, error) {
	var v T
	s, err := reyloText(src)
	if err != nil {
		return v, err
	}
	err = json.Unmarshal([]byte(s), &v)
	return v, err
}
`},
	"reyloJSONArg": {imports: []string{"encoding/json"}, needs: []string{"reyloUnwritten", "reyloReplaced"}, src: `// reyloJSONArg binds a value as its JSON text, nil as JSON's null.
func reyloJSONArg(v any) any {
	b, err := json.Marshal(v)
	if err == nil {
		err = reyloReplaced(b, v)
	}
	if err != nil {
		return reyloUnwritten{err}
	}
	return string(b)
}
`},
	"reyloReplaced": {imports: []string{"bytes", "errors", "reflect", "unicode/utf8"}, src: `// reyloReplaced says whether the JSON of v has another text than v: encoding/json writes U+FFFD in place of
// each byte that isn't UTF-8.
func reyloReplaced(b []byte, v any) error {
	if !bytes.Contains(b, []byte("\ufffd")) && !bytes.Contains(b, []byte("\\ufffd")) || !reyloInvalid(reflect.ValueOf(v)) {
		return nil
	}
	return errors.New("text that isn't valid UTF-8")
}

func reyloInvalid(v reflect.Value) bool {
	switch v.Kind() {
	case reflect.String:
		return !utf8.ValidString(v.String())
	case reflect.Pointer, reflect.Interface:
		return !v.IsNil() && reyloInvalid(v.Elem())
	case reflect.Struct:
		for i := range v.NumField() {
			if reyloInvalid(v.Field(i)) {
				return true
			}
		}
	case reflect.Slice:
		for i := range v.Len() {
			if reyloInvalid(v.Index(i)) {
				return true
			}
		}
	case reflect.Map:
		for _, key := range v.MapKeys() {
			if reyloInvalid(key) || reyloInvalid(v.MapIndex(key)) {
				return true
			}
		}
	}
	return false
}
`},
	"reyloIsNil": {imports: []string{"reflect"}, src: `// reyloIsNil says whether v is a nil pointer, slice or map, or nothing at all.
func reyloIsNil(v any) bool {
	rv := reflect.ValueOf(v)
	return !rv.IsValid() || (rv.Kind() == reflect.Pointer || rv.Kind() == reflect.Slice || rv.Kind() == reflect.Map) && rv.IsNil()
}
`},
	"reyloJSONOrNull": {needs: []string{"reyloJSONArg", "reyloIsNil"}, src: `// reyloJSONOrNull binds a value as its JSON text, or SQL NULL for a nil pointer, slice or map: an
// untyped nil, which every driver binds as NULL.
func reyloJSONOrNull(v any) any {
	if reyloIsNil(v) {
		return nil
	}
	return reyloJSONArg(v)
}
`},
	"reyloUnwritten": {imports: []string{"database/sql/driver"}, src: `// reyloUnwritten is a parameter that couldn't be written, or a member of one, which fails the statement.
type reyloUnwritten struct{ err error }

func (u reyloUnwritten) Value() (driver.Value, error) { return nil, u.err }
`},
	"reyloDocument": {imports: []string{"bytes", "encoding/json", "errors", "fmt"}, needs: []string{"reyloUnwritten", "reyloReplaced", "reyloIsNil"}, src: `// reyloMember is a member of a row, or a field of a composite in one, its value as JSON writes it.
type reyloMember struct {
	name   string
	value  any
	null   bool // whether it may be null
	absent bool // whether the row leaves it out, for its column's default
}

// reyloObject is a composite in a row, and reyloObjects an array of them. A statement reads one from JSON by
// its fields' names, whatever order the database has them in.
type (
	reyloObject  []reyloMember
	reyloObjects []any
)

// reyloDocument is a ::row(…) or ::rows(…) parameter, which the statement reads from JSON.
type reyloDocument struct {
	bytes.Buffer
	enc  *json.Encoder
	keys map[string]string // each name as JSON has it
}

func reyloNewDocument() *reyloDocument {
	d := &reyloDocument{keys: map[string]string{}}
	d.enc = json.NewEncoder(d)
	d.enc.SetEscapeHTML(false)
	return d
}

func reyloRowsArg[T interface{ reyloMembers() []reyloMember }](parameter string, rows []T, nullable bool) any {
	if nullable && rows == nil {
		return nil
	}
	d := reyloNewDocument()
	d.WriteByte('[')
	for i, row := range rows {
		if i > 0 {
			d.WriteByte(',')
		}
		if err := d.object(row.reyloMembers()); err != nil {
			return reyloUnwritten{fmt.Errorf("%s: row %d: %w", parameter, i+1, err)}
		}
	}
	d.WriteByte(']')
	return d.String()
}

func reyloRowArg[T interface{ reyloMembers() []reyloMember }](parameter string, row *T) any {
	if row == nil {
		return nil
	}
	d := reyloNewDocument()
	if err := d.object((*row).reyloMembers()); err != nil {
		return reyloUnwritten{fmt.Errorf("%s: %w", parameter, err)}
	}
	return d.String()
}

// object writes members as one object. A null where a member takes none is an error: the statement would pass
// over the whole row.
func (d *reyloDocument) object(members []reyloMember) error {
	d.WriteByte('{')
	first := true
	for _, m := range members {
		if m.absent {
			continue
		}
		if !first {
			d.WriteByte(',')
		}
		first = false
		key, ok := d.keys[m.name]
		if !ok {
			b, err := json.Marshal(m.name)
			if err != nil {
				return err
			}
			key = string(b) + ":"
			d.keys[m.name] = key
		}
		d.WriteString(key)
		start := d.Len()
		err := d.value(m.value)
		if err == nil && string(bytes.TrimSpace(d.Bytes()[start:])) == "null" {
			if !m.null {
				err = errors.New("null, which it takes none of")
			} else if !reyloIsNil(m.value) {
				err = errors.New("a JSON null, which the database reads as NULL here: give nil for NULL")
			}
		}
		if err != nil {
			return fmt.Errorf("member %s: %w", m.name, err)
		}
	}
	d.WriteByte('}')
	return nil
}

func (d *reyloDocument) value(v any) error {
	start := d.Len()
	switch v := v.(type) {
	case reyloUnwritten:
		return v.err
	case reyloObject:
		return d.object(v)
	case reyloObjects:
		d.WriteByte('[')
		for i, element := range v {
			if i > 0 {
				d.WriteByte(',')
			}
			if err := d.value(element); err != nil {
				return fmt.Errorf("element %d: %w", i+1, err)
			}
		}
		d.WriteByte(']')
		return nil
	}
	if err := d.enc.Encode(v); err != nil {
		return err
	}
	return reyloReplaced(d.Bytes()[start:], v)
}
`},
	"reyloObjectOf": {needs: []string{"reyloDocument"}, src: `// reyloObjectOf is a composite as a row's JSON has it.
func reyloObjectOf[T interface{ reyloMembers() []reyloMember }](v T) any {
	return reyloObject(v.reyloMembers())
}
`},
	"reyloObjectOrNull": {src: `// reyloObjectOrNull is what a pointer holds as a row's JSON has it, or nil for a nil one.
func reyloObjectOrNull[T any](of func(T) any) func(*T) any {
	return func(v *T) any {
		if v == nil {
			return nil
		}
		return of(*v)
	}
}
`},
	"reyloObjectsOf": {needs: []string{"reyloDocument"}, src: `// reyloObjectsOf is an array of composites as a row's JSON has it, or nil for a nil slice.
func reyloObjectsOf[T any](of func(T) any) func([]T) any {
	return func(list []T) any {
		if list == nil {
			return nil
		}
		objects := make(reyloObjects, len(list))
		for i, v := range list {
			objects[i] = of(v)
		}
		return objects
	}
}
`},
	"reyloHex": {imports: []string{"encoding/hex"}, src: `// reyloHex is a member's bytes in hexadecimal, which the statement decodes, or nil for a null.
func reyloHex[T []byte | *[]byte](v T) any {
	switch v := any(v).(type) {
	case []byte:
		if v != nil {
			return hex.EncodeToString(v)
		}
	case *[]byte:
		if v != nil {
			return hex.EncodeToString(*v)
		}
	}
	return nil
}
`},
	"reyloLabel": {imports: []string{"fmt"}, needs: []string{"reyloUnwritten"}, src: `// reyloLabel is an ENUM's label. MySQL reads a number that is no label as the label at its place, so one the
// ENUM doesn't have is an error.
func reyloLabel[E interface {
	~string
	known() bool
}](label E) any {
	if !label.known() {
		return reyloUnwritten{fmt.Errorf("the ENUM has no label %q", label)}
	}
	return string(label)
}
`},
	"reyloLabelOrNull": {needs: []string{"reyloLabel"}, src: `// reyloLabelOrNull is an ENUM's label, or nil for a nil pointer.
func reyloLabelOrNull[E interface {
	~string
	known() bool
}](label *E) any {
	if label == nil {
		return nil
	}
	return reyloLabel(*label)
}
`},
	"reyloLabels": {imports: []string{"fmt", "strings"}, needs: []string{"reyloUnwritten"}, src: `// reyloLabels is a SET's labels, joined by commas, or nil for a null. MySQL reads a number as the labels its
// bits pick, so one the SET doesn't have is an error.
func reyloLabels[E interface {
	~string
	known() bool
}](labels []E) any {
	if labels == nil {
		return nil
	}
	parts := make([]string, len(labels))
	for i, label := range labels {
		if !label.known() {
			return reyloUnwritten{fmt.Errorf("the SET has no label %q", label)}
		}
		parts[i] = string(label)
	}
	return strings.Join(parts, ",")
}
`},
	"reyloSQLiteReal": {imports: []string{"encoding/json", "errors", "math"}, needs: []string{"reyloUnwritten"}, src: `// reyloSQLiteReal is a member's REAL as JSON has it: SQLite reads a number past float64's range as an
// infinity, and has no NaN.
func reyloSQLiteReal(v *float64) any {
	switch {
	case v == nil:
		return nil
	case math.IsInf(*v, 1):
		return json.RawMessage("9e999")
	case math.IsInf(*v, -1):
		return json.RawMessage("-9e999")
	case math.IsNaN(*v):
		return reyloUnwritten{errors.New("SQLite holds no NaN")}
	}
	return *v
}
`},
	"reyloFill": {src: `// reyloFill is a pointer to a list, an empty one where it points to nil, which is no null.
func reyloFill[S ~[]E, E any](s *S) *S {
	if s != nil && *s == nil {
		return &S{}
	}
	return s
}
`},
	"reyloDayText": {imports: []string{"time"}, src: `// reyloDayText binds a date as the text of the value's own day, or nil for a nil pointer.
func reyloDayText[T time.Time | *time.Time](v T) any {
	switch v := any(v).(type) {
	case time.Time:
		return v.Format(time.DateOnly)
	case *time.Time:
		if v != nil {
			return v.Format(time.DateOnly)
		}
	}
	return nil
}
`},
	"reyloMicros": {imports: []string{"time"}, src: `// reyloMicros cuts a time to the microsecond, the finest MySQL holds, which rounds a finer one:
// 23:59:59.999999999 up to the next day. The driver writes it in the zone its DSN names, UTC by default.
func reyloMicros[T time.Time | *time.Time](v T) any {
	switch v := any(v).(type) {
	case time.Time:
		return v.Truncate(time.Microsecond)
	case *time.Time:
		if v != nil {
			return v.Truncate(time.Microsecond)
		}
	}
	return nil
}
`},
	"reyloDay": {imports: []string{"time"}, src: `// reyloDay is the day of a date the driver gives, at midnight in UTC. The driver may give it at midnight in
// another zone, or an hour to either side of it where daylight saving skips that midnight.
func reyloDay(t time.Time) time.Time {
	return time.Date(t.Year(), t.Month(), t.Day(), t.Hour()+12, 0, 0, 0, time.UTC).Truncate(24 * time.Hour)
}
`},
	"reyloParseDate": {imports: []string{"time"}, needs: []string{"reyloParseTime", "reyloDay"}, src: `// reyloParseDate reads a date, at midnight in UTC.
func reyloParseDate(src any) (time.Time, error) {
	t, err := reyloParseTime(src)
	return reyloDay(t), err
}
`},
	"reyloParseCivilDate": {imports: []string{civilPath}, needs: []string{"reyloParseDate"}, src: `// reyloParseCivilDate reads a date.
func reyloParseCivilDate(src any) (civil.Date, error) {
	t, err := reyloParseDate(src)
	return civil.DateOf(t), err
}
`},
	"JSONBytes": {imports: []string{"encoding/hex", "encoding/json", "fmt", "strings"}, src: `// JSONBytes is a bytea inside a JSON document Postgres builds or reads: its text in the
// session's bytea_output, \x and its hex by default, or octal escapes, which Postgres reads back.
type JSONBytes []byte

func (b *JSONBytes) UnmarshalJSON(data []byte) error {
	var s string
	if err := json.Unmarshal(data, &s); err != nil {
		return err
	}
	if strings.HasPrefix(s, "\\x") {
		v, err := hex.DecodeString(s[2:])
		*b = v
		return err
	}
	// bytea_output = escape: a backslash doubled, any other byte that is no printable ASCII as
	// three octal digits, and the rest as they are.
	v := make([]byte, 0, len(s))
	for i := 0; i < len(s); i++ {
		switch {
		case s[i] != '\\':
			v = append(v, s[i])
		case i+1 < len(s) && s[i+1] == '\\':
			v = append(v, '\\')
			i++
		case i+3 < len(s) && s[i+1] >= '0' && s[i+1] <= '3' && s[i+2] >= '0' && s[i+2] <= '7' && s[i+3] >= '0' && s[i+3] <= '7':
			v = append(v, (s[i+1]-'0')<<6|(s[i+2]-'0')<<3|(s[i+3]-'0'))
			i += 3
		default:
			return fmt.Errorf("reylo: %q is no bytea's text", s)
		}
	}
	*b = v
	return nil
}

func (b JSONBytes) MarshalJSON() ([]byte, error) {
	return json.Marshal("\\x" + hex.EncodeToString(b))
}
`},
	"reyloReadObject": {imports: []string{"encoding/json", "fmt"}, src: `// reyloReadObject reads each key of a JSON object into the field it names, and any other into rest.
func reyloReadObject[V any](b []byte, rest *map[string]V, fields map[string]any) error {
	var object map[string]json.RawMessage
	if err := json.Unmarshal(b, &object); err != nil {
		return err
	}
	others := map[string]V{}
	for key, value := range object {
		var other V
		field, named := fields[key]
		if !named {
			field = &other
		}
		if err := json.Unmarshal(value, field); err != nil {
			return fmt.Errorf("key %q: %w", key, err)
		}
		if !named {
			others[key] = other
		}
	}
	*rest = others
	return nil
}
`},
	"reyloWriteObject": {imports: []string{"encoding/json", "fmt"}, src: `// reyloWriteObject writes a struct's fields and the keys of rest as one JSON object.
func reyloWriteObject[V any](fields any, rest map[string]V) ([]byte, error) {
	b, err := json.Marshal(fields)
	if err != nil || len(rest) == 0 {
		return b, err
	}
	object := map[string]any{}
	for key, value := range rest {
		object[key] = value
	}
	var named map[string]json.RawMessage
	if err := json.Unmarshal(b, &named); err != nil {
		return nil, err
	}
	for key, value := range named {
		if _, both := rest[key]; both {
			return nil, fmt.Errorf("reylo: AdditionalProperties holds the key %q, which has a field of its own", key)
		}
		object[key] = value
	}
	return json.Marshal(object)
}
`},
	"reyloParseMySQLVector": {imports: []string{"encoding/binary", "fmt", "math"}, src: `// reyloParseMySQLVector reads MySQL's VECTOR, whose bytes are each float32 little-endian.
func reyloParseMySQLVector(src any) ([]float32, error) {
	b, ok := src.([]byte)
	if !ok || len(b)%4 != 0 {
		return nil, fmt.Errorf("reylo: the driver gave %T where a VECTOR was expected", src)
	}
	v := make([]float32, len(b)/4)
	for i := range v {
		v[i] = math.Float32frombits(binary.LittleEndian.Uint32(b[4*i:]))
	}
	return v, nil
}
`},
	"reyloScanAs": {imports: []string{"database/sql", "fmt", pgtypePath}, needs: []string{"reyloScanFunc"}, src: `// reyloScanAs fills a field of a type pgx knows only once the program registers it, which arrives as text
// until then and in its binary form after.
func reyloScanAs[T any](dst *T, read func(format int16, src []byte, dst *T) error) sql.Scanner {
	return reyloScanFunc(func(src any) error {
		switch v := src.(type) {
		case nil:
			return read(pgtype.TextFormatCode, nil, dst)
		case string:
			return read(pgtype.TextFormatCode, []byte(v), dst)
		case []byte:
			return read(pgtype.BinaryFormatCode, v, dst)
		case interface{ Slice() []float32 }:
			// pgvector-go's own vector, where the program registered its types.
			if dst, ok := any(dst).(*[]float32); ok {
				*dst = v.Slice()
				return nil
			}
			if v, ok := v.(fmt.Stringer); ok {
				return read(pgtype.TextFormatCode, []byte(v.String()), dst)
			}
		}
		return fmt.Errorf("reylo: pgx gave %T where a value's own text or bytes were expected", src)
	})
}
`},
	"reyloArg": {needs: []string{"reyloUnwritten"}, src: `// reyloArg binds a value of such a type as its text. A *string is sent as it is, whatever the type: pgx
// reads any other value's text and writes it again in a form of its own.
func reyloArg[T any](v T, write func(T) (*string, error)) any {
	s, err := write(v)
	if err != nil {
		return reyloUnwritten{err}
	}
	return s
}
`},
	"reyloAs": {imports: []string{"sync", pgtypePath}, src: `// reyloMaps are pgx's own types, by name. A map serves one use at a time.
var reyloMaps = sync.Pool{New: func() any { return pgtype.NewMap() }}

// reyloAs reads a value of a type pgx knows by name.
func reyloAs[T any](name string) func(int16, []byte, *T) error {
	return func(format int16, src []byte, dst *T) error {
		m := reyloMaps.Get().(*pgtype.Map)
		defer reyloMaps.Put(m)
		t, _ := m.TypeForName(name)
		return m.Scan(t.OID, format, src, dst)
	}
}
`},
	"reyloTextOf": {imports: []string{pgtypePath}, needs: []string{"reyloAs"}, src: `// reyloTextOf writes a value of a type pgx knows by name as its text, nil for a null.
func reyloTextOf[T any](name string) func(T) (*string, error) {
	return func(v T) (*string, error) {
		m := reyloMaps.Get().(*pgtype.Map)
		defer reyloMaps.Put(m)
		t, _ := m.TypeForName(name)
		b, err := m.Encode(t.OID, pgtype.TextFormatCode, v, []byte{})
		if err != nil || b == nil {
			return nil, err
		}
		s := string(b)
		return &s, nil
	}
}
`},
	"reyloOrNil": {src: `// reyloOrNil reads a value that may be null into a pointer, nil for the null.
func reyloOrNil[T any](read func(int16, []byte, *T) error) func(int16, []byte, **T) error {
	return func(format int16, src []byte, dst **T) error {
		if src == nil {
			*dst = nil
			return nil
		}
		*dst = new(T)
		return read(format, src, *dst)
	}
}
`},
	"reyloOrNull": {src: `// reyloOrNull writes the value a pointer holds, or a null for a nil one.
func reyloOrNull[T any](write func(T) (*string, error)) func(*T) (*string, error) {
	return func(v *T) (*string, error) {
		if v == nil {
			return nil, nil
		}
		return write(*v)
	}
}
`},
	"reyloReadList": {imports: []string{"fmt", pgtypePath}, needs: []string{"reyloAs", "reyloFlat"}, src: `// reyloReadList reads an array, each element through read.
func reyloReadList[T any](read func(int16, []byte, *T) error) func(int16, []byte, *[]T) error {
	return func(format int16, src []byte, dst *[]T) error {
		*dst = nil
		if src == nil {
			return nil
		}
		elements, err := reyloElements(format, src)
		if err != nil {
			return err
		}
		list := make([]T, len(elements))
		for i, element := range elements {
			if err := read(format, element, &list[i]); err != nil {
				return fmt.Errorf("element %d: %w", i+1, err)
			}
		}
		*dst = list
		return nil
	}
}

// reyloElements is an array's elements as Postgres sends each: its text, or its bytes.
func reyloElements(format int16, src []byte) (elements [][]byte, err error) {
	m := reyloMaps.Get().(*pgtype.Map)
	defer reyloMaps.Put(m)
	if format == pgtype.BinaryFormatCode {
		return elements, m.Scan(pgtype.ByteaArrayOID, format, src, reyloFlat(&elements))
	}
	var texts []*string
	if err := m.Scan(pgtype.TextArrayOID, format, src, reyloFlat(&texts)); err != nil {
		return nil, err
	}
	elements = make([][]byte, len(texts))
	for i, s := range texts {
		if s != nil {
			elements[i] = []byte(*s)
		}
	}
	return elements, nil
}
`},
	"reyloFlat": {imports: []string{"fmt", pgtypePath}, src: `// reyloFlat reads an array of one dimension into a slice. Postgres holds no column to the dimensions it
// declares, and pgx runs the elements of a deeper array together.
func reyloFlat[T any](dst *[]T) pgtype.ArraySetter { return reyloArray[T]{dst} }

type reyloArray[T any] struct{ dst *[]T }

func (a reyloArray[T]) SetDimensions(dims []pgtype.ArrayDimension) error {
	switch {
	case dims == nil:
		*a.dst = nil
	case len(dims) == 0:
		*a.dst = []T{}
	case len(dims) == 1:
		*a.dst = make([]T, dims[0].Length)
	default:
		return fmt.Errorf("reylo: the array has %d dimensions, where its Go type has one: read it as JSON, with to_jsonb(...) in the statement", len(dims))
	}
	return nil
}

func (a reyloArray[T]) ScanIndex(i int) any { return &(*a.dst)[i] }

func (a reyloArray[T]) ScanIndexType() any { return new(T) }
`},
	"reyloWriteList": {imports: []string{"fmt"}, needs: []string{"reyloTextOf"}, src: `// reyloWriteList writes an array, each element through write, or a null for a nil slice.
func reyloWriteList[T any](write func(T) (*string, error)) func([]T) (*string, error) {
	return func(list []T) (*string, error) {
		if list == nil {
			return nil, nil
		}
		texts := make([]*string, len(list))
		for i, v := range list {
			s, err := write(v)
			if err != nil {
				return nil, fmt.Errorf("element %d: %w", i+1, err)
			}
			texts[i] = s
		}
		return reyloTextOf[[]*string]("_text")(texts)
	}
}
`},
	"reyloRows": {imports: []string{"context", "fmt", "maps", "reflect", "slices", "strings", "github.com/jackc/pgx/v5", pgtypePath}, needs: []string{"reyloReadList", "reyloTextOf", "reyloWriteRecord"}, src: rowsHelper},
	"reyloReadRecord": {imports: []string{"errors", "fmt", "slices", "strings", pgtypePath}, needs: []string{"reyloRows"}, src: `// reyloReader reads the field of a composite that has its name.
type reyloReader struct {
	name string
	read func(format int16, src []byte) error
}

// reyloReadRecord reads a composite value, each field of it by its name in the database it comes from. One
// the type has gained since this code was generated is passed over, as a column of a select * is.
func reyloReadRecord(label string, at reyloAt, format int16, src []byte, fields ...reyloReader) (err error) {
	if src == nil {
		return errors.New("reylo: NULL read into a composite inferred never to be NULL")
	}
	names := reyloComposites[label].fields
	if at.db != nil {
		// The type may have changed since the connection was asked, so an error has the next statement ask again.
		defer func() {
			if err != nil {
				at.db.forget()
			}
		}()
		if names = at.db.composite(at.oid).Names; len(names) == 0 {
			return fmt.Errorf("reylo: this value's type isn't the %s this connection was told of: run the statement again, and reylo generate again if it still isn't", label)
		}
	}
	var record interface {
		Next() bool
		Bytes() []byte
		Err() error
	}
	if format == pgtype.BinaryFormatCode {
		record = pgtype.NewCompositeBinaryScanner(nil, src)
	} else {
		record = pgtype.NewCompositeTextScanner(nil, src)
	}
	n, unread := 0, slices.Clone(fields)
	for ; record.Next(); n++ {
		if n >= len(names) {
			continue
		}
		i := slices.IndexFunc(unread, func(f reyloReader) bool { return f.name == names[n] })
		if i < 0 {
			continue
		}
		if err := unread[i].read(format, record.Bytes()); err != nil {
			return err
		}
		unread = slices.Delete(unread, i, i+1)
	}
	switch err := record.Err(); {
	case err != nil:
		return err
	case at.db != nil && n != len(names):
		return fmt.Errorf("reylo: %s has changed since this connection was told its fields: run the statement again", label)
	case n != len(names) || len(unread) > 0:
		return fmt.Errorf("reylo: a value of %s has the fields (%s) here, where %s were expected: run reylo generate again on this database's schema", label, strings.Join(names, ", "), reyloBuilt(label))
	}
	return nil
}
`},
	"reyloWriteRecord": {imports: []string{pgtypePath}, needs: []string{"reyloAs"}, src: `// reyloWriteRecord writes a composite value from the text of each of its fields.
func reyloWriteRecord(fields ...func() (*string, error)) (*string, error) {
	m := reyloMaps.Get().(*pgtype.Map)
	defer reyloMaps.Put(m)
	record := pgtype.NewCompositeTextBuilder(m, nil)
	for _, field := range fields {
		s, err := field()
		if err != nil {
			return nil, err
		}
		record.AppendValue(pgtype.TextOID, s)
	}
	b, err := record.Finish()
	if err != nil {
		return nil, err
	}
	s := string(b)
	return &s, nil
}
`},
	"reyloField": {imports: []string{"fmt"}, needs: []string{"reyloReadRecord"}, src: `// reyloField reads a composite's field into dst.
func reyloField[T any](name string, dst *T, read func(int16, []byte, *T) error) reyloReader {
	return reyloReader{name, func(format int16, src []byte) error {
		if err := read(format, src, dst); err != nil {
			return fmt.Errorf("field %s: %w", name, err)
		}
		return nil
	}}
}
`},
	"reyloPart": {imports: []string{"fmt"}, src: `// reyloPart writes a composite's field from v.
func reyloPart[T any](name string, v T, write func(T) (*string, error)) func() (*string, error) {
	return func() (*string, error) {
		s, err := write(v)
		if err != nil {
			return nil, fmt.Errorf("field %s: %w", name, err)
		}
		return s, nil
	}
}
`},
	"reyloReadComposite": {needs: []string{"reyloRows"}, src: `// reyloReadComposite reads a value of a generated composite type, from at.
func reyloReadComposite[T any, P interface {
	*T
	reyloRead(at reyloAt, format int16, src []byte) error
}](at reyloAt) func(int16, []byte, *T) error {
	return func(format int16, src []byte, dst *T) error { return P(dst).reyloRead(at, format, src) }
}
`},
	"reyloWriteComposite": {src: `// reyloWriteComposite writes a value of a generated composite type.
func reyloWriteComposite[T interface{ reyloWrite() (*string, error) }](v T) (*string, error) {
	return v.reyloWrite()
}
`},
	"reyloReadJSON": {imports: []string{"encoding/json", pgtypePath}, src: `// reyloReadJSON reads a JSON document, nil for a null.
func reyloReadJSON[T any](format int16, src []byte, dst *T) error {
	var v T
	if src != nil {
		if format == pgtype.BinaryFormatCode && len(src) > 0 && src[0] == 1 {
			// A jsonb's version, before its text.
			src = src[1:]
		}
		if err := json.Unmarshal(src, &v); err != nil {
			return err
		}
	}
	*dst = v
	return nil
}
`},
	"reyloWriteJSON": {imports: []string{"encoding/json"}, needs: []string{"reyloIsNil"}, src: `// reyloWriteJSON writes a JSON document, or a null for nil.
func reyloWriteJSON[T any](v T) (*string, error) {
	if reyloIsNil(v) {
		return nil, nil
	}
	b, err := json.Marshal(v)
	s := string(b)
	return &s, err
}
`},
	"reyloReadDuration": {imports: []string{"errors", "fmt", "math", "time", pgtypePath}, needs: []string{"reyloReadInterval"}, src: `// reyloReadDuration reads an interval as a time.Duration. One with months or days, whose length varies, and
// one too long for it are errors.
func reyloReadDuration(format int16, src []byte, dst *time.Duration) error {
	if src == nil {
		return errors.New("reylo: NULL read into a time.Duration inferred never to be NULL")
	}
	var v pgtype.Interval
	if err := reyloReadInterval(format, src, &v); err != nil {
		return err
	}
	const most = math.MaxInt64 / int64(time.Microsecond)
	if v.Months != 0 || v.Days != 0 || v.Microseconds > most || v.Microseconds < -most {
		text, _ := v.Value()
		return fmt.Errorf("reylo: a time.Duration can't hold the interval %v", text)
	}
	*dst = time.Duration(v.Microseconds) * time.Microsecond
	return nil
}
`},
	"reyloReadInterval": {imports: []string{"math", "strings", pgtypePath}, needs: []string{"reyloAs"}, src: `// reyloReadInterval reads an interval. An infinite one, whose text pgx doesn't read, has the most of each
// part, as Postgres sends it in its binary form.
func reyloReadInterval(format int16, src []byte, dst *pgtype.Interval) error {
	if format == pgtype.TextFormatCode && strings.TrimPrefix(string(src), "-") == "infinity" {
		*dst = pgtype.Interval{Months: math.MaxInt32, Days: math.MaxInt32, Microseconds: math.MaxInt64, Valid: true}
		if src[0] == '-' {
			*dst = pgtype.Interval{Months: math.MinInt32, Days: math.MinInt32, Microseconds: math.MinInt64, Valid: true}
		}
		return nil
	}
	return reyloAs[pgtype.Interval]("interval")(format, src, dst)
}
`},
	"reyloWriteInterval": {imports: []string{"fmt", "math", pgtypePath}, src: `// reyloWriteInterval writes an interval with a sign on each part. Under IntervalStyle sql_standard,
// Postgres gives the parts of -1 mon 2 days the first one's sign.
func reyloWriteInterval(v pgtype.Interval) (*string, error) {
	s := fmt.Sprintf("%+d mon %+d day %+d us", v.Months, v.Days, v.Microseconds)
	switch {
	case !v.Valid:
		return nil, nil
	case v.Months == math.MaxInt32 && v.Days == math.MaxInt32 && v.Microseconds == math.MaxInt64:
		s = "infinity"
	case v.Months == math.MinInt32 && v.Days == math.MinInt32 && v.Microseconds == math.MinInt64:
		s = "-infinity"
	}
	return &s, nil
}
`},
	"reyloReadClock": {imports: []string{"errors", "fmt", "strings", pgtypePath}, needs: []string{"reyloAs"}, src: `// reyloReadClock reads a time of day as its text, as Postgres writes it: with no zeros at the end of its
// fraction, which pgx adds to one it reads in its binary form.
func reyloReadClock(format int16, src []byte, dst *string) error {
	if src == nil {
		return errors.New("reylo: NULL read into a time inferred never to be NULL")
	}
	var v pgtype.Time
	if err := reyloAs[pgtype.Time]("time")(format, src, &v); err != nil {
		return err
	}
	at := v.Microseconds
	*dst = fmt.Sprintf("%02d:%02d:%02d", at/3600e6, at/60e6%60, at/1e6%60)
	if at%1e6 != 0 {
		*dst += strings.TrimRight(fmt.Sprintf(".%06d", at%1e6), "0")
	}
	return nil
}
`},
	"reyloClock": {imports: []string{"fmt", "regexp"}, src: `var reyloClockForm = regexp.MustCompile("^([0-9]{2}:[0-9]{2})(?:(:[0-9]{2})([.][0-9]+)?)?(Z|[+-][0-9]{2}(?::?[0-9]{2}(?::[0-9]{2})?)?)?$")

// reyloClock is a time of day's text as the database is given it, with an offset or with none. Another form is
// an error, since a database takes some for another time: it passes over an offset where it keeps none, and
// takes 10:11.5 for minutes and seconds. The fraction is cut to digits, the most the database holds, which
// rounds a longer one, 23:59:59.9999999 up to 24:00:00.
func reyloClock(text string, offset bool, digits int) (string, error) {
	m := reyloClockForm.FindStringSubmatch(text)
	if m == nil || (m[4] != "") != offset {
		form := "10:11:12.5"
		if offset {
			form += "+02:00"
		}
		return "", fmt.Errorf("reylo: %q is no time of day's text, as %s is", text, form)
	}
	if len(m[3]) > digits+1 {
		m[3] = m[3][:digits+1]
	}
	return m[1] + m[2] + m[3] + m[4], nil
}
`},
	"reyloWriteClock": {needs: []string{"reyloClock"}, src: `// reyloWriteClock writes a time of day's text.
func reyloWriteClock(offset bool) func(string) (*string, error) {
	return func(v string) (*string, error) {
		s, err := reyloClock(v, offset, 6)
		return &s, err
	}
}
`},
	"reyloClockArg": {needs: []string{"reyloClock", "reyloUnwritten"}, src: `// reyloClockArg binds a time of day's text for SQL Server, or nil for a nil pointer.
func reyloClockArg(v *string) any {
	if v == nil {
		return nil
	}
	s, err := reyloClock(*v, false, 7)
	if err != nil {
		return reyloUnwritten{err}
	}
	return s
}
`},
	"reyloReadMoney": {imports: []string{"fmt", "regexp", "strings", pgtypePath}, src: `// reyloMoneyText is how Postgres writes money in the C locale, and in those that write it alike, as en_US.
// Another has another symbol, separators and number of digits, and would read as another amount.
var reyloMoneyText = regexp.MustCompile("^(-?)[$]([0-9]{1,3}(?:,[0-9]{3})*)([.][0-9]{2})$")

// reyloReadMoney reads money as a decimal, through read.
func reyloReadMoney[T any](read func(int16, []byte, *T) error) func(int16, []byte, *T) error {
	return func(format int16, src []byte, dst *T) error {
		if src == nil {
			return read(pgtype.TextFormatCode, nil, dst)
		}
		m := reyloMoneyText.FindStringSubmatch(string(src))
		if m == nil {
			return fmt.Errorf("reylo: the database wrote money as %q, which is not the C locale's form ($1,234.56): set lc_monetary = 'C' on the session, the role or the database, or cast it to numeric in the statement", src)
		}
		return read(pgtype.TextFormatCode, []byte(m[1]+strings.ReplaceAll(m[2], ",", "")+m[3]), dst)
	}
}
`},
	"reyloWriteMoney": {imports: []string{"fmt", "regexp"}, src: `// reyloCents is a number money holds: Postgres would round one finer than a cent, and reads no digits as 0.
var reyloCents = regexp.MustCompile("^[+-]?(?:[0-9]+(?:[.][0-9]{0,2}0*)?|[.][0-9]{1,2}0*)$")

// reyloWriteMoney writes a decimal as money, through write.
func reyloWriteMoney[T any](write func(T) (*string, error)) func(T) (*string, error) {
	return func(v T) (*string, error) {
		s, err := write(v)
		if err != nil || s == nil {
			return s, err
		}
		if !reyloCents.MatchString(*s) {
			return nil, fmt.Errorf("reylo: money can't hold %q", *s)
		}
		return s, nil
	}
}
`},
	"reyloVia": {imports: []string{"fmt"}, needs: []string{"reyloAs"}, src: `// reyloVia reads a value as pgx's own type of it, S, and from that one of T.
func reyloVia[S, T any](name string, from func(S) (T, error)) func(int16, []byte, *T) error {
	return func(format int16, src []byte, dst *T) error {
		if src == nil {
			return fmt.Errorf("reylo: NULL read into a %s inferred never to be NULL", name)
		}
		var v S
		if err := reyloAs[S](name)(format, src, &v); err != nil {
			return err
		}
		t, err := from(v)
		if err == nil {
			*dst = t
		}
		return err
	}
}
`},
	"reyloRangeVia": {imports: []string{pgtypePath}, needs: []string{"reyloVia"}, src: `// reyloRangeVia reads a range whose bounds are read as pgx's own type of them, S, and from that one of T.
func reyloRangeVia[S, T any](name string, from func(S) (T, error)) func(int16, []byte, *pgtype.Range[T]) error {
	return reyloVia(name, func(v pgtype.Range[S]) (pgtype.Range[T], error) { return reyloBounds(v, from) })
}

func reyloBounds[S, T any](v pgtype.Range[S], from func(S) (T, error)) (r pgtype.Range[T], err error) {
	r.LowerType, r.UpperType, r.Valid = v.LowerType, v.UpperType, v.Valid
	bound := func(kind pgtype.BoundType, v S, dst *T) {
		if err == nil && (kind == pgtype.Inclusive || kind == pgtype.Exclusive) {
			*dst, err = from(v)
		}
	}
	bound(v.LowerType, v.Lower, &r.Lower)
	bound(v.UpperType, v.Upper, &r.Upper)
	return r, err
}
`},
	"reyloMultirangeVia": {imports: []string{pgtypePath}, needs: []string{"reyloRangeVia", "reyloVia"}, src: `// reyloMultirangeVia reads a multirange, each range as reyloRangeVia does, nil for a null.
func reyloMultirangeVia[S, T any](name string, from func(S) (T, error)) func(int16, []byte, *pgtype.Multirange[pgtype.Range[T]]) error {
	return func(format int16, src []byte, dst *pgtype.Multirange[pgtype.Range[T]]) error {
		*dst = nil
		if src == nil {
			return nil
		}
		return reyloVia(name, func(v pgtype.Multirange[pgtype.Range[S]]) (pgtype.Multirange[pgtype.Range[T]], error) {
			ranges := make(pgtype.Multirange[pgtype.Range[T]], len(v))
			for i, r := range v {
				var err error
				if ranges[i], err = reyloBounds(r, from); err != nil {
					return nil, err
				}
			}
			return ranges, nil
		})(format, src, dst)
	}
}
`},
	"reyloShortest": {imports: []string{"math", "strconv"}, src: `// reyloShortest is a float64's digits: the shortest that are it alone, or from 2^53 on, where each is a whole
// number, all of them.
func reyloShortest(v float64) string {
	if math.Abs(v) >= 1<<53 {
		return strconv.FormatFloat(v, 'f', 0, 64)
	}
	return strconv.FormatFloat(v, 'f', -1, 64)
}
`},
	"reyloExact": {imports: []string{"fmt", "math", "strconv", "strings"}, needs: []string{"reyloShortest"}, src: `// reyloExact is a decimal's text as a float64, which must be that number: the text has the float64's digits,
// but for zeros at either end.
func reyloExact(text string) (float64, error) {
	v, err := strconv.ParseFloat(text, 64)
	digits := func(s string) string {
		sign := ""
		if strings.HasPrefix(s, "-") {
			sign, s = "-", s[1:]
		}
		s, exponent, _ := strings.Cut(strings.ToLower(s), "e")
		whole, fraction, _ := strings.Cut(s, ".")
		if n, _ := strconv.Atoi(exponent); n != 0 && n > -400 && n < 400 {
			// 1.5e3 as 1500, and 15e-3 as 0.015.
			all, point := whole+fraction, len(whole)+n
			if point < 0 {
				all, point = strings.Repeat("0", -point)+all, 0
			}
			all += strings.Repeat("0", max(0, point-len(all)))
			whole, fraction = all[:point], all[point:]
		}
		whole, fraction = strings.TrimLeft(whole, "0"), strings.TrimRight(fraction, "0")
		if whole+fraction == "" {
			sign = ""
		}
		return sign + whole + "." + fraction
	}
	if err != nil || !math.IsNaN(v) && !math.IsInf(v, 0) && digits(text) != digits(reyloShortest(v)) {
		return 0, fmt.Errorf("reylo: a float64 can't hold %s exactly: cast it to text in the statement to read it as it is", text)
	}
	return v, nil
}
`},
	"reyloExactText": {imports: []string{"math", "strings"}, needs: []string{"reyloShortest"}, src: `// reyloExactText is a float64 as a decimal's text, or nil for a nil pointer.
func reyloExactText(v *float64) *string {
	if v == nil {
		return nil
	}
	s := reyloShortest(*v)
	if math.IsInf(*v, 0) {
		s = strings.Replace(strings.TrimPrefix(s, "+"), "Inf", "Infinity", 1)
	}
	return &s
}
`},
	"reyloExactArg": {imports: []string{"fmt", "math"}, needs: []string{"reyloExactText", "reyloUnwritten"}, src: `// reyloExactArg binds a float64 as a decimal's text, or nil for a nil pointer. A NaN and an infinity are
// errors: MySQL would read their text as 0.
func reyloExactArg(v *float64) any {
	if v == nil {
		return nil
	}
	if math.IsNaN(*v) || math.IsInf(*v, 0) {
		return reyloUnwritten{fmt.Errorf("reylo: a decimal can't hold %v", *v)}
	}
	return *reyloExactText(v)
}
`},
	"reyloWriteExact": {needs: []string{"reyloExactText"}, src: `// reyloWriteExact writes a float64 as a decimal.
func reyloWriteExact(v float64) (*string, error) { return reyloExactText(&v), nil }
`},
	"reyloParseExact": {needs: []string{"reyloExact", "reyloText"}, src: `// reyloParseExact reads a decimal as a float64 that is that number.
func reyloParseExact(src any) (float64, error) {
	s, err := reyloText(src)
	if err != nil {
		return 0, err
	}
	return reyloExact(s)
}
`},
	"reyloExactNumeric": {imports: []string{pgtypePath}, needs: []string{"reyloExact"}, src: `// reyloExactNumeric is a numeric as a float64 that is that number.
func reyloExactNumeric(v pgtype.Numeric) (float64, error) {
	text, err := v.Value()
	if err != nil {
		return 0, err
	}
	return reyloExact(text.(string))
}
`},
	"reyloIntoExact": {imports: []string{"errors", pgtypePath}, needs: []string{"reyloExactNumeric"}, src: `// reyloIntoExact is the destination of a numeric read as a float64.
type reyloNumeric func(pgtype.Numeric) error

func (f reyloNumeric) ScanNumeric(v pgtype.Numeric) error { return f(v) }

func reyloIntoExact(dst *float64) reyloNumeric {
	return func(v pgtype.Numeric) (err error) {
		if !v.Valid {
			return errors.New("reylo: NULL read into a float64, a column inferred never to be NULL")
		}
		*dst, err = reyloExactNumeric(v)
		return err
	}
}
`},
	"reyloIntoExactOrNil": {imports: []string{pgtypePath}, needs: []string{"reyloIntoExact"}, src: `func reyloIntoExactOrNil(dst **float64) reyloNumeric {
	return func(v pgtype.Numeric) error {
		if !v.Valid {
			*dst = nil
			return nil
		}
		*dst = new(float64)
		return reyloIntoExact(*dst)(v)
	}
}
`},
	"JSONExact": {imports: []string{"encoding/json", "math"}, needs: []string{"reyloExact", "reyloExactText"}, src: `// JSONExact is a decimal inside a JSON document as a float64 that is that number: a number there, or the
// text "NaN", "Infinity" or "-Infinity", as Postgres writes them.
type JSONExact float64

func (f *JSONExact) UnmarshalJSON(b []byte) error {
	var n json.Number
	text := ""
	if err := json.Unmarshal(b, &n); err == nil {
		text = string(n)
	} else if err := json.Unmarshal(b, &text); err != nil {
		return err
	}
	v, err := reyloExact(text)
	*f = JSONExact(v)
	return err
}

func (f JSONExact) MarshalJSON() ([]byte, error) {
	v := float64(f)
	text := reyloExactText(&v)
	if math.IsNaN(v) || math.IsInf(v, 0) {
		return json.Marshal(text)
	}
	return []byte(*text), nil
}
`},
	"reyloStampText": {imports: []string{"fmt", "time", pgtypePath}, src: `// reyloStampText is a date's or a time's text: in Postgres's own form where it is infinite or before the
// year 1, which it writes as 44 BC and not as -43.
func reyloStampText(t time.Time, clock string, infinite pgtype.InfinityModifier) (string, error) {
	switch {
	case infinite == pgtype.Infinity:
		return "infinity", nil
	case infinite == pgtype.NegativeInfinity:
		return "-infinity", nil
	case t.Year() < 1:
		return fmt.Sprintf("%04d-%02d-%02d%s BC", 1-t.Year(), t.Month(), t.Day(), t.Format(clock)), nil
	}
	return fmt.Sprintf("%04d-%02d-%02d%s", t.Year(), t.Month(), t.Day(), t.Format(clock)), nil
}
`},
	"reyloDateText": {imports: []string{pgtypePath}, needs: []string{"reyloStampText"}, src: `func reyloDateText(v pgtype.Date) (string, error) { return reyloStampText(v.Time, "", v.InfinityModifier) }
`},
	"reyloTimestampText": {imports: []string{pgtypePath}, needs: []string{"reyloStampText"}, src: `func reyloTimestampText(v pgtype.Timestamp) (string, error) {
	return reyloStampText(v.Time, "T15:04:05.999999", v.InfinityModifier)
}
`},
	"reyloInstantText": {imports: []string{pgtypePath}, needs: []string{"reyloStampText"}, src: `// reyloInstantText is an instant's text, in UTC.
func reyloInstantText(v pgtype.Timestamptz) (string, error) {
	return reyloStampText(v.Time.UTC(), "T15:04:05.999999Z", v.InfinityModifier)
}
`},
	"reyloIntoText": {imports: []string{"errors", pgtypePath}, needs: []string{"reyloDateText", "reyloTimestampText", "reyloInstantText"}, src: `// reyloStamps is the destination of a date or a time read as its text, nil for a null.
type reyloStamps func(*string) error

func (f reyloStamps) ScanDate(v pgtype.Date) error {
	s, err := reyloDateText(v)
	return f.set(s, v.Valid, err)
}

func (f reyloStamps) ScanTimestamp(v pgtype.Timestamp) error {
	s, err := reyloTimestampText(v)
	return f.set(s, v.Valid, err)
}

func (f reyloStamps) ScanTimestamptz(v pgtype.Timestamptz) error {
	s, err := reyloInstantText(v)
	return f.set(s, v.Valid, err)
}

func (f reyloStamps) set(s string, valid bool, err error) error {
	if err != nil || !valid {
		return errors.Join(err, f(nil))
	}
	return f(&s)
}

func reyloIntoText(dst *string) reyloStamps {
	return func(s *string) error {
		if s == nil {
			return errors.New("reylo: NULL read into a string, a column inferred never to be NULL")
		}
		*dst = *s
		return nil
	}
}
`},
	"reyloIntoTextOrNil": {needs: []string{"reyloIntoText"}, src: `func reyloIntoTextOrNil(dst **string) reyloStamps {
	return func(s *string) error {
		*dst = s
		return nil
	}
}
`},
	"reyloParseStamp": {imports: []string{"strings", "time"}, needs: []string{"reyloText", "reyloDay"}, src: `// reyloParseStamp reads a date or a time as its text: the driver's, or a time.Time in layout. Neither ends in
// zeros the fraction doesn't need.
func reyloParseStamp(layout string) func(src any) (string, error) {
	return func(src any) (string, error) {
		if t, ok := src.(time.Time); ok {
			if layout == time.DateOnly {
				t = reyloDay(t)
			}
			return t.Format(layout), nil
		}
		s, err := reyloText(src)
		if whole, fraction, ok := strings.Cut(s, "."); ok {
			s = strings.TrimSuffix(whole+"."+strings.TrimRight(fraction, "0"), ".")
		}
		return s, err
	}
}
`},
	"reyloParseMySQLStamp": {imports: []string{"errors", "time"}, needs: []string{"reyloParseStamp"}, src: `// reyloParseMySQLStamp reads one of MySQL's, whose driver gives the zero time for two dates under parseTime.
func reyloParseMySQLStamp(layout string) func(src any) (string, error) {
	return func(src any) (string, error) {
		if t, ok := src.(time.Time); ok && t.IsZero() {
			return "", errors.New("reylo: the driver gave the zero time, which may be 0000-00-00 or 0001-01-01: leave parseTime out of the DSN to read which")
		}
		return reyloParseStamp(layout)(src)
	}
}
`},
	"reyloStamp": {imports: []string{"fmt", "regexp"}, src: `var reyloStampForm = regexp.MustCompile("^([0-9]{4,}-[0-9]{2}-[0-9]{2})(?:([T ][0-9]{2}:[0-9]{2})(?:(:[0-9]{2})([.][0-9]+)?)?(Z|[+-][0-9]{2}(?::?[0-9]{2}){0,2})?)?$")

// reyloStamp is a date's or a time's text as the database is given it: a "date" alone, a "datetime" with no
// offset, or an "instant" with one. Another form is an error, since a database takes some for another value:
// it passes over an offset where it keeps none, and reads a time without one in the session's zone. The
// fraction is cut to the microsecond, the finest the database holds, which rounds a finer one.
func reyloStamp(kind, text string) (string, error) {
	m := reyloStampForm.FindStringSubmatch(text)
	if m == nil || kind == "date" && m[2] != "" || (kind == "instant") != (m[5] != "") {
		form := map[string]string{"date": "2026-12-29", "datetime": "2026-12-29T10:11:12.5", "instant": "2026-12-29T10:11:12.5Z"}[kind]
		return "", fmt.Errorf("reylo: %q is no %s's text, as %s is", text, kind, form)
	}
	if len(m[4]) > len(".000000") {
		m[4] = m[4][:len(".000000")]
	}
	return m[1] + m[2] + m[3] + m[4] + m[5], nil
}
`},
	"reyloWriteStamp": {imports: []string{"strings"}, needs: []string{"reyloStamp"}, src: `// reyloWriteStamp writes a date's or a time's text, one of Postgres's infinities or a year before 1 too.
func reyloWriteStamp(kind string) func(string) (*string, error) {
	return func(v string) (*string, error) {
		if v == "infinity" || v == "-infinity" {
			return &v, nil
		}
		text, bc := strings.CutSuffix(v, " BC")
		s, err := reyloStamp(kind, text)
		if err != nil {
			return nil, err
		}
		if bc {
			s += " BC"
		}
		return &s, nil
	}
}
`},
	"reyloStampArg": {needs: []string{"reyloStamp", "reyloUnwritten"}, src: `// reyloStampArg binds a date's or a time's text, or nil for a nil pointer.
func reyloStampArg(kind string, v *string) any {
	if v == nil {
		return nil
	}
	s, err := reyloStamp(kind, *v)
	if err != nil {
		return reyloUnwritten{err}
	}
	return s
}
`},
	"reyloStampTime": {imports: []string{"fmt", "time"}, needs: []string{"reyloUnwritten"}, src: `// reyloStampTime is a date's or a time's text as the time go-mssqldb takes, its wall clock in UTC, or nil for
// a nil pointer. Text in another form, as with an offset SQL Server would pass over, is an error.
func reyloStampTime(v *string, layouts ...string) any {
	if v == nil {
		return nil
	}
	for _, layout := range layouts {
		if t, err := time.Parse(layout, *v); err == nil && t.Year() > 0 {
			return t
		}
	}
	return reyloUnwritten{fmt.Errorf("reylo: %q is no text of the form %s", *v, layouts[0])}
}
`},
	"reyloReadPgvector": {imports: []string{pgtypePath}, needs: []string{"reyloReadVector", "reyloWriteVector"}, src: `// reyloReadPgvector reads one of pgvector-go's vectors.
func reyloReadPgvector[T any, P interface {
	*T
	Scan(src any) error
}](format int16, src []byte, dst *T) error {
	if format == pgtype.BinaryFormatCode {
		if v, ok := any(dst).(interface{ DecodeBinary([]byte) error }); ok {
			return v.DecodeBinary(src)
		}
		var v []float32
		if err := reyloReadVector(format, src, &v); err != nil {
			return err
		}
		text, err := reyloWriteVector(v)
		if err != nil {
			return err
		}
		src = []byte(*text)
	}
	return P(dst).Scan(string(src))
}
`},
	"reyloWritePgvector": {imports: []string{"fmt"}, src: `// reyloWritePgvector writes one of pgvector-go's vectors.
func reyloWritePgvector[T fmt.Stringer](v T) (*string, error) {
	s := v.String()
	return &s, nil
}
`},
	"reyloReadGeometry": {imports: []string{"encoding/hex", "bytes", pgtypePath}, src: `// reyloReadGeometry reads a geometry as PostGIS sends it, its EWKB, nil for a null.
func reyloReadGeometry(format int16, src []byte, dst *[]byte) (err error) {
	switch {
	case src == nil:
		*dst = nil
	case format == pgtype.BinaryFormatCode:
		*dst = bytes.Clone(src)
	default:
		*dst, err = hex.DecodeString(string(src))
	}
	return err
}
`},
	"reyloWriteGeometry": {imports: []string{"encoding/hex"}, src: `// reyloWriteGeometry writes a geometry's EWKB, or a null for nil.
func reyloWriteGeometry(v []byte) (*string, error) {
	if v == nil {
		return nil, nil
	}
	s := hex.EncodeToString(v)
	return &s, nil
}
`},
	"reyloReadGeom": {imports: []string{goGeom, goGeom + "/encoding/ewkb"}, needs: []string{"reyloReadGeometry"}, src: `// reyloReadGeom reads a geometry as go-geom's, nil for a null.
func reyloReadGeom(format int16, src []byte, dst *geom.T) error {
	var b []byte
	*dst = nil
	err := reyloReadGeometry(format, src, &b)
	if err == nil && b != nil {
		*dst, err = ewkb.Unmarshal(b)
	}
	return err
}
`},
	"reyloWriteGeom": {imports: []string{"encoding/binary", goGeom, goGeom + "/encoding/ewkb"}, needs: []string{"reyloWriteGeometry", "reyloIsNil"}, src: `// reyloWriteGeom writes one of go-geom's geometries, or a null for nil.
func reyloWriteGeom(v geom.T) (*string, error) {
	if reyloIsNil(v) {
		return nil, nil
	}
	b, err := ewkb.Marshal(v, binary.LittleEndian)
	if err != nil {
		return nil, err
	}
	return reyloWriteGeometry(b)
}
`},
	"reyloReadColons": {imports: []string{"errors", "fmt", "strings", pgtypePath}, needs: []string{"reyloReadList"}, src: `// reyloReadColons reads an array of a type whose elements' text needs no quotes, with a colon between them, as
// PostGIS writes one.
func reyloReadColons[T any](read func(int16, []byte, *T) error) func(int16, []byte, *[]T) error {
	return func(format int16, src []byte, dst *[]T) error {
		if format == pgtype.BinaryFormatCode || src == nil || string(src) == "{}" {
			return reyloReadList(read)(format, src, dst)
		}
		if strings.HasPrefix(string(src), "{{") || strings.HasPrefix(string(src), "[") {
			return errors.New("reylo: the array has two dimensions or a lower bound of its own, where its Go type has neither")
		}
		texts := strings.Split(strings.Trim(string(src), "{}"), ":")
		list := make([]T, len(texts))
		for i, text := range texts {
			element := []byte(text)
			if text == "NULL" {
				element = nil
			}
			if err := read(format, element, &list[i]); err != nil {
				return fmt.Errorf("element %d: %w", i+1, err)
			}
		}
		*dst = list
		return nil
	}
}
`},
	"reyloWriteColons": {imports: []string{"fmt", "strings"}, src: `// reyloWriteColons writes such an array, or a null for a nil slice.
func reyloWriteColons[T any](write func(T) (*string, error)) func([]T) (*string, error) {
	return func(list []T) (*string, error) {
		if list == nil {
			return nil, nil
		}
		texts := make([]string, len(list))
		for i, v := range list {
			text, err := write(v)
			if err != nil {
				return nil, fmt.Errorf("element %d: %w", i+1, err)
			}
			if texts[i] = "NULL"; text != nil {
				texts[i] = *text
			}
		}
		s := "{" + strings.Join(texts, ":") + "}"
		return &s, nil
	}
}
`},
	"reyloParseGeom": {imports: []string{"encoding/binary", "fmt", goGeom, goGeom + "/encoding/wkb"}, src: `// reyloParseGeom reads MySQL's geometry, its SRID and its WKB, as go-geom's.
func reyloParseGeom(src any) (geom.T, error) {
	b, ok := src.([]byte)
	if !ok || len(b) < 4 {
		return nil, fmt.Errorf("reylo: the driver gave %T where a geometry was expected", src)
	}
	v, err := wkb.Unmarshal(b[4:])
	if err != nil {
		return nil, err
	}
	return geom.SetSRID(v, int(binary.LittleEndian.Uint32(b)))
}
`},
	"reyloGeomArg": {imports: []string{"encoding/binary", "fmt", goGeom, goGeom + "/encoding/wkb"}, needs: []string{"reyloUnwritten", "reyloIsNil"}, src: `// reyloGeomArg binds one of go-geom's geometries as MySQL holds it, or nil for a null.
func reyloGeomArg(v geom.T) any {
	if reyloIsNil(v) {
		return nil
	}
	b, err := wkb.Marshal(v, binary.LittleEndian)
	if err == nil && v.Layout() != geom.XY && v.Layout() != geom.NoLayout {
		err = fmt.Errorf("reylo: MySQL holds no geometry with the coordinates %v", v.Layout())
	}
	if err != nil {
		return reyloUnwritten{err}
	}
	return append(binary.LittleEndian.AppendUint32(nil, uint32(v.SRID())), b...)
}
`},
	"reyloHexOf": {imports: []string{"encoding/hex"}, src: `// reyloHexOf is a parameter's bytes in hexadecimal, or what it is where it has none.
func reyloHexOf(v any) any {
	if b, ok := v.([]byte); ok {
		return hex.EncodeToString(b)
	}
	return v
}
`},
	"reyloMoney": {imports: []string{"context", "fmt", "github.com/jackc/pgx/v5"}, src: `// reyloMoney checks, before each statement that passes money, that Postgres reads it as it is written here. It
// does so in the session's lc_monetary, where 1234.50 can be another amount.
type reyloMoney struct{ next pgx.QueryRewriter }

func (m reyloMoney) RewriteQuery(ctx context.Context, conn *pgx.Conn, sql string, args []any) (string, []any, error) {
	if conn != nil {
		rows, err := conn.Query(ctx, "select 1234.50::numeric::money::text")
		if err != nil {
			return "", nil, err
		}
		written, err := pgx.CollectExactlyOneRow(rows, pgx.RowTo[string])
		if err != nil {
			return "", nil, err
		}
		if written != "$1,234.50" {
			return "", nil, fmt.Errorf("reylo: this session writes 1234.50 as %q in money, not the C locale's $1,234.50, and could store a parameter as another amount: set lc_monetary = 'C' on the session, the role or the database, or cast the parameter to numeric in the statement", written)
		}
	}
	if m.next == nil {
		return sql, args, nil
	}
	return m.next.RewriteQuery(ctx, conn, sql, args)
}
`},
	"reyloWriteRange": {imports: []string{"errors", "fmt", "strings", pgtypePath}, src: `// reyloWriteRange writes a range, each bound through write.
func reyloWriteRange[T any](write func(T) (*string, error)) func(pgtype.Range[T]) (*string, error) {
	bound := func(v T, kind pgtype.BoundType, open, closed string) (string, error) {
		switch kind {
		case pgtype.Unbounded:
			return open, nil
		case pgtype.Inclusive:
			open = closed
		case pgtype.Exclusive:
		default:
			return "", errors.New("reylo: a range's bound has no type: give it pgtype.Inclusive, Exclusive or Unbounded")
		}
		s, err := write(v)
		if err == nil && s == nil {
			err = errors.New("reylo: a range's bound is null: give it the type pgtype.Unbounded for none")
		}
		if err != nil {
			return "", err
		}
		quoted := "\"" + strings.NewReplacer("\\", "\\\\", "\"", "\\\"").Replace(*s) + "\""
		if open == "(" || open == "[" {
			return open + quoted, nil
		}
		return quoted + open, nil
	}
	return func(v pgtype.Range[T]) (*string, error) {
		s := "empty"
		if !v.Valid {
			if v.LowerType != 0 || v.UpperType != 0 {
				return nil, errors.New("reylo: a range with bounds isn't Valid: set it, or leave the bounds out for a null")
			}
			return nil, nil
		}
		if v.LowerType != pgtype.Empty {
			lower, err := bound(v.Lower, v.LowerType, "(", "[")
			if err != nil {
				return nil, err
			}
			upper, err := bound(v.Upper, v.UpperType, ")", "]")
			if err != nil {
				return nil, err
			}
			s = fmt.Sprintf("%s,%s", lower, upper)
		}
		return &s, nil
	}
}
`},
	"reyloWriteMultirange": {imports: []string{"errors", "strings", pgtypePath}, needs: []string{"reyloWriteRange"}, src: `// reyloWriteMultirange writes a multirange, each bound of each range through write, or a null for nil.
func reyloWriteMultirange[T any](write func(T) (*string, error)) func(pgtype.Multirange[pgtype.Range[T]]) (*string, error) {
	return func(v pgtype.Multirange[pgtype.Range[T]]) (*string, error) {
		if v == nil {
			return nil, nil
		}
		texts := make([]string, len(v))
		for i, r := range v {
			s, err := reyloWriteRange(write)(r)
			if err == nil && s == nil {
				err = errors.New("reylo: a multirange holds no null range: set Valid on each")
			}
			if err != nil {
				return nil, err
			}
			texts[i] = *s
		}
		s := "{" + strings.Join(texts, ",") + "}"
		return &s, nil
	}
}
`},
	"reyloParseBits": {imports: []string{"fmt"}, src: `// reyloParseBits reads MySQL's BIT as the integer its bits make, from its bytes, the highest first.
func reyloParseBits(src any) (uint64, error) {
	b, ok := src.([]byte)
	if !ok || len(b) > 8 {
		return 0, fmt.Errorf("reylo: the driver gave %T where a BIT was expected", src)
	}
	var v uint64
	for _, c := range b {
		v = v<<8 | uint64(c)
	}
	return v, nil
}
`},
	"reyloParseBit": {needs: []string{"reyloParseBits"}, src: `// reyloParseBit reads MySQL's BIT(1) as a truth value.
func reyloParseBit(src any) (bool, error) {
	v, err := reyloParseBits(src)
	return v != 0, err
}
`},
	"reyloWriteCivil": {imports: []string{civilPath, "fmt"}, src: `// reyloWriteCivil writes a date or a time with no zone, cut to the microsecond, the finest Postgres holds,
// which rounds a finer one: 23:59:59.999999999 up to the next day. Postgres writes the year 0 as 1 BC.
func reyloWriteCivil[T civil.Date | civil.Time | civil.DateTime](v T) (*string, error) {
	var s, bc string
	era := func(d *civil.Date) {
		if d.Year < 1 {
			d.Year, bc = 1-d.Year, " BC"
		}
	}
	switch v := any(v).(type) {
	case civil.Date:
		era(&v)
		s = v.String()
	case civil.Time:
		v.Nanosecond -= v.Nanosecond % 1000
		s = v.String()
	case civil.DateTime:
		era(&v.Date)
		v.Time.Nanosecond -= v.Time.Nanosecond % 1000
		s = fmt.Sprintf("%s %s", v.Date, v.Time)
	}
	s += bc
	return &s, nil
}
`},
	"reyloCivilMicros": {imports: []string{civilPath}, src: `// reyloCivilMicros cuts a time to the microsecond, the finest MySQL holds, which rounds a finer one:
// 23:59:59.999999999 up to the next day.
func reyloCivilMicros[T civil.Time | civil.DateTime](v *T) any {
	if v == nil {
		return nil
	}
	switch v := any(*v).(type) {
	case civil.Time:
		v.Nanosecond -= v.Nanosecond % 1000
		return v
	case civil.DateTime:
		v.Time.Nanosecond -= v.Time.Nanosecond % 1000
		return v
	}
	return nil
}
`},
	"reyloReadVector": {imports: []string{"encoding/binary", "fmt", "math", "strconv", "strings", pgtypePath}, src: `// reyloReadVector reads pgvector's vector or halfvec, nil for a null.
func reyloReadVector(format int16, src []byte, dst *[]float32) error {
	*dst = nil
	if src == nil {
		return nil
	}
	if format == pgtype.BinaryFormatCode {
		// Its number of floats and two bytes unused, then each float big-endian: 4 bytes of a vector's, 2
		// of a halfvec's.
		n := 0
		if len(src) >= 4 {
			n = int(binary.BigEndian.Uint16(src))
		}
		v := make([]float32, n)
		switch {
		case n > 0 && len(src) == 4+4*n:
			for i := range v {
				v[i] = math.Float32frombits(binary.BigEndian.Uint32(src[4+4*i:]))
			}
		case n > 0 && len(src) == 4+2*n:
			for i := range v {
				bits := binary.BigEndian.Uint16(src[4+2*i:])
				fraction, exponent := int(bits&1023), int(bits>>10&31)
				if exponent > 0 {
					fraction, exponent = fraction+1024, exponent-1
				}
				v[i] = float32(math.Ldexp(float64(fraction), exponent-24))
				if bits>>15 == 1 {
					v[i] = -v[i]
				}
			}
		default:
			return fmt.Errorf("reylo: can't read %d bytes as a vector", len(src))
		}
		*dst = v
		return nil
	}
	texts := strings.Split(strings.Trim(string(src), "[]"), ",")
	v := make([]float32, len(texts))
	for i, s := range texts {
		f, err := strconv.ParseFloat(s, 32)
		if err != nil {
			return fmt.Errorf("reylo: can't read %q as a vector", src)
		}
		v[i] = float32(f)
	}
	*dst = v
	return nil
}
`},
	"reyloWriteVector": {needs: []string{"reyloVectorText"}, src: `// reyloWriteVector writes pgvector's vector or halfvec, or a null for nil.
func reyloWriteVector(v []float32) (*string, error) {
	return reyloVectorText(v), nil
}
`},
	"reyloVectorText": {imports: []string{"strconv"}, src: `// reyloVectorText writes a vector as the text of its numbers, [1,2.5], or a null for nil.
func reyloVectorText(v []float32) *string {
	if v == nil {
		return nil
	}
	b := []byte{'['}
	for i, f := range v {
		if i > 0 {
			b = append(b, ',')
		}
		b = strconv.AppendFloat(b, float64(f), 'g', -1, 32)
	}
	s := string(append(b, ']'))
	return &s
}
`},
	"JSONDecimal": {imports: []string{"encoding/json"}, src: `// JSONDecimal is the digits of a numeric inside a JSON document: a number there, or the text "NaN",
// "Infinity" or "-Infinity", as Postgres writes them.
type JSONDecimal string

func (d *JSONDecimal) UnmarshalJSON(b []byte) error {
	var n json.Number
	if json.Unmarshal(b, &n) == nil {
		*d = JSONDecimal(n)
		return nil
	}
	return json.Unmarshal(b, (*string)(d))
}

func (d JSONDecimal) MarshalJSON() ([]byte, error) {
	switch d {
	case "NaN", "Infinity", "-Infinity":
		return json.Marshal(string(d))
	}
	return json.Marshal(json.Number(d))
}
`},
	"JSONTime": {imports: []string{"encoding/json", "fmt", "regexp", "strconv", "strings", "time"}, src: jsonTimeHelper},
	"reyloOrEmpty": {src: `// reyloOrEmpty is s, or an empty slice for nil, which a parameter that takes no null binds as empty.
func reyloOrEmpty[S ~[]E, E any](s S) S {
	if s == nil {
		return S{}
	}
	return s
}
`},
	"reyloParseSet": {imports: []string{"strings"}, needs: []string{"reyloText"}, src: `// reyloParseSet reads MySQL's SET, its members joined by commas.
func reyloParseSet[S ~[]E, E ~string](src any) (S, error) {
	s, err := reyloText(src)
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
	"reyloParseSQLServerUUID": {imports: []string{"fmt", googleUUID}, src: `// reyloParseSQLServerUUID reads a UUID: SQL Server's driver gives a uniqueidentifier's 16 bytes in SQL Server's
// order, its first three groups little-endian, as it does unless its DSN sets guid conversion.
func reyloParseSQLServerUUID(src any) (uuid.UUID, error) {
	var u uuid.UUID
	switch v := src.(type) {
	case []byte:
		if len(v) == 16 {
			copy(u[:], v)
			u[0], u[1], u[2], u[3] = u[3], u[2], u[1], u[0]
			u[4], u[5] = u[5], u[4]
			u[6], u[7] = u[7], u[6]
			return u, nil
		}
		err := u.UnmarshalText(v)
		return u, err
	case string:
		err := u.UnmarshalText([]byte(v))
		return u, err
	}
	return u, fmt.Errorf("reylo: the driver gave %T where a UUID was expected", src)
}
`},
	"reyloUUIDArg": {imports: []string{googleUUID}, src: `// reyloUUIDArg binds a UUID as its text, which SQL Server reads into a uniqueidentifier, or nil for a nil
// pointer, which go-mssqldb binds as no type at all.
func reyloUUIDArg[T uuid.UUID | *uuid.UUID](v T) any {
	switch v := any(v).(type) {
	case uuid.UUID:
		return v.String()
	case *uuid.UUID:
		if v != nil {
			return v.String()
		}
	}
	return nil
}
`},
	"reyloDeclared": {imports: []string{"database/sql", "fmt", "strings"}, src: `// reyloParam is a parameter's value and the type SQL Server is told it has.
type reyloParam struct {
	typ   string
	value any
}

// reyloDeclared is the arguments of sp_executesql for a statement, whose @types declares each parameter as
// the type the statement gives it. go-mssqldb would declare the type of its Go value: a varchar column
// compared with an nvarchar can match other rows, and reads every row to find them.
func reyloDeclared(statement string, params ...reyloParam) []any {
	types := make([]string, len(params))
	args := []any{sql.Named("statement", statement), nil}
	for i, p := range params {
		name := fmt.Sprintf("p_%d", i+1)
		types[i] = "@" + name + " " + p.typ
		args = append(args, sql.Named(name, p.value))
	}
	args[1] = sql.Named("types", strings.Join(types, ", "))
	return args
}
`},
	"reyloSized": {imports: []string{"fmt"}, needs: []string{"reyloDeclared"}, src: `// reyloSized declares a value of a type that holds up to n, 0 for no bound: as its max where the value is
// longer, which SQL Server would otherwise cut to n without an error. An empty one is a max too, as
// go-mssqldb declares it, since what it is joined to is then not cut at 8000 bytes.
func reyloSized(typ string, n, length int, value any) reyloParam {
	if n == 0 || length == 0 || length > n {
		return reyloParam{typ + "(max)", value}
	}
	return reyloParam{fmt.Sprintf("%s(%d)", typ, n), value}
}
`},
	"reyloVarBinary": {needs: []string{"reyloSized"}, src: `// reyloVarBinary declares bytes of a column that holds up to n.
func reyloVarBinary(n int, v []byte) reyloParam { return reyloSized("varbinary", n, len(v), v) }
`},
	"reyloNVarChar": {imports: []string{"unicode/utf16"}, needs: []string{"reyloSized"}, src: `// reyloNVarChar declares text of a column that holds up to n UTF-16 code units.
func reyloNVarChar(n int, v *string) reyloParam {
	if v == nil {
		return reyloSized("nvarchar", n, 0, nil)
	}
	length := 0
	for _, r := range *v {
		length += utf16.RuneLen(r)
	}
	return reyloSized("nvarchar", n, length, *v)
}
`},
	"reyloDecimal": {imports: []string{"fmt", "strings"}, needs: []string{"reyloNVarChar"}, src: `// reyloDecimal declares a decimal as the type the statement gives it, which holds whole digits before the
// point and scale after it. For one that type would round or refuse, it is widened to hold the value, so
// that it is compared as the number it is, with a digit to spare, which round() may carry into.
func reyloDecimal(typ string, whole, scale int, v *string) reyloParam {
	if v == nil {
		return reyloParam{typ, nil}
	}
	before, after, _ := strings.Cut(strings.TrimLeft(strings.Trim(*v, " "), "+-"), ".")
	before, after = strings.TrimLeft(before, "0"), strings.TrimRight(after, "0")
	if len(before)+len(after) > 38 || strings.Trim(before+after, "0123456789") != "" {
		return reyloNVarChar(4000, v)
	}
	if len(before) > whole || len(after) > scale {
		scale = max(len(after), min(scale, 37-len(before)))
		typ = fmt.Sprintf("decimal(%d, %d)", min(max(len(before), whole)+1+scale, 38), scale)
	}
	return reyloParam{typ, *v}
}
`},
	"reyloVarChar": {imports: []string{"unicode/utf8"}, needs: []string{"reyloNVarChar"}, src: `// reyloVarChar declares text of a column that holds up to n bytes. Text past ASCII goes as an nvarchar,
// since a varchar parameter is in the database's code page, which may not be the column's.
func reyloVarChar(n int, v *string) reyloParam {
	if v == nil {
		return reyloSized("varchar", n, 0, nil)
	}
	for i := range len(*v) {
		if (*v)[i] >= utf8.RuneSelf {
			return reyloNVarChar(4000, v)
		}
	}
	if len(*v) > 4000 {
		// What a varchar(8000) is added to is cut at 8000 bytes without an error, and a varchar(max)'s isn't.
		n = 0
	}
	return reyloSized("varchar", n, len(*v), *v)
}
`},
	"reyloDateTime": {imports: []string{"time"}, needs: []string{"reyloDeclared"}, src: `// reyloDateTime declares a date, a datetime or a smalldatetime, whose value reyloWallClockArg gives: as a
// datetime2 where the type doesn't hold the value, which SQL Server would otherwise round to one it does,
// or refuse.
func reyloDateTime(typ string, v any) reyloParam {
	t, ok := v.(time.Time)
	if !ok {
		return reyloParam{typ, v}
	}
	held := false
	switch {
	case t.Year() > 9999:
		// go-mssqldb sends the last instant of 9999 for it.
	case typ == "date":
		held = t.Equal(t.Truncate(24 * time.Hour))
	case typ == "datetime":
		// Its ticks are 1/300 of a second, which go-mssqldb reads to the millisecond: .000, .003 and .007.
		tick := t.Nanosecond() / 1e6 % 10
		held = t.Year() >= 1753 && t.Nanosecond()%1e6 == 0 && (tick == 0 || tick == 3 || tick == 7)
	case typ == "smalldatetime":
		held = t.Year() >= 1900 && t.Before(time.Date(2079, 6, 7, 0, 0, 0, 0, time.UTC)) && t.Equal(t.Truncate(time.Minute))
	}
	if !held {
		typ = "datetime2"
	}
	return reyloParam{typ, t}
}
`},
	"JSONOptional": {imports: []string{"encoding/json"}, src: `// JSONOptional is a key a JSON object may leave out, and may hold null for. Its zero value is a key left
// out, and one with a Value holds it, whatever Null says.
type JSONOptional[T any] struct {
	Value *T
	Null  bool
}

func (o *JSONOptional[T]) UnmarshalJSON(b []byte) error {
	*o = JSONOptional[T]{Null: string(b) == "null"}
	if o.Null {
		return nil
	}
	return json.Unmarshal(b, &o.Value)
}

func (o JSONOptional[T]) MarshalJSON() ([]byte, error) { return json.Marshal(o.Value) }
`},
	"JSONInt": {imports: []string{"encoding/json", "fmt", "strconv", "strings"}, src: `// JSONInt is an integer inside a JSON document that a JSON Schema calls one, which may be written 1.0 or
// 1e3. One past 64 bits is an error.
type JSONInt int64

func (n *JSONInt) UnmarshalJSON(b []byte) error {
	if json.Unmarshal(b, (*int64)(n)) == nil {
		return nil
	}
	// The digits, and how many zeros follow them.
	number, exponent, _ := strings.Cut(strings.ToLower(string(b)), "e")
	whole, fraction, _ := strings.Cut(number, ".")
	zeros := -len(fraction)
	if exponent != "" {
		e, err := strconv.Atoi(exponent)
		if err != nil {
			return fmt.Errorf("reylo: %s is no 64-bit integer", b)
		}
		zeros += e
	}
	digits := strings.TrimRight(whole+fraction, "0")
	zeros += len(whole+fraction) - len(digits)
	switch {
	case digits == "" || digits == "-":
		*n = 0
		return nil
	case zeros >= 0 && zeros < 20:
		if v, err := strconv.ParseInt(digits+strings.Repeat("0", zeros), 10, 64); err == nil {
			*n = JSONInt(v)
			return nil
		}
	}
	return fmt.Errorf("reylo: %s is no 64-bit integer", b)
}
`},
	"JSONFloat": {imports: []string{"encoding/json", "errors", "fmt", "math", "strconv"}, src: `// JSONFloat is a float inside a JSON document: a number, which may be past float64's range where
// SQLite writes an infinity, or the text "NaN", "Infinity" or "-Infinity", as Postgres writes them.
type JSONFloat float64

func (f *JSONFloat) UnmarshalJSON(b []byte) error {
	var s string
	if json.Unmarshal(b, &s) == nil {
		switch s {
		case "NaN":
			*f = JSONFloat(math.NaN())
		case "Infinity":
			*f = JSONFloat(math.Inf(1))
		case "-Infinity":
			*f = JSONFloat(math.Inf(-1))
		default:
			return fmt.Errorf("reylo: %q is no float", s)
		}
		return nil
	}
	v, err := strconv.ParseFloat(string(b), 64)
	if err != nil && !errors.Is(err, strconv.ErrRange) {
		return err
	}
	*f = JSONFloat(v)
	return nil
}

func (f JSONFloat) MarshalJSON() ([]byte, error) {
	switch v := float64(f); {
	case math.IsNaN(v):
		return []byte(` + "`" + `"NaN"` + "`" + `), nil
	case math.IsInf(v, 1):
		return []byte(` + "`" + `"Infinity"` + "`" + `), nil
	case math.IsInf(v, -1):
		return []byte(` + "`" + `"-Infinity"` + "`" + `), nil
	}
	return json.Marshal(float64(f))
}
`},
}

// rowsHelper finds the order the database a statement runs on has a composite's fields in.
const rowsHelper = `// reyloRows names the composite types among a statement's parameters and columns. pgx hands it the
// connection the statement runs on, which it asks once how its database orders their fields. Postgres reads
// and sends those by position alone, and another database may order them otherwise than the one this code
// was generated on: a table made by migrations often does.
type reyloRows []string

func (labels reyloRows) RewriteQuery(ctx context.Context, conn *pgx.Conn, sql string, args []any) (string, []any, error) {
	db, err := reyloAsk(ctx, conn, labels)
	if err != nil {
		return "", nil, err
	}
	args = slices.Clone(args)
	for i, arg := range args {
		if row, ok := arg.(reyloRow); ok {
			if args[i], err = row.on(db); err != nil {
				return "", nil, err
			}
		}
	}
	return sql, args, nil
}

// reyloComposite is a composite type as the database this code was generated on has it.
type reyloComposite struct {
	schema, name string
	fields       []string
	inner        map[string]string // the composite type each field holds, by the field's name
}

// reyloDatabase is what a connection's database says of the composite types this package uses, nil for a
// connection that is no real one.
type reyloDatabase struct {
	asked  map[string]bool   // the names it was asked for
	types  map[uint32]reyloType
	orders map[string]uint32 // the type each composite is written in the order of, 0 for as it was generated
}

// reyloType is a type in the database: the one its values are made of (an array's elements, a domain's
// base), 0 for none, and a composite's fields in order.
type reyloType struct {
	Schema, Name string
	Of           uint32
	Names        []string
	Types        []uint32
}

// reyloTypesSQL is every composite type of the names given, or domain over one, in any schema, and every
// type their fields lead to.
const reyloTypesSQL = "with recursive t(oid) as (" +
	"select oid from pg_catalog.pg_type where typtype in ('c', 'd') and typname = any($1::name[]) " +
	"union " +
	"select n.oid from t join pg_catalog.pg_type p on p.oid = t.oid cross join lateral (" +
	"select a.atttypid from pg_catalog.pg_attribute a where p.typrelid <> 0 and a.attrelid = p.typrelid and a.attnum > 0 and not a.attisdropped " +
	"union all select p.typbasetype union all select p.typelem union all select p.typarray) n(oid) where n.oid >= 10000) " +
	"select p.oid, n.nspname::text, p.typname::text, coalesce(nullif(p.typbasetype, 0), p.typelem), " +
	"array(select a.attname::text from pg_catalog.pg_attribute a where p.typrelid <> 0 and a.attrelid = p.typrelid and a.attnum > 0 and not a.attisdropped order by a.attnum), " +
	"array(select a.atttypid from pg_catalog.pg_attribute a where p.typrelid <> 0 and a.attrelid = p.typrelid and a.attnum > 0 and not a.attisdropped order by a.attnum) " +
	"from t join pg_catalog.pg_type p on p.oid = t.oid join pg_catalog.pg_namespace n on n.oid = p.typnamespace"

// reyloKey is what a connection keeps its reyloDatabase under, this package's own.
var reyloKey = reflect.TypeFor[reyloDatabase]().PkgPath()

// reyloAsk is what conn's database says of the types labels name, asked where conn has not said it yet.
func reyloAsk(ctx context.Context, conn *pgx.Conn, labels []string) (*reyloDatabase, error) {
	if conn == nil {
		return nil, nil
	}
	data := conn.PgConn().CustomData()
	db, ok := data[reyloKey].(*reyloDatabase)
	if !ok {
		db = &reyloDatabase{map[string]bool{}, map[uint32]reyloType{}, map[string]uint32{}}
		data[reyloKey] = db
	}
	var names []string
	for _, label := range labels {
		if name := reyloComposites[label].name; !db.asked[name] {
			names = append(names, name)
		}
	}
	if len(names) == 0 {
		return db, nil
	}
	// One round trip, and no statement left prepared.
	mode := pgx.QueryExecModeExec
	if conn.Config().DefaultQueryExecMode == pgx.QueryExecModeSimpleProtocol {
		mode = pgx.QueryExecModeSimpleProtocol
	}
	rows, err := conn.Query(ctx, reyloTypesSQL, mode, names)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	types := map[uint32]reyloType{}
	for rows.Next() {
		var oid uint32
		var t reyloType
		if err := rows.Scan(&oid, &t.Schema, &t.Name, &t.Of, &t.Names, &t.Types); err != nil {
			return nil, err
		}
		types[oid] = t
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}
	if len(db.asked) == 0 {
		clear(db.types)
	}
	// An order is only as new as the types it was worked out from.
	clear(db.orders)
	maps.Copy(db.types, types)
	for _, name := range names {
		db.asked[name] = true
	}
	return db, nil
}

// forget has the next statement ask again.
func (db *reyloDatabase) forget() {
	if db != nil {
		clear(db.asked)
	}
}

// composite is the composite type oid is, or its values are made of, with no fields where it is none.
func (db *reyloDatabase) composite(oid uint32) reyloType {
	t := db.types[oid]
	for len(t.Names) == 0 && t.Of != 0 {
		t = db.types[t.Of]
	}
	return t
}

// order is the type whose order a composite is written in: 0, as this code was generated, while the type
// it was generated from still has that order, else the one every type of its name with its fields has, in any
// schema, since a search_path may find another than its own. Two orders are an error.
func (db *reyloDatabase) order(label string) (uint32, error) {
	if oid, ok := db.orders[label]; ok {
		return oid, nil
	}
	found, err := db.find(label)
	if err != nil {
		return 0, err
	}
	orders := slices.Sorted(maps.Keys(found))
	oid, built := found[reyloBuilt(label)]
	switch own := reyloComposites[label]; {
	case built && db.types[oid].Schema == own.schema:
		oid = 0
	case len(orders) > 1:
		return 0, fmt.Errorf("which Postgres reads by its fields' order, and this database has types named %s that order them differently: %s. Give them one order, or pass the value as JSON, read by its fields' names with jsonb_populate_record(null::%s, ...)", own.name, strings.Join(orders, " and "), label)
	default:
		oid = found[orders[0]]
	}
	db.orders[label] = oid
	return oid, nil
}

// find is each order the types of a composite's name have its fields in, with a type that does, its own
// where that is one. None, and its own having other fields now, are errors.
func (db *reyloDatabase) find(label string) (map[string]uint32, error) {
	own, found, others, changed := reyloComposites[label], map[string]uint32{}, "", false
	for _, oid := range slices.Sorted(maps.Keys(db.types)) {
		t := db.types[oid]
		if t.Name != own.name || len(db.composite(oid).Names) == 0 {
			continue
		}
		order, same := db.fields(label, oid)
		if _, ok := found[order]; same && (!ok || t.Schema == own.schema) {
			found[order] = oid
		}
		if !same && !changed {
			others, changed = order, t.Schema == own.schema
		}
	}
	switch {
	case changed || len(found) == 0 && others != "":
		return nil, fmt.Errorf("whose fields were %s when this code was generated and are %s in this database: run reylo generate again on its schema", reyloBuilt(label), others)
	case len(found) == 0:
		return nil, fmt.Errorf("and this database has no type named %s: run reylo generate again on its schema", own.name)
	}
	return found, nil
}

// fields is the order of the type oid's fields, in words, and whether they are those of label.
func (db *reyloDatabase) fields(label string, oid uint32) (string, bool) {
	t, own := db.composite(oid), reyloComposites[label]
	same, words := len(t.Names) == len(own.fields), make([]string, len(t.Names))
	for i, name := range t.Names {
		words[i] = name
		same = same && slices.Contains(own.fields, name)
		if inner := own.inner[name]; inner != "" {
			order, ok := db.fields(inner, t.Types[i])
			words[i], same = name+" "+order, same && ok
		}
	}
	return "(" + strings.Join(words, ", ") + ")", same
}

// reyloBuilt is the order this code was generated with, in words.
func reyloBuilt(label string) string {
	own := reyloComposites[label]
	words := slices.Clone(own.fields)
	for i, name := range words {
		if inner := own.inner[name]; inner != "" {
			words[i] = name + " " + reyloBuilt(inner)
		}
	}
	return "(" + strings.Join(words, ", ") + ")"
}

// reyloRow is a parameter that is a composite or an array of them, as its text, or a row parameter with
// members that are, as its JSON.
type reyloRow struct {
	parameter string
	value     any
	labels    []string
}

// on is the value as db reads it.
func (r reyloRow) on(db *reyloDatabase) (any, error) {
	if db == nil {
		return r.value, nil
	}
	for _, label := range r.labels {
		var oid uint32
		text, ordered := r.value.(*string)
		var err error
		if ordered {
			oid, err = db.order(label)
		} else {
			// JSON has each field by its name, which the type must still have.
			_, err = db.find(label)
		}
		if err != nil {
			db.forget()
			return nil, fmt.Errorf("%s is %s, %w", r.parameter, label, err)
		}
		if ordered && text != nil && oid != 0 {
			return db.ordered(label, oid, *text)
		}
	}
	return r.value, nil
}

// ordered puts the fields of a composite's text, or of each in an array's, in the order the type oid has.
func (db *reyloDatabase) ordered(label string, oid uint32, text string) (*string, error) {
	t, own := db.composite(oid), reyloComposites[label]
	if len(t.Names) == 0 {
		return &text, nil
	}
	if strings.HasPrefix(text, "{") {
		elements, err := reyloElements(pgtype.TextFormatCode, []byte(text))
		if err != nil {
			return nil, err
		}
		parts := make([]*string, len(elements))
		for i, element := range elements {
			if element != nil {
				if parts[i], err = db.ordered(label, oid, string(element)); err != nil {
					return nil, err
				}
			}
		}
		return reyloTextOf[[]*string]("_text")(parts)
	}
	parts := make([]func() (*string, error), len(t.Names))
	record := pgtype.NewCompositeTextScanner(nil, []byte(text))
	for i := 0; record.Next(); i++ {
		j := slices.Index(t.Names, own.fields[i])
		part, inner := (*string)(nil), own.inner[own.fields[i]]
		if b := record.Bytes(); b != nil {
			s := string(b)
			part = &s
		}
		parts[j] = func() (*string, error) {
			if part == nil || inner == "" {
				return part, nil
			}
			return db.ordered(inner, t.Types[j], *part)
		}
	}
	if err := record.Err(); err != nil {
		return nil, err
	}
	return reyloWriteRecord(parts...)
}

// reyloAt is where a value comes from: a connection's database, and the type it has there.
type reyloAt struct {
	db  *reyloDatabase
	oid uint32
}

// reyloColumn is where the values of a row's column of that name come from.
func reyloColumn(row pgx.CollectableRow, name string) (at reyloAt) {
	rows, ok := row.(interface{ Conn() *pgx.Conn })
	if !ok || rows.Conn() == nil {
		return at
	}
	if at.db, ok = rows.Conn().PgConn().CustomData()[reyloKey].(*reyloDatabase); !ok {
		// As for a pgx.Batch sent a second time, on another connection.
		at.db = &reyloDatabase{}
	}
	for _, f := range row.FieldDescriptions() {
		if f.Name == name {
			at.oid = f.DataTypeOID
		}
	}
	return at
}

// field is where the values of a composite's field of that name come from.
func (at reyloAt) field(name string) reyloAt {
	if at.db == nil {
		return at
	}
	t := at.db.composite(at.oid)
	at.oid = 0
	if i := slices.Index(t.Names, name); i >= 0 {
		at.oid = t.Types[i]
	}
	return at
}
`

// jsonTimeHelper is JSONTime's source, whose pattern is the engine's for a timestamptz's text.
var jsonTimeHelper = `// JSONTime is a timestamptz inside a JSON document Postgres builds or reads. It reads every instant
// Postgres writes there, an offset with seconds, a BC date and a year past 9999 among them, which
// RFC 3339 doesn't hold, and writes one in UTC to the microsecond, as pgx binds a time.Time, which
// Postgres reads back exactly. As in a column, infinity has no time.Time.
type JSONTime struct{ time.Time }

var reyloPostgresInstant = regexp.MustCompile(` + strconv.Quote(postgresInstantText) + `)

func (t *JSONTime) UnmarshalJSON(b []byte) error {
	if string(b) == "null" {
		return nil
	}
	var s string
	if err := json.Unmarshal(b, &s); err != nil {
		return err
	}
	m := reyloPostgresInstant.FindStringSubmatch(s)
	if m == nil {
		return fmt.Errorf("reylo: %q is no instant a time.Time holds", s)
	}
	n := func(digits string) int {
		v, _ := strconv.Atoi(digits)
		return v
	}
	// The month and the day stand after the year, whose digits vary, and the zone after the fraction.
	date, clock, _ := strings.Cut(s, "T")
	y := len(date) - 6
	year := n(date[:y])
	if m[3] != "" {
		year = 1 - year
	}
	zone := clock[8+len(m[1]):]
	hours, minutes, _ := strings.Cut(zone[1:], ":")
	offset := (n(hours)*60+n(minutes[:2]))*60 + n(strings.TrimPrefix(m[2], ":"))
	if zone[0] == '-' {
		offset = -offset
	}
	nanos := n((strings.TrimPrefix(m[1], ".") + "000000000")[:9])
	t.Time = time.Date(year, time.Month(n(date[y+1:y+3])), n(date[y+4:]), n(clock[:2]), n(clock[3:5]), n(clock[6:8]), nanos, time.FixedZone("", offset))
	return nil
}

func (t JSONTime) MarshalJSON() ([]byte, error) {
	u, bc := t.UTC().Truncate(time.Microsecond), ""
	year := u.Year()
	if year <= 0 {
		year, bc = 1-year, " BC"
	}
	return json.Marshal(fmt.Sprintf("%04d-%s%s", year, u.Format("01-02T15:04:05.999999-07:00"), bc))
}
`

// usedHelpers is every helper a package's statements use, with the ones those call, in order, and
// the imports they need.
func usedHelpers(p *pkg) ([]string, map[string]bool, error) {
	used := map[string]bool{}
	var add func(string)
	add = func(name string) {
		if used[name] {
			return
		}
		used[name] = true
		for _, n := range helpers[name].needs {
			add(n)
		}
	}
	for name := range p.uses {
		if _, ok := helpers[name]; !ok {
			return nil, nil, fmt.Errorf("reylo.go has no helper %s", name)
		}
		add(name)
	}
	names := make([]string, 0, len(used))
	imports := map[string]bool{}
	for name := range used {
		names = append(names, name)
		for _, imp := range helpers[name].imports {
			if imp == googleUUID {
				// Each package's UUID is a uuid.UUID, with the methods the helpers call.
				imp, _ = splitType(p.codec(&Type{Kind: "uuid"}))
			}
			imports[imp] = true
		}
	}
	sort.Strings(names)
	return names, imports, nil
}
