package gen

import (
	"fmt"
	"sort"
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
			return nil, fmt.Errorf("two columns are named %q: alias one", column)
		}
		placed[i], found[j] = targets[j], true
	}
	if j := slices.Index(found, false); j >= 0 {
		return nil, fmt.Errorf("no column is named %q: run reylo generate:go again on this database's schema", names[j])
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
			return fmt.Errorf("NULL read into %T, a column inferred never to be NULL", *dst)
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
			return v, fmt.Errorf("the driver gave the zero time, which may be text it can't read as a date: cast the column to blob in the statement to see it")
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
		return time.Time{}, fmt.Errorf("can't read %q as a date", v)
	}
	return time.Time{}, fmt.Errorf("a column declared a date holds %v, a %T: cast it in the statement to what it holds", src, src)
}
`},
	"reyloSQLiteCivilDate": {imports: []string{civilPath, "fmt"}, needs: []string{"reyloSQLiteTime"}, src: `// reyloSQLiteCivilDate reads a column declared a date. A time at another offset than UTC's is a date where
// it is midnight there: at any other hour the driver may have moved it, as under mattn/go-sqlite3's _loc.
func reyloSQLiteCivilDate(src any) (civil.Date, error) {
	t, err := reyloSQLiteTime(src)
	if _, offset := t.Zone(); err == nil && offset != 0 && civil.TimeOf(t) != (civil.Time{}) {
		err = fmt.Errorf("%v is at an offset from UTC, which a civil.Date can't hold", t)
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
		err = fmt.Errorf("%v is at an offset from UTC, which a civil.DateTime can't hold", t)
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
		return v, fmt.Errorf("the column holds %v, a %T where %T was expected", src, src, v)
	}
	return v, nil
}
`},
	"reyloSQLiteBool": {imports: []string{"fmt"}, src: `// reyloSQLiteBool reads a column declared BOOLEAN, which SQLite stores as an integer: 1 or 0. Any other
// is no truth value, though mattn/go-sqlite3 gives one for it: true for a number above 0.
func reyloSQLiteBool(src any) (bool, error) {
	switch v := src.(type) {
	case bool:
		return v, nil
	case int64:
		if v == 0 || v == 1 {
			return v == 1, nil
		}
		return false, fmt.Errorf("%d is no BOOLEAN, which is 1 or 0", v)
	}
	return false, fmt.Errorf("the driver gave %T where a BOOLEAN was expected", src)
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
		err = fmt.Errorf("%q is no UUID", s)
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
		return nil, fmt.Errorf("the driver gave %T where a BLOB was expected", src)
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
	return "", fmt.Errorf("the driver gave %T where text was expected", src)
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
	return time.Time{}, fmt.Errorf("can't read %q as a time", s)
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
	"reyloPostgresYears": {imports: []string{"fmt", "time", pgtypePath}, needs: []string{"reyloUnwritten"}, src: `// reyloPostgresYears is a date or a time as pgx takes it, or an error for a year past the last Postgres has, or before
// its first, 4714 BC. pgx counts from the year 2000 in an integer, which another year overflows: it would send
// Go's last time as one in 1 BC.
func reyloPostgresYears(last int, v any) any {
	var t time.Time
	switch v := v.(type) {
	case time.Time:
		t = v
	case *time.Time:
		if v != nil {
			t = *v
		}
	case pgtype.Date:
		t = v.Time
	case *pgtype.Date:
		if v != nil {
			t = v.Time
		}
	case pgtype.Timestamp:
		t = v.Time
	case *pgtype.Timestamp:
		if v != nil {
			t = v.Time
		}
	case pgtype.Timestamptz:
		t = v.Time
	case *pgtype.Timestamptz:
		if v != nil {
			t = v.Time
		}
	}
	if year := t.UTC().Year(); year > last || year < -4713 {
		return reyloUnwritten{fmt.Errorf("the year %d is not one of Postgres's, from 4714 BC to %d", year, last)}
	}
	return v
}
`},
	"reyloOwnDay": {imports: []string{"time"}, src: `// reyloOwnDay binds a date as the value's own day, at midnight in UTC, or nil for a nil pointer.
func reyloOwnDay[T time.Time | *time.Time](v T) any {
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
	return time.Date(t.Year(), t.Month(), t.Day(), 0, 0, 0, 0, time.UTC)
}
`},
	"reyloYears": {imports: []string{"fmt", "time"}, needs: []string{"reyloUnwritten"}, src: `// reyloYears is a time as SQL Server takes it, or an error for a year it doesn't have, there or in UTC: go-mssqldb
// would send the first or the last instant it does.
func reyloYears(v any) any {
	t, ok := v.(time.Time)
	if p, _ := v.(*time.Time); p != nil {
		t, ok = *p, true
	}
	if ok && (min(t.Year(), t.UTC().Year()) < 1 || max(t.Year(), t.UTC().Year()) > 9999) {
		return reyloUnwritten{fmt.Errorf("the year of %v is not from 1 to 9999, as SQL Server's are", t)}
	}
	return v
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
	"reyloCivilArg": {imports: []string{civilPath, "fmt", "time"}, needs: []string{"reyloUnwritten"}, src: `// reyloCivilArg binds a date or a time with no zone as its wall clock in UTC, as go-mssqldb takes it, or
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
		return reyloUnwritten{fmt.Errorf("%v is no %T", *v, *v)}
	}
	return at.In(time.UTC)
}
`},
	"reyloSQLiteNumber": {imports: []string{"encoding/json", "fmt", "math/big", "regexp", "strconv", "strings"}, src: `var reyloSQLiteNumberForm = regexp.MustCompile("^-?(0|[1-9][0-9]*)([.][0-9]+)?([eE][+-]?[0-9]+)?$")

// reyloSQLiteNumber is SQLite's integer or float that a number's text is, or an error where it has none: SQLite reads
// any other text as the number it begins with, "abc" as 0.
func reyloSQLiteNumber(v json.Number) (any, error) {
	text := string(v)
	if !reyloSQLiteNumberForm.MatchString(text) {
		return nil, fmt.Errorf("%q is no number", text)
	}
	if !strings.ContainsAny(text, ".eE") {
		n, err := strconv.ParseInt(text, 10, 64)
		if err != nil {
			return nil, fmt.Errorf("%s is past SQLite's integers, of 64 bits", text)
		}
		return n, nil
	}
	f, err := strconv.ParseFloat(text, 64)
	digits, power := reyloSQLiteDigits(text)
	if kept, at := reyloSQLiteDigits(strconv.FormatFloat(f, 'e', -1, 64)); err == nil && digits == kept && power == at || digits == "9" && power == 1000 {
		// The shortest text of its float, or 9e999, as SQLite writes an infinity in JSON.
		return f, nil
	}
	if err == nil && f != 0 {
		// SQLite writes a float in JSON with 17 digits, of which the last may be off, so that digit is no reason to refuse one.
		kept, at := reyloSQLiteDigits(strconv.FormatFloat(f, 'e', 16, 64))
		if len(digits) <= 17 && power == at {
			var numbers [2]int64
			for i, d := range [2]string{digits, kept} {
				numbers[i], _ = strconv.ParseInt((d + "0000000000000000")[:17], 10, 64)
			}
			if off := numbers[0] - numbers[1]; off > -10 && off < 10 {
				return f, nil
			}
		}
		if exact, ok := new(big.Rat).SetString(text); ok && exact.Cmp(new(big.Rat).SetFloat64(f)) == 0 {
			return f, nil
		}
	}
	return nil, fmt.Errorf("%s has more digits than SQLite's floats, of 64 bits", text)
}

// reyloSQLiteDigits is a number's digits and where its point stands, the same for every way to write it.
func reyloSQLiteDigits(text string) (string, int) {
	mantissa, exponent, _ := strings.Cut(strings.ToLower(strings.TrimPrefix(text, "-")), "e")
	whole, fraction, _ := strings.Cut(mantissa, ".")
	digits := strings.TrimLeft(whole+fraction, "0")
	if digits == "" {
		return "", 0
	}
	power, _ := strconv.Atoi(exponent)
	return strings.TrimRight(digits, "0"), power + len(digits) - len(fraction)
}
`},
	"reyloSQLiteNumberArg": {imports: []string{"encoding/json"}, needs: []string{"reyloSQLiteNumber", "reyloUnwritten"}, src: `// reyloSQLiteNumberArg binds a number as the integer or the float it is, or nil for a nil pointer.
func reyloSQLiteNumberArg(v *json.Number) any {
	if v == nil {
		return nil
	}
	n, err := reyloSQLiteNumber(*v)
	if err != nil {
		return reyloUnwritten{err}
	}
	return n
}
`},
	"reyloSQLiteNumberMember": {imports: []string{"encoding/json"}, needs: []string{"reyloSQLiteNumber", "reyloUnwritten"}, src: `// reyloSQLiteNumberMember is a number as a row's JSON has it, where 1.0 is a float.
func reyloSQLiteNumberMember(v *json.Number) any {
	if v == nil {
		return nil
	}
	if _, err := reyloSQLiteNumber(*v); err != nil {
		return reyloUnwritten{err}
	}
	return *v
}
`},
	"reyloParseNumber": {imports: []string{"encoding/json", "fmt", "math", "strconv", "strings"}, src: `// reyloParseNumber reads an integer or a float, whose text has a point or an exponent, as SQLite writes one.
func reyloParseNumber(src any) (json.Number, error) {
	switch v := src.(type) {
	case int64:
		return json.Number(strconv.FormatInt(v, 10)), nil
	case float64:
		switch {
		case math.IsInf(v, 1):
			return "9e999", nil
		case math.IsInf(v, -1):
			return "-9e999", nil
		}
		text := strconv.FormatFloat(v, 'g', -1, 64)
		if !strings.ContainsAny(text, ".e") {
			text += ".0"
		}
		return json.Number(text), nil
	}
	return "", fmt.Errorf("can't read %T as a number", src)
}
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
		return 0, fmt.Errorf("can't read %q as a TIME", s)
	}
	var d time.Duration
	for i, unit := range []time.Duration{time.Hour, time.Minute, time.Second} {
		n, err := strconv.ParseInt(parts[i], 10, 64)
		if err != nil {
			return 0, fmt.Errorf("can't read %q as a TIME", s)
		}
		d += time.Duration(n) * unit
	}
	if frac != "" {
		n, err := strconv.ParseInt((frac + "000000000")[:9], 10, 64)
		if err != nil {
			return 0, fmt.Errorf("can't read %q as a TIME", s)
		}
		d += time.Duration(n)
	}
	if strings.HasPrefix(s, "-") {
		d = -d
	}
	return d, nil
}
`},
	"reyloYear": {imports: []string{"fmt"}, needs: []string{"reyloUnwritten"}, src: `// reyloYear binds a YEAR, or nil for a nil pointer. MySQL takes 26 for 2026, and a cast makes 1900 a null.
func reyloYear(v *int16) any {
	if v == nil {
		return nil
	}
	if *v != 0 && (*v < 1901 || *v > 2155) {
		return reyloUnwritten{fmt.Errorf("%d is no YEAR of MySQL's, which is 0 or from 1901 to 2155", *v)}
	}
	return *v
}
`},
	"reyloMySQLTimeArg": {imports: []string{"fmt", "math", "time"}, needs: []string{"reyloUnwritten"}, src: `// reyloMySQLTimeArg writes a duration as MySQL's TIME, [-]H:MM:SS.ffffff, cut to digits of a second, 6 where its
// type keeps no fewer, or nil for a nil pointer.
func reyloMySQLTimeArg[T time.Duration | *time.Duration](digits int, v T) any {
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
	const most = 838*time.Hour + 59*time.Minute + 59*time.Second
	d = d.Truncate(time.Duration(math.Pow10(9 - digits)))
	if d > most || d < -most {
		// MySQL makes a longer one the longest it holds.
		return reyloUnwritten{fmt.Errorf("%v is longer than MySQL's TIME, whose most is 838:59:59", d)}
	}
	sign := ""
	if d < 0 {
		sign, d = "-", -d
	}
	return fmt.Sprintf("%s%d:%02d:%02d.%06d", sign, d/time.Hour, d/time.Minute%60, d/time.Second%60, d%time.Second/time.Microsecond)
}
`},
	"reyloParseRaw": {imports: []string{"encoding/json"}, needs: []string{"reyloText"}, src: `// reyloParseRaw reads a JSON document as it is, in a copy of the driver's bytes.
func reyloParseRaw(src any) (json.RawMessage, error) {
	s, err := reyloText(src)
	return json.RawMessage(s), err
}
`},
	"reyloIsJSON": {imports: []string{"encoding/json", "errors", "unicode/utf8"}, src: `// reyloIsJSON is why a document isn't JSON, which SQL Server and SQLite may keep as it is.
func reyloIsJSON(v json.RawMessage) error {
	if !utf8.Valid(v) {
		return errors.New("it isn't valid UTF-8")
	}
	if !json.Valid(v) {
		return errors.New("it isn't JSON")
	}
	return nil
}
`},
	"reyloRawArg": {imports: []string{"encoding/json"}, needs: []string{"reyloIsJSON", "reyloUnwritten"}, src: `// reyloRawArg binds a JSON document that takes no SQL NULL as its text: JSON's null for nil.
func reyloRawArg(v json.RawMessage) any {
	if v == nil {
		return "null"
	}
	if err := reyloIsJSON(v); err != nil {
		return reyloUnwritten{err}
	}
	return string(v)
}
`},
	"reyloRawOrNull": {imports: []string{"encoding/json"}, needs: []string{"reyloIsJSON", "reyloUnwritten"}, src: `// reyloRawOrNull binds a JSON document as its text, or SQL NULL for nil.
func reyloRawOrNull(v json.RawMessage) any {
	if v == nil {
		return nil
	}
	if err := reyloIsJSON(v); err != nil {
		return reyloUnwritten{err}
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
	"reyloHeld": {imports: []string{"encoding/json"}, needs: []string{"checks/schema", "reyloUnwritten"}, src: `// reyloHeld is a JSON parameter's text once its cast's schema takes it, or why it doesn't. A null stays one.
func reyloHeld(schema func() *reyloSchema, arg any) any {
	text, ok := arg.(string)
	if raw, is := arg.(json.RawMessage); is {
		text, ok = string(raw), true
	}
	if !ok {
		return arg
	}
	text, err := schema().checked(text)
	if err != nil {
		return reyloUnwritten{err}
	}
	return text
}
`},
	"reyloGiven": {needs: []string{"checks/schema"}, src: `// reyloGiven is a JSON parameter's text, or the default its cast's schema gives it where it's nil.
func reyloGiven(schema func() *reyloSchema, arg any) any {
	if arg == nil {
		if text, ok := schema().given(); ok {
			return text
		}
	}
	return arg
}
`},
	"reyloHeldMember": {imports: []string{"encoding/json"}, needs: []string{"checks/schema", "reyloUnwritten", "reyloJSONArg", "reyloIsNil"}, src: `// reyloHeldMember is a row's JSON member once its cast's schema takes it, or why it doesn't.
func reyloHeldMember(schema func() *reyloSchema, v any) any {
	if _, unwritten := v.(reyloUnwritten); unwritten || reyloIsNil(v) {
		return v
	}
	arg := reyloJSONArg(v)
	text, ok := arg.(string)
	if !ok {
		return arg
	}
	text, err := schema().checked(text)
	if err != nil {
		return reyloUnwritten{err}
	}
	return json.RawMessage(text)
}
`},
	"reyloUnwritten": {imports: []string{"database/sql/driver"}, src: `// reyloUnwritten is a parameter that couldn't be written, or a member of one, which fails the statement.
type reyloUnwritten struct{ err error }

func (u reyloUnwritten) Value() (driver.Value, error) { return nil, u.err }

// GoString is how pgx names the value beside its error.
func (u reyloUnwritten) GoString() string { return "a value" }
`},
	"reyloNamed": {imports: []string{"fmt"}, needs: []string{"reyloUnwritten"}, src: `// reyloNamed is a parameter's value as it is sent, or an error that names the parameter.
func reyloNamed(parameter string, v any) any {
	if u, ok := v.(reyloUnwritten); ok {
		return reyloUnwritten{fmt.Errorf("%s: %w", parameter, u.err)}
	}
	return v
}
`},
	"reyloNotNull": {imports: []string{"errors"}, needs: []string{"reyloUnwritten"}, src: `// reyloNotNull is a value as it is sent, or an error where it isn't valid, which is a null, and none is taken.
func reyloNotNull(valid bool, v any) any {
	if _, ok := v.(reyloUnwritten); !ok && !valid {
		return reyloUnwritten{errors.New("it is null, and the statement takes no null for it")}
	}
	return v
}
`},
	"reyloListOf": {src: `// reyloListOf is the list a pointer holds, or nil for a nil one.
func reyloListOf[T any](list *[]T) []T {
	if list == nil {
		return nil
	}
	return *list
}
`},
	"reyloNoNulls": {imports: []string{"fmt"}, needs: []string{"reyloUnwritten"}, src: `// reyloNoNulls is a list as it is sent, or an error where it has a null at null, which is -1 for none.
func reyloNoNulls(null int, v any) any {
	if _, ok := v.(reyloUnwritten); !ok && null >= 0 {
		return reyloUnwritten{fmt.Errorf("element %d: it is null, and the statement takes no null for it", null+1)}
	}
	return v
}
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
				err = errors.New("it is null, and the statement takes no null for it")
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
	"reyloLeavingOut": {imports: []string{"fmt", "strings"}, needs: []string{"reyloDocument"}, src: `// reyloList is a part of an insert, from start to end, that has an entry for each member of its rows.
type reyloList struct {
	start, end int
	entries    []string
}

// reyloLeavingOut is an insert without the columns its rows leave out, which take their defaults. One insert writes
// every row, so a column left out of one is left out of all.
func reyloLeavingOut[T interface{ reyloAbsent() []reyloMember }](parameter, sql string, lists []reyloList, rows ...T) (string, error) {
	var first []reyloMember
	for i, row := range rows {
		members := row.reyloAbsent()
		if i == 0 {
			first = members
		}
		for j, m := range members {
			if m.absent != first[j].absent {
				here, there := "gives", "leaves it out"
				if m.absent {
					here, there = "leaves out", "gives it"
				}
				return "", fmt.Errorf("%s: row %d %s %s, and row 1 %s: MySQL writes one insert for every row, so give it in each or in none", parameter, i+1, here, m.name, there)
			}
		}
	}
	if first == nil {
		return sql, nil
	}
	for _, list := range lists {
		var kept []string
		for j, entry := range list.entries {
			if !first[j].absent {
				kept = append(kept, entry)
			}
		}
		if kept == nil {
			return "", fmt.Errorf("%s: every member is left out, so the insert would name no column: give one at least", parameter)
		}
		sql = sql[:list.start] + strings.Join(kept, ", ") + sql[list.end:]
	}
	return sql, nil
}
`},
	"reyloRowsArg": {imports: []string{"fmt"}, needs: []string{"reyloDocument"}, src: `// reyloRowsArg is a ::rows(…) parameter as its JSON, or nil for a null.
func reyloRowsArg[T interface{ reyloMembers() []reyloMember }](rows []T, nullable bool) any {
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
			return reyloUnwritten{fmt.Errorf("row %d: %w", i+1, err)}
		}
	}
	d.WriteByte(']')
	return d.String()
}
`},
	"reyloRowArg": {needs: []string{"reyloDocument"}, src: `// reyloRowArg is a ::row(…) parameter as its JSON, or nil for a null.
func reyloRowArg[T interface{ reyloMembers() []reyloMember }](row *T) any {
	if row == nil {
		return nil
	}
	d := reyloNewDocument()
	if err := d.object((*row).reyloMembers()); err != nil {
		return reyloUnwritten{err}
	}
	return d.String()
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
	"reyloObjectsIn": {imports: []string{"errors", pgtypePath}, needs: []string{"reyloDocument", "reyloShaped"}, src: `// reyloObjectsIn is an array of composites, of any dimensions, as a row's JSON has it, or nil for a null. JSON
// has no word for a lower bound but 1.
func reyloObjectsIn[T any](of func(T) any) func(pgtype.Array[T]) any {
	return func(a pgtype.Array[T]) any {
		if !a.Valid {
			return nil
		}
		if err := reyloShaped(a.Dims, len(a.Elements)); err != nil {
			return reyloUnwritten{err}
		}
		objects := make(reyloObjects, len(a.Elements))
		for i, v := range a.Elements {
			objects[i] = of(v)
		}
		for _, d := range a.Dims {
			if d.LowerBound != 1 {
				return reyloUnwritten{errors.New("an array of composites whose index starts elsewhere than at 1, which a row can't say")}
			}
		}
		for i := len(a.Dims) - 1; i > 0; i-- {
			var outer reyloObjects
			for n := int(a.Dims[i].Length); len(objects) > 0; objects = objects[n:] {
				outer = append(outer, objects[:n])
			}
			objects = outer
		}
		return objects
	}
}
`},
	"reyloElementsIn": {imports: []string{pgtypePath}, src: `// reyloElementsIn is the elements of the array a pointer holds, or none for a nil one.
func reyloElementsIn[T any](a *pgtype.Array[T]) []T {
	if a == nil {
		return nil
	}
	return a.Elements
}
`},
	"reyloSQLiteFloat": {imports: []string{"errors", "math"}, needs: []string{"reyloUnwritten"}, src: `// reyloSQLiteFloat is a float, or nil for a nil pointer. SQLite stores a NaN as NULL.
func reyloSQLiteFloat(v *float64) any {
	switch {
	case v == nil:
		return nil
	case math.IsNaN(*v):
		return reyloUnwritten{errors.New("SQLite holds no NaN")}
	}
	return *v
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
	"reyloEachPrepared": {imports: []string{"context", "database/sql", "iter"}, src: `// reyloEachPrepared is reyloEach for a statement that is prepared first.
func reyloEachPrepared[T any](ctx context.Context, db DBTX, query string, args []any, scan func(*sql.Rows) (T, error)) iter.Seq2[T, error] {
	return func(yield func(T, error) bool) {
		stmt, err := db.PrepareContext(ctx, query)
		if err != nil {
			var zero T
			yield(zero, err)
			return
		}
		defer stmt.Close()
		reyloEach(ctx, reyloPrepared{db, stmt}, query, args, scan)(yield)
	}
}

// reyloPrepared runs a statement in place of its text.
type reyloPrepared struct {
	DBTX
	stmt *sql.Stmt
}

func (p reyloPrepared) QueryContext(ctx context.Context, _ string, args ...any) (*sql.Rows, error) {
	return p.stmt.QueryContext(ctx, args...)
}
`},
	"reyloMySQLFloat": {imports: []string{"fmt", "math", "strconv"}, needs: []string{"reyloUnwritten"}, src: `// reyloMySQLFloat is a member's float as the text of its digits, which MySQL reads exactly: it reads some of JSON's
// numbers as the float beside theirs.
func reyloMySQLFloat[T float32 | float64](v *T) any {
	if v == nil {
		return nil
	}
	f, bits := float64(*v), 64
	if _, single := any(*v).(float32); single {
		bits = 32
	}
	if math.IsNaN(f) || math.IsInf(f, 0) {
		return reyloUnwritten{fmt.Errorf("MySQL holds no %v", f)}
	}
	return strconv.FormatFloat(f, 'g', -1, bits)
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
	"reyloFillMap": {src: `// reyloFillMap is a pointer to a map, an empty one where it points to nil, which is no null.
func reyloFillMap[M ~map[K]V, K comparable, V any](m *M) *M {
	if m != nil && *m == nil {
		return &M{}
	}
	return m
}
`},
	"reyloDayText": {imports: []string{"time"}, needs: []string{"reyloRealTime"}, src: `// reyloDayText binds a date as the text of the value's own day, or nil for a nil pointer.
func reyloDayText[T time.Time | *time.Time](v T) any {
	switch v := any(v).(type) {
	case time.Time:
		return reyloRealTime(v.Format(time.DateOnly))
	case *time.Time:
		if v != nil {
			return reyloRealTime(v.Format(time.DateOnly))
		}
	}
	return nil
}
`},
	"reyloTimeArg": {imports: []string{"math", "time"}, src: `// reyloTimeArg cuts a time to digits of a second, 6 where its type keeps no fewer, since MySQL rounds a finer one:
// 23:59:59.999999999 up to the next day. The driver writes it in the zone its DSN names, UTC by default.
func reyloTimeArg[T time.Time | *time.Time](digits int, v T) any {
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
	t = t.Truncate(time.Duration(math.Pow10(9 - digits)))
	if t.Equal(t.Truncate(15 * time.Minute)) {
		// It may be midnight where the DSN's zone is. The driver writes that as a date alone, which MySQL reads as the time
		// 00:20:26 where it takes a time of day, and the zero time as 0000-00-00. MySQL drops the nanosecond.
		t = t.Add(time.Nanosecond)
	}
	return t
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
	"reyloWriteObject": {imports: []string{"encoding/json", "fmt", "reflect", "strings"}, src: `// reyloWriteObject writes a struct's fields and the keys of rest as one JSON object.
func reyloWriteObject[V any](fields any, rest map[string]V) ([]byte, error) {
	b, err := json.Marshal(fields)
	if err != nil || len(rest) == 0 {
		return b, err
	}
	object := map[string]any{}
	for key, value := range rest {
		object[key] = value
	}
	for _, field := range reflect.VisibleFields(reflect.TypeOf(fields)) {
		tag := field.Tag.Get("json")
		key, _, _ := strings.Cut(tag, ",")
		if _, both := rest[key]; both && tag != "-" {
			return nil, fmt.Errorf("AdditionalProperties holds the key %q, which has a field of its own", key)
		}
	}
	var named map[string]json.RawMessage
	if err := json.Unmarshal(b, &named); err != nil {
		return nil, err
	}
	for key, value := range named {
		object[key] = value
	}
	return json.Marshal(object)
}
`},
	"reyloParseMySQLVector": {imports: []string{"encoding/binary", "fmt", "math"}, src: `// reyloParseMySQLVector reads MySQL's VECTOR, whose bytes are each float32 little-endian.
func reyloParseMySQLVector(src any) ([]float32, error) {
	b, ok := src.([]byte)
	if !ok || len(b)%4 != 0 {
		return nil, fmt.Errorf("the driver gave %T where a VECTOR was expected", src)
	}
	v := make([]float32, len(b)/4)
	for i := range v {
		v[i] = math.Float32frombits(binary.LittleEndian.Uint32(b[4*i:]))
	}
	return v, nil
}
`},
	"reyloScanText": {imports: []string{pgtypePath}, src: `// reyloScanText is reyloScanFunc for a value pgx is to give as Postgres's text wherever it arrives as that, and
// not as what pgx makes of it.
type reyloScanText func(src any) error

func (f reyloScanText) Scan(src any) error { return f(src) }

func (f reyloScanText) ScanText(v pgtype.Text) error {
	if !v.Valid {
		return f(nil)
	}
	return f(v.String)
}
`},
	"reyloScanAs": {imports: []string{"database/sql", "fmt", "strconv", pgtypePath}, needs: []string{"reyloScanText"}, src: `// reyloScanAs fills a field of a type pgx knows only once the program registers it, which arrives as text
// until then and in its binary form after.
func reyloScanAs[T any](dst *T, read func(format int16, src []byte, dst *T) error) sql.Scanner {
	return reyloScanText(func(src any) error {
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
		case int64:
			// An xid's or a cid's number, which is never negative: older versions of pgx wrap a large xid8's.
			return read(pgtype.TextFormatCode, strconv.AppendUint(nil, uint64(v), 10), dst)
		}
		return fmt.Errorf("pgx gave %T where a value's own text or bytes were expected", src)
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
		return fmt.Errorf("the array has %d dimensions, where its Go type has one: read it as JSON, with to_jsonb(...) in the statement", len(dims))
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
	"reyloRows": {imports: []string{"context", "maps", "reflect", "slices", "strings", "github.com/jackc/pgx/v5"}, src: rowsHelper},
	"reyloReadRecord": {imports: []string{"errors", "fmt", "slices", "strings", pgtypePath}, needs: []string{"reyloRows"}, src: `// reyloReader reads the field of a composite that has its name.
type reyloReader struct {
	name string
	read func(format int16, src []byte) error
}

// reyloReadRecord reads a composite value, each field of it by its name in the database it comes from. One
// the type has gained since this code was generated is passed over, as a column of a select * is.
func reyloReadRecord(label string, at reyloAt, format int16, src []byte, fields ...reyloReader) (err error) {
	if src == nil {
		return errors.New("NULL read into a composite inferred never to be NULL")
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
			return fmt.Errorf("this value's type isn't the %s this connection was told of: run the statement again, and reylo generate:go if it still isn't", label)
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
		return fmt.Errorf("%s has changed since this connection was told its fields: run the statement again", label)
	case n != len(names) || len(unread) > 0:
		return fmt.Errorf("a value of %s has the fields (%s) here, where %s were expected: run reylo generate:go again on this database's schema", label, strings.Join(names, ", "), reyloBuilt(label))
	}
	return nil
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
	"reyloReadComposite": {needs: []string{"reyloRows"}, src: `// reyloReadComposite reads a value of a generated composite type, from at.
func reyloReadComposite[T any, P interface {
	*T
	reyloRead(at reyloAt, format int16, src []byte) error
}](at reyloAt) func(int16, []byte, *T) error {
	return func(format int16, src []byte, dst *T) error { return P(dst).reyloRead(at, format, src) }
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
		return errors.New("NULL read into a time.Duration inferred never to be NULL")
	}
	var v pgtype.Interval
	if err := reyloReadInterval(format, src, &v); err != nil {
		return err
	}
	const most = math.MaxInt64 / int64(time.Microsecond)
	if v.Months != 0 || v.Days != 0 || v.Microseconds > most || v.Microseconds < -most {
		text, _ := v.Value()
		return fmt.Errorf("a time.Duration can't hold the interval %v", text)
	}
	*dst = time.Duration(v.Microseconds) * time.Microsecond
	return nil
}
`},
	"reyloReadInterval": {imports: []string{"fmt", "math", "regexp", "strings", pgtypePath}, needs: []string{"reyloAs"}, src: `// reyloInterval is an interval's text in the style postgres.
var reyloInterval = regexp.MustCompile("^([+-]?[0-9]+ (years?|mons?|days?)( |$))*([+-]?[0-9]+:[0-9]{2}:[0-9]{2}([.][0-9]+)?)?$")

// reyloReadInterval reads an interval. An infinite one, whose text pgx doesn't read, has the most of each
// part, as Postgres sends it in its binary form. An old pgx reads other styles' text as another interval.
func reyloReadInterval(format int16, src []byte, dst *pgtype.Interval) error {
	if format == pgtype.TextFormatCode && strings.TrimPrefix(string(src), "-") == "infinity" {
		*dst = pgtype.Interval{Months: math.MaxInt32, Days: math.MaxInt32, Microseconds: math.MaxInt64, Valid: true}
		if src[0] == '-' {
			*dst = pgtype.Interval{Months: math.MinInt32, Days: math.MinInt32, Microseconds: math.MinInt64, Valid: true}
		}
		return nil
	}
	if format == pgtype.TextFormatCode && src != nil && !reyloInterval.Match(src) {
		return fmt.Errorf("the interval %q isn't in the style postgres, the one read as text: set the session's intervalstyle to it", src)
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
		return errors.New("NULL read into a time inferred never to be NULL")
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
		return "", fmt.Errorf("%q is no time of day's text, as %s is", text, form)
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
			return fmt.Errorf("the database wrote money as %q, which is not the C locale's form ($1,234.56): set lc_monetary = 'C' on the session, the role or the database, or cast it to numeric in the statement", src)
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
			return nil, fmt.Errorf("money can't hold %q", *s)
		}
		return s, nil
	}
}
`},
	"reyloVia": {imports: []string{"fmt"}, needs: []string{"reyloAs"}, src: `// reyloVia reads a value as pgx's own type of it, S, and from that one of T.
func reyloVia[S, T any](name string, from func(S) (T, error)) func(int16, []byte, *T) error {
	return func(format int16, src []byte, dst *T) error {
		if src == nil {
			return fmt.Errorf("NULL read into a %s inferred never to be NULL", name)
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
		return 0, fmt.Errorf("a float64 can't hold %s exactly: cast it to text in the statement to read it as it is", text)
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
			return errors.New("NULL read into a float64, a column inferred never to be NULL")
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
			return errors.New("NULL read into a string, a column inferred never to be NULL")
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
			return "", errors.New("the driver gave the zero time, which may be 0000-00-00 or 0001-01-01: leave parseTime out of the DSN to read which")
		}
		return reyloParseStamp(layout)(src)
	}
}
`},
	"reyloStamp": {imports: []string{"fmt", "regexp", "strings"}, src: `var reyloStampForm = regexp.MustCompile("^([0-9]{4,}-[0-9]{2}-[0-9]{2})(?:([T ][0-9]{2}:[0-9]{2})(?:(:[0-9]{2})([.][0-9]+)?)?(Z|[+-][0-9]{2}(?::?[0-9]{2}){0,2})?)?$")

// reyloStamp is a date's or a time's text as the database is given it: a "date" alone, a "datetime" with no
// offset, or an "instant" with one. Another form is an error, since a database takes some for another value:
// it passes over an offset where it keeps none, and reads a time without one in the session's zone. The
// fraction is cut to digits, since the database rounds a finer one.
func reyloStamp(kind string, digits int, text string) (string, error) {
	m := reyloStampForm.FindStringSubmatch(text)
	if m == nil || kind == "date" && m[2] != "" || (kind == "instant") != (m[5] != "") {
		form := map[string]string{"date": "2026-12-29", "datetime": "2026-12-29T10:11:12.5", "instant": "2026-12-29T10:11:12.5Z"}[kind]
		return "", fmt.Errorf("%q is no %s's text, as %s is", text, kind, form)
	}
	if len(m[4]) > digits+1 {
		m[4] = strings.TrimSuffix(m[4][:digits+1], ".")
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
		s, err := reyloStamp(kind, 6, text)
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
	"reyloRealTime": {imports: []string{"fmt", "strings", "time"}, needs: []string{"reyloUnwritten"}, src: `// reyloRealTime binds a date's or a time's text, or an error where there's no such day or time of day. MySQL's CAST
// makes one NULL, and a filter that a null turns off then keeps every row. A space parts the two, since MySQL reads the
// time of day 00:20:26 from text with a T.
func reyloRealTime(text string) any {
	const layout = "2006-01-02 15:04:05"
	sent := strings.Replace(text, "T", " ", 1)
	at, _, _ := strings.Cut(sent, ".")
	if _, err := time.Parse(layout[:min(len(at), len(layout))], at); err != nil {
		return reyloUnwritten{fmt.Errorf("%q is no real date or time, in the years 0 to 9999", text)}
	}
	return sent
}
`},
	"reyloStampArg": {needs: []string{"reyloStamp", "reyloRealTime"}, src: `// reyloStampArg binds a date's or a time's text, or nil for a nil pointer.
func reyloStampArg(kind string, digits int, v *string) any {
	if v == nil {
		return nil
	}
	s, err := reyloStamp(kind, digits, *v)
	if err != nil {
		return reyloUnwritten{err}
	}
	if at := "0000-00-00 00:00:00"; kind != "date" && len(s) < len(at) {
		// A date alone, or without its seconds, whose time of day MySQL would read as another.
		s += at[len(s):]
	}
	return reyloRealTime(s)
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
	return reyloUnwritten{fmt.Errorf("%q is no text of the form %s", *v, layouts[0])}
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
	"reyloWriteGeometry": {imports: []string{"encoding/hex", "errors"}, src: `// reyloWriteGeometry writes a geometry's EWKB, or a null for nil.
func reyloWriteGeometry(v []byte) (*string, error) {
	switch {
	case v == nil:
		return nil, nil
	case len(v) == 0:
		return nil, errors.New("a geometry of no bytes, where even an empty one's EWKB has some")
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
	"reyloWriteGeography": {imports: []string{"fmt", goGeom}, needs: []string{"reyloWriteGeom"}, src: `// reyloWriteGeography writes one of go-geom's geometries as a geography, or an error for a longitude or a latitude there
// isn't, which PostGIS makes another, with a notice alone.
func reyloWriteGeography(v geom.T) (*string, error) {
	if !reyloIsNil(v) {
		if err := reyloOnEarth(v); err != nil {
			return nil, err
		}
	}
	return reyloWriteGeom(v)
}

// reyloOnEarth takes a collection's members one at a time, since go-geom has no bounds for one inside another.
func reyloOnEarth(v geom.T) error {
	if all, ok := v.(*geom.GeometryCollection); ok {
		for _, one := range all.Geoms() {
			if err := reyloOnEarth(one); err != nil {
				return err
			}
		}
		return nil
	}
	if b := v.Bounds(); !b.IsEmpty() && (b.Min(0) < -180 || b.Max(0) > 180 || b.Min(1) < -90 || b.Max(1) > 90) {
		return fmt.Errorf("it goes from %v %v to %v %v, and a geography's longitude from -180 to 180, and its latitude from -90 to 90", b.Min(0), b.Min(1), b.Max(0), b.Max(1))
	}
	return nil
}
`},
	"reyloWriteGeom": {imports: []string{"encoding/binary", "fmt", goGeom, goGeom + "/encoding/ewkb"}, needs: []string{"reyloWriteGeometry", "reyloIsNil"}, src: `// reyloWriteGeom writes one of go-geom's geometries, or a null for nil.
func reyloWriteGeom(v geom.T) (*string, error) {
	if reyloIsNil(v) {
		return nil, nil
	}
	if n := v.SRID(); n < 0 || n > 999999 {
		// PostGIS makes it another, with a notice alone.
		return nil, fmt.Errorf("%d is no SRID of PostGIS's, from 0 to 999999", n)
	}
	b, err := ewkb.Marshal(v, binary.LittleEndian)
	if err != nil {
		return nil, err
	}
	return reyloWriteGeometry(b)
}
`},
	"reyloReadJoined": {imports: []string{"errors", "fmt", "strings", pgtypePath}, needs: []string{"reyloReadList"}, src: `// reyloReadJoined reads an array of a type whose elements' text needs no quotes, with by between them: a colon,
// as PostGIS writes one, or a box's semicolon.
func reyloReadJoined[T any](by string, read func(int16, []byte, *T) error) func(int16, []byte, *[]T) error {
	return func(format int16, src []byte, dst *[]T) error {
		if format == pgtype.BinaryFormatCode || src == nil || string(src) == "{}" {
			return reyloReadList(read)(format, src, dst)
		}
		if strings.HasPrefix(string(src), "{{") || strings.HasPrefix(string(src), "[") {
			return errors.New("the array has two dimensions or a lower bound of its own, where its Go type has neither")
		}
		texts := strings.Split(strings.Trim(string(src), "{}"), by)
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
	"reyloWriteJoined": {imports: []string{"fmt", "strings"}, src: `// reyloWriteJoined writes such an array, or a null for a nil slice.
func reyloWriteJoined[T any](by string, write func(T) (*string, error)) func([]T) (*string, error) {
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
		s := "{" + strings.Join(texts, by) + "}"
		return &s, nil
	}
}
`},
	"reyloParseGeom": {imports: []string{"encoding/binary", "fmt", goGeom, goGeom + "/encoding/wkb"}, src: `// reyloParseGeom reads MySQL's geometry, its SRID and its WKB, as go-geom's.
func reyloParseGeom(src any) (geom.T, error) {
	b, ok := src.([]byte)
	if !ok || len(b) < 4 {
		return nil, fmt.Errorf("the driver gave %T where a geometry was expected", src)
	}
	v, err := wkb.Unmarshal(b[4:])
	if err != nil {
		return nil, err
	}
	return geom.SetSRID(v, int(binary.LittleEndian.Uint32(b)))
}
`},
	"reyloGeomArg": {imports: []string{"encoding/binary", "fmt", "math", goGeom, goGeom + "/encoding/wkb"}, needs: []string{"reyloUnwritten", "reyloIsNil"}, src: `// reyloGeomArg binds one of go-geom's geometries as MySQL holds it, or nil for a null.
func reyloGeomArg(v geom.T) any {
	if reyloIsNil(v) {
		return nil
	}
	b, err := wkb.Marshal(v, binary.LittleEndian)
	if err == nil && v.Layout() != geom.XY && v.Layout() != geom.NoLayout {
		err = fmt.Errorf("MySQL holds no geometry with the coordinates %v", v.Layout())
	}
	if uint64(v.SRID()) > math.MaxUint32 {
		err = fmt.Errorf("%d is no SRID of MySQL's, from 0 to 4294967295", v.SRID())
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
	"reyloReadArray": {imports: []string{"fmt", pgtypePath}, needs: []string{"reyloAs"}, src: `// reyloReadArray reads an array of any dimensions, each element through read.
func reyloReadArray[T any](read func(int16, []byte, *T) error) func(int16, []byte, *pgtype.Array[T]) error {
	return func(format int16, src []byte, dst *pgtype.Array[T]) error {
		*dst = pgtype.Array[T]{}
		if src == nil {
			return nil
		}
		m := reyloMaps.Get().(*pgtype.Map)
		defer reyloMaps.Put(m)
		var elements [][]byte
		if format == pgtype.BinaryFormatCode {
			var own pgtype.Array[[]byte]
			if err := m.Scan(pgtype.ByteaArrayOID, format, src, &own); err != nil {
				return err
			}
			elements, dst.Dims = own.Elements, own.Dims
		} else {
			var own pgtype.Array[*string]
			if err := m.Scan(pgtype.TextArrayOID, format, src, &own); err != nil {
				return err
			}
			dst.Dims = own.Dims
			for _, s := range own.Elements {
				var element []byte
				if s != nil {
					element = []byte(*s)
				}
				elements = append(elements, element)
			}
		}
		dst.Elements, dst.Valid = make([]T, len(elements)), true
		for i, element := range elements {
			if err := read(format, element, &dst.Elements[i]); err != nil {
				return fmt.Errorf("element %d: %w", i+1, err)
			}
		}
		return nil
	}
}
`},
	"reyloShaped": {imports: []string{"errors", "fmt", pgtypePath}, src: `// reyloShaped is why dims aren't the dimensions of an array of n elements. Postgres keeps no dimension of an array
// with no elements, so there one of several, as {{},{}} would be, is no value it holds.
func reyloShaped(dims []pgtype.ArrayDimension, n int) error {
	if n == 0 && len(dims) > 1 {
		return errors.New("the array has several dimensions and no elements, which Postgres stores as {}")
	}
	held := int64(1)
	for _, d := range dims {
		if d.Length < 0 {
			return fmt.Errorf("the array has a dimension of %d", d.Length)
		}
		if held *= int64(d.Length); held > int64(n) {
			break
		}
	}
	if len(dims) > 0 && held != int64(n) {
		return fmt.Errorf("the array's dimensions hold another number of elements than its %d", n)
	}
	return nil
}
`},
	"reyloWriteArray": {imports: []string{"fmt", pgtypePath}, needs: []string{"reyloTextOf", "reyloShaped"}, src: `// reyloWriteArray writes an array of any dimensions, each element through write. One with no Dims has one.
func reyloWriteArray[T any](write func(T) (*string, error)) func(pgtype.Array[T]) (*string, error) {
	return func(v pgtype.Array[T]) (*string, error) {
		if !v.Valid {
			return nil, nil
		}
		if err := reyloShaped(v.Dims, len(v.Elements)); err != nil {
			return nil, err
		}
		texts := pgtype.Array[*string]{Elements: make([]*string, len(v.Elements)), Dims: v.Dims, Valid: true}
		for i, element := range v.Elements {
			s, err := write(element)
			if err != nil {
				return nil, fmt.Errorf("element %d: %w", i+1, err)
			}
			texts.Elements[i] = s
		}
		switch {
		case len(v.Elements) == 0:
			// pgx takes no Dims at all for a null, and panics on one of 0.
			texts.Dims = []pgtype.ArrayDimension{}
		case len(v.Dims) == 0:
			texts.Dims = []pgtype.ArrayDimension{{Length: int32(len(v.Elements)), LowerBound: 1}}
		}
		return reyloTextOf[pgtype.Array[*string]]("_text")(texts)
	}
}
`},
	"reyloReadHstore": {imports: []string{pgtypePath}, src: `// reyloReadHstore reads an hstore, nil for a null.
func reyloReadHstore(format int16, src []byte, dst *pgtype.Hstore) error {
	*dst = nil
	if src == nil {
		return nil
	}
	if format == pgtype.BinaryFormatCode {
		return pgtype.HstoreCodec{}.PlanScan(nil, 0, format, dst).Scan(src, dst)
	}
	return dst.Scan(string(src))
}
`},
	"reyloWriteHstore": {src: `// reyloWriteHstore writes an hstore, or a null for nil.
func reyloWriteHstore(v pgtype.Hstore) (*string, error) {
	s, err := v.Value()
	if err != nil || s == nil {
		return nil, err
	}
	text := s.(string)
	return &text, nil
}
`, imports: []string{pgtypePath}},
	"reyloOrEmptyHstore": {imports: []string{pgtypePath}, src: `// reyloOrEmptyHstore is h, or an empty one for nil, which a parameter that takes no null binds as empty.
func reyloOrEmptyHstore(h pgtype.Hstore) pgtype.Hstore {
	if h == nil {
		return pgtype.Hstore{}
	}
	return h
}
`},
	"reyloFillHstore": {imports: []string{pgtypePath}, needs: []string{"reyloOrEmptyHstore"}, src: `// reyloFillHstore is a pointer to an hstore, an empty one where it points to nil, which is no null.
func reyloFillHstore(h *pgtype.Hstore) *pgtype.Hstore {
	if h == nil {
		return nil
	}
	filled := reyloOrEmptyHstore(*h)
	return &filled
}
`},
	"reyloReadText": {imports: []string{"encoding/binary", "errors", "fmt", "math", "strconv", "strings", pgtypePath}, needs: []string{"reyloAs"}, src: `// reyloReadText reads a value of a type Go has none for as its text, of a type named as Postgres names it.
func reyloReadText(name string) func(int16, []byte, *string) error {
	return func(format int16, src []byte, dst *string) error {
		if src == nil {
			return errors.New("NULL read into a string inferred never to be NULL")
		}
		if name == "char" {
			// Its one byte, or that byte as a character where pgx read it: a zero for none, and one past ASCII
			// in octal, as Postgres writes it.
			one := []rune(string(src))
			if len(src) == 1 {
				one[0] = rune(src[0])
			}
			if *dst = strings.Trim(string(src), "\x00"); len(one) == 1 && one[0] > 127 {
				*dst = fmt.Sprintf("\\%03o", one[0])
			}
			return nil
		}
		if name == "tsvector" {
			// pgx may write a quote in a word after a backslash, where Postgres writes the quote twice.
			defer func() { *dst = strings.NewReplacer("\\\\", "\\\\", "\\'", "''").Replace(*dst) }()
		}
		if format == pgtype.TextFormatCode {
			*dst = string(src)
			return nil
		}
		if strings.HasSuffix(name, "sparsevec") && len(src) >= 12 {
			// How many numbers it has, how many aren't zero, four bytes unused, the place of each and the numbers.
			n := int(binary.BigEndian.Uint32(src[4:]))
			if len(src) != 12+8*n {
				return fmt.Errorf("can't read %d bytes as a sparsevec", len(src))
			}
			texts := make([]string, n)
			for i := range n {
				at, number := binary.BigEndian.Uint32(src[12+4*i:]), math.Float32frombits(binary.BigEndian.Uint32(src[12+4*(n+i):]))
				texts[i] = fmt.Sprintf("%d:%s", at+1, strconv.FormatFloat(float64(number), 'g', -1, 32))
			}
			*dst = fmt.Sprintf("{%s}/%d", strings.Join(texts, ","), binary.BigEndian.Uint32(src))
			return nil
		}
		m := reyloMaps.Get().(*pgtype.Map)
		defer reyloMaps.Put(m)
		t, ok := m.TypeForName(name)
		if !ok {
			return fmt.Errorf("%s arrived in binary, which nothing here reads: cast it to text in the statement", name)
		}
		v, err := t.Codec.DecodeDatabaseSQLValue(m, t.OID, format, src)
		switch b := v.(type) {
		case []byte:
			v = string(b)
		case int64:
			// As in reyloScanAs.
			v = uint64(b)
		}
		*dst = fmt.Sprint(v)
		return err
	}
}
`},
	"reyloRanges": {imports: []string{pgtypePath}, needs: []string{"reyloAs"}, src: `// reyloRanges are the numbers a map knows a range and a multirange by whose bounds are text, or bytes in binary,
// which no type of the database's has there. It is told of them once, and reads the shape of each alone.
func reyloRanges(m *pgtype.Map, format int16) (one, many uint32) {
	bound := uint32(pgtype.TextOID)
	if format == pgtype.BinaryFormatCode {
		bound = pgtype.ByteaOID
	}
	one, many = 1<<31|bound, 3<<30|bound
	if _, ok := m.TypeForOID(many); !ok {
		t, _ := m.TypeForOID(bound)
		own := &pgtype.Type{Name: "ranges of " + t.Name, OID: one, Codec: &pgtype.RangeCodec{ElementType: t}}
		m.RegisterType(own)
		m.RegisterType(&pgtype.Type{Name: "multiranges of " + t.Name, OID: many, Codec: &pgtype.MultirangeCodec{ElementType: own}})
	}
	return one, many
}

// reyloBounds reads each bound of a range through read.
func reyloBounds[T any](format int16, own pgtype.Range[[]byte], read func(int16, []byte, *T) error) (r pgtype.Range[T], err error) {
	r.LowerType, r.UpperType, r.Valid = own.LowerType, own.UpperType, own.Valid
	bounded := func(kind pgtype.BoundType) bool { return kind == pgtype.Inclusive || kind == pgtype.Exclusive }
	if bounded(own.LowerType) {
		err = read(format, own.Lower, &r.Lower)
	}
	if err == nil && bounded(own.UpperType) {
		err = read(format, own.Upper, &r.Upper)
	}
	return r, err
}
`},
	"reyloReadRange": {imports: []string{pgtypePath}, needs: []string{"reyloRanges"}, src: `// reyloReadRange reads a range the database defines, each bound through read.
func reyloReadRange[T any](read func(int16, []byte, *T) error) func(int16, []byte, *pgtype.Range[T]) error {
	return func(format int16, src []byte, dst *pgtype.Range[T]) error {
		m := reyloMaps.Get().(*pgtype.Map)
		defer reyloMaps.Put(m)
		var own pgtype.Range[[]byte]
		one, _ := reyloRanges(m, format)
		err := m.Scan(one, format, src, &own)
		if err == nil {
			*dst, err = reyloBounds(format, own, read)
		}
		return err
	}
}
`},
	"reyloReadMultirange": {imports: []string{pgtypePath}, needs: []string{"reyloRanges"}, src: `// reyloReadMultirange reads a multirange the database defines, each bound of each range through read.
func reyloReadMultirange[T any](read func(int16, []byte, *T) error) func(int16, []byte, *pgtype.Multirange[pgtype.Range[T]]) error {
	return func(format int16, src []byte, dst *pgtype.Multirange[pgtype.Range[T]]) error {
		m := reyloMaps.Get().(*pgtype.Map)
		defer reyloMaps.Put(m)
		var own pgtype.Multirange[pgtype.Range[[]byte]]
		_, many := reyloRanges(m, format)
		if err := m.Scan(many, format, src, &own); err != nil || own == nil {
			*dst = nil
			return err
		}
		ranges := make(pgtype.Multirange[pgtype.Range[T]], len(own))
		for i, r := range own {
			var err error
			if ranges[i], err = reyloBounds(format, r, read); err != nil {
				return err
			}
		}
		*dst = ranges
		return nil
	}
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
			return "", errors.New("a range's bound has no type: give it pgtype.Inclusive, Exclusive or Unbounded")
		}
		s, err := write(v)
		if err == nil && s == nil {
			err = errors.New("a range's bound is null: give it the type pgtype.Unbounded for none")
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
				return nil, errors.New("a range with bounds isn't Valid: set it, or leave the bounds out for a null")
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
				err = errors.New("a multirange holds no null range: set Valid on each")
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
		return 0, fmt.Errorf("the driver gave %T where a BIT was expected", src)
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
	"reyloWriteAddr": {imports: []string{"fmt", "net/netip"}, src: `// reyloWriteAddr writes an address, or an error for one with a zone, which Postgres keeps none of.
func reyloWriteAddr(v netip.Addr) (*string, error) {
	if !v.IsValid() {
		return nil, nil
	}
	if v.Zone() != "" {
		return nil, fmt.Errorf("%v has a zone, which Postgres doesn't keep", v)
	}
	s := v.String()
	return &s, nil
}
`},
	"reyloWriteCivil": {imports: []string{civilPath, "fmt"}, src: `// reyloWriteCivil writes a date or a time with no zone, cut to the microsecond, the finest Postgres holds,
// which rounds a finer one: 23:59:59.999999999 up to the next day. Postgres writes the year 0 as 1 BC.
func reyloWriteCivil[T interface {
	civil.Date | civil.Time | civil.DateTime
	IsValid() bool
}](v T) (*string, error) {
	if !v.IsValid() {
		return nil, fmt.Errorf("%v is no %T", v, v)
	}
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
	"reyloCivilDateArg": {imports: []string{civilPath}, needs: []string{"reyloRealTime"}, src: `// reyloCivilDateArg binds a date as its text, or nil for a nil pointer.
func reyloCivilDateArg(v *civil.Date) any {
	if v == nil {
		return nil
	}
	return reyloRealTime(v.String())
}
`},
	"reyloCivilTimeArg": {imports: []string{civilPath, "fmt", "math"}, needs: []string{"reyloRealTime"}, src: `// reyloCivilTimeArg cuts a time to digits of a second, 6 on MySQL where its type keeps no fewer, since it rounds a
// finer one: 23:59:59.999999999 up to the next day.
func reyloCivilTimeArg[T interface {
	civil.Time | civil.DateTime
	IsValid() bool
}](digits int, v *T) any {
	if v == nil {
		return nil
	}
	if !(*v).IsValid() {
		return reyloUnwritten{fmt.Errorf("%v is no %T", *v, *v)}
	}
	keep := int(math.Pow10(9 - digits))
	switch v := any(*v).(type) {
	case civil.Time:
		v.Nanosecond -= v.Nanosecond % keep
		return v
	case civil.DateTime:
		v.Time.Nanosecond -= v.Time.Nanosecond % keep
		return reyloRealTime(v.String())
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
			return fmt.Errorf("can't read %d bytes as a vector", len(src))
		}
		*dst = v
		return nil
	}
	texts := strings.Split(strings.Trim(string(src), "[]"), ",")
	v := make([]float32, len(texts))
	for i, s := range texts {
		f, err := strconv.ParseFloat(s, 32)
		if err != nil {
			return fmt.Errorf("can't read %q as a vector", src)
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
	"reyloOrEmpty": {src: `// reyloOrEmpty is s, or an empty slice for nil, which a parameter that takes no null binds as empty.
func reyloOrEmpty[S ~[]E, E any](s S) S {
	if s == nil {
		return S{}
	}
	return s
}
`},
	"reyloOrEmptyMap": {src: `// reyloOrEmptyMap is m, or an empty map for nil, which a parameter that takes no null binds as empty.
func reyloOrEmptyMap[M ~map[K]V, K comparable, V any](m M) M {
	if m == nil {
		return M{}
	}
	return m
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
	return u, fmt.Errorf("the driver gave %T where a UUID was expected", src)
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
	"reyloNVarChar": {imports: []string{"errors", "unicode/utf16", "unicode/utf8"}, needs: []string{"reyloSized", "reyloNamed"}, src: `// reyloNVarChar declares text of a column that holds up to n UTF-16 code units. For text that isn't valid UTF-8,
// some of which go-mssqldb would replace, it is an error that names the parameter.
func reyloNVarChar(parameter string, n int, v *string) reyloParam {
	if v == nil {
		return reyloSized("nvarchar", n, 0, nil)
	}
	if !utf8.ValidString(*v) {
		return reyloParam{"nvarchar(max)", reyloNamed(parameter, reyloUnwritten{errors.New("it isn't valid UTF-8")})}
	}
	length := 0
	for _, r := range *v {
		length += utf16.RuneLen(r)
	}
	return reyloSized("nvarchar", n, length, *v)
}
`},
	"reyloFactor": {imports: []string{"fmt", "strings"}, needs: []string{"reyloDecimal"}, src: `// reyloFactor declares a decimal that makes a product, which SQL Server keeps few decimals of where its factors
// have more than 38 digits between them: with 16 digits, or as many as the value has and one to spare.
func reyloFactor(parameter string, v *string) reyloParam {
	if v == nil {
		return reyloParam{"decimal(16, 15)", nil}
	}
	before, after, _ := strings.Cut(strings.TrimLeft(strings.TrimSpace(*v), "+-"), ".")
	whole, scale := len(strings.TrimLeft(before, "0")), len(strings.TrimRight(after, "0"))
	scale = max(scale, 15-whole)
	return reyloDecimal(parameter, fmt.Sprintf("decimal(%d, %d)", min(whole+1+scale, 38), scale), whole, scale, v)
}
`},
	"reyloDecimal": {imports: []string{"fmt", "strings"}, needs: []string{"reyloNVarChar", "reyloKeeps", "reyloNumberText", "reyloNamed"}, src: `// reyloDecimal declares a decimal as the type the statement gives it, which holds whole digits before the
// point and scale after it. For one that type would round or refuse, it is widened to hold the value, so
// that it is compared as the number it is, with a digit to spare, which round() may carry into. One of more
// digits than any decimal holds is an error that names the parameter.
func reyloDecimal(parameter, typ string, whole, scale int, v *string) reyloParam {
	if v == nil {
		return reyloParam{typ, nil}
	}
	text, err := reyloNumberText(*v)
	if err != nil {
		return reyloParam{typ, reyloNamed(parameter, reyloUnwritten{err})}
	}
	before, after, _ := strings.Cut(strings.TrimLeft(text, "+-"), ".")
	before, after = strings.TrimLeft(before, "0"), strings.TrimRight(after, "0")
	if strings.Trim(before+after, "0123456789") != "" {
		// One with an exponent, which SQL Server reads itself: it refuses too large a one, and rounds too fine a one.
		if err := reyloKeeps(text, 38, scale); err != nil {
			return reyloParam{typ, reyloNamed(parameter, reyloUnwritten{err})}
		}
		return reyloNVarChar(parameter, 4000, &text)
	}
	if digits := len(before) + len(after); digits > 38 {
		return reyloParam{typ, reyloNamed(parameter, reyloUnwritten{fmt.Errorf("it has %d digits, and SQL Server's decimals hold 38", digits)})}
	}
	if len(before) > whole || len(after) > scale {
		scale = max(len(after), min(scale, 37-len(before)))
		typ = fmt.Sprintf("decimal(%d, %d)", min(max(len(before), whole)+1+scale, 38), scale)
	}
	return reyloParam{typ, text}
}
`},
	"reyloVarChar": {imports: []string{"unicode/utf8"}, needs: []string{"reyloSized", "reyloInPage", "reyloNamed"}, src: `// reyloVarChar declares text of a column that holds up to n bytes, in the database's code page, whose characters past
// ASCII are page. For any other character it is an error that names the parameter. An nvarchar would hold it, but
// SQL Server compares one with a varchar column by other rules, and cuts what the two make together at 4000 characters.
func reyloVarChar(parameter, page string, n int, v *string) reyloParam {
	if v == nil {
		return reyloSized("varchar", n, 0, nil)
	}
	length := utf8.RuneCountInString(*v)
	if length > 4000 {
		// What a varchar(8000) is added to is cut at 8000 bytes without an error, and a varchar(max)'s isn't.
		n = 0
	}
	return reyloSized("varchar", n, length, reyloNamed(parameter, reyloInPage(page, *v)))
}
`},
	"reyloVarCharUTF8": {imports: []string{"errors", "unicode/utf8"}, needs: []string{"reyloSized", "reyloNamed"}, src: `// reyloVarCharUTF8 is reyloVarChar for a database whose code page is UTF-8, which has every character.
func reyloVarCharUTF8(parameter string, n int, v *string) reyloParam {
	if v == nil {
		return reyloSized("varchar", n, 0, nil)
	}
	if !utf8.ValidString(*v) {
		return reyloParam{"varchar(max)", reyloNamed(parameter, reyloUnwritten{errors.New("it isn't valid UTF-8")})}
	}
	if len(*v) > 4000 {
		n = 0
	}
	return reyloSized("varchar", n, len(*v), *v)
}
`},
	"reyloVarCharTwoByte": {imports: []string{"fmt"}, needs: []string{"reyloSized", "reyloNamed", "reyloTwoByte"}, src: `// reyloVarCharTwoByte is reyloVarChar for a code page of two bytes, as Japanese's.
func reyloVarCharTwoByte(parameter string, page reyloTwoByte, n int, v *string) reyloParam {
	if v == nil {
		return reyloSized("varchar", n, 0, nil)
	}
	length, held := page.bytes(*v)
	if !held {
		lacks := '\uFFFD'
		for _, c := range *v {
			if _, held := page.bytes(string(c)); !held {
				lacks = c
				break
			}
		}
		return reyloParam{"varchar(max)", reyloNamed(parameter, reyloUnwritten{fmt.Errorf("it has the character %c, which a varchar doesn't have in the database's code page: cast it as nvarchar", lacks)})}
	}
	if length > 4000 {
		n = 0
	}
	return reyloSized("varchar", n, length, *v)
}
`},
	"reyloTwoByte": {imports: []string{"golang.org/x/text/encoding", "strings"}, src: `// reyloTwoByte is a code page of two bytes: its standard table, the pairs that table has a character for where SQL
// Server's has none of its own, which it keeps for private use, and the characters of two bytes that SQL Server's has
// and the table writes as such a pair, or not at all.
type reyloTwoByte struct {
	table   encoding.Encoding
	private func(pair int) bool
	also    string
}

// bytes is how many bytes text takes in the page, and whether the page has all of it: SQL Server writes a ? for a
// character it lacks, or one that looks like it, and reports nothing.
func (p reyloTwoByte) bytes(text string) (int, bool) {
	text = strings.Map(func(c rune) rune {
		if strings.ContainsRune(p.also, c) {
			return '一' // which takes two bytes too
		}
		return c
	}, text)
	written, err := p.table.NewEncoder().String(text)
	if err != nil {
		return 0, false
	}
	// The standard writes a few as others, as a yen sign as Shift JIS's backslash.
	if read, err := p.table.NewDecoder().String(written); err != nil || read != text {
		return 0, false
	}
	for i := 0; p.private != nil && i+1 < len(written); i++ {
		// GBK's euro is a byte alone, 0x80.
		if written[i] > 0x80 {
			if p.private(int(written[i])<<8 | int(written[i+1])) {
				return 0, false
			}
			i++
		}
	}
	return len(written), true
}
`},
	"reyloTwoByteHeld": {imports: []string{"fmt"}, needs: []string{"reyloTwoByte", "reyloUnwritten"}, src: `// reyloTwoByteHeld is text as it is sent, or an error where a type of n bytes in the page doesn't hold it whole.
func reyloTwoByteHeld(page reyloTwoByte, n int, v *string) any {
	if v == nil {
		return nil
	}
	if length, held := page.bytes(*v); held && length > n {
		return reyloUnwritten{fmt.Errorf("it has %d bytes in the database's code page, and its type takes at most %d", length, n)}
	}
	return *v
}
`},
	"reyloDateTime": {imports: []string{"time"}, needs: []string{"reyloDeclared"}, src: `// reyloDateTime declares a datetime or a smalldatetime, whose value reyloWallClockArg gives: as a
// datetime2 where the type doesn't hold the value, which SQL Server would otherwise round to one it does,
// or refuse.
func reyloDateTime(typ string, v any) reyloParam {
	t, ok := v.(time.Time)
	if !ok {
		return reyloParam{typ, v}
	}
	held := false
	switch typ {
	case "datetime":
		// Its ticks are 1/300 of a second, which go-mssqldb reads to the millisecond: .000, .003 and .007.
		tick := t.Nanosecond() / 1e6 % 10
		held = t.Year() >= 1753 && t.Nanosecond()%1e6 == 0 && (tick == 0 || tick == 3 || tick == 7)
	case "smalldatetime":
		held = t.Year() >= 1900 && t.Before(time.Date(2079, 6, 7, 0, 0, 0, 0, time.UTC)) && t.Equal(t.Truncate(time.Minute))
	}
	if !held {
		typ = "datetime2"
	}
	return reyloParam{typ, t}
}
`},
	"reyloKeeps": {imports: []string{"fmt", "math/big", "strconv", "strings", "unicode"}, src: `// reyloKeeps is why a decimal type with up to whole digits before the point and scale after it doesn't keep a number.
// Text that is none, as NaN is, is the database's to judge.
func reyloKeeps(text string, whole, scale int) error {
	// Postgres reads 1_000 and 0x1F too, and $1,000 as money.
	number, exponent := strings.Map(func(c rune) rune {
		if c == '_' || c == ',' || unicode.Is(unicode.Sc, c) {
			return -1
		}
		return c
	}, strings.TrimSpace(text)), 0
	if number != "" && (number[0] == '+' || number[0] == '-') {
		number = number[1:]
	}
	if len(number) > 1 && number[0] == '0' && strings.ContainsRune("xXoObB", rune(number[1])) {
		n, ok := new(big.Int).SetString(number, 0)
		if !ok {
			return nil
		}
		number = n.String()
	}
	if at := strings.IndexAny(number, "eE"); at >= 0 {
		var err error
		if exponent, err = strconv.Atoi(number[at+1:]); err != nil {
			return nil
		}
		number = number[:at]
	}
	before, after, _ := strings.Cut(number, ".")
	digits := before + after
	if strings.Trim(digits, "0123456789") != "" {
		return nil
	}
	significant := strings.TrimLeft(digits, "0")
	point := len(before) + exponent - (len(digits) - len(significant))
	if significant = strings.TrimRight(significant, "0"); significant == "" {
		return nil
	}
	switch after := len(significant) - point; {
	case after > scale && scale < 0:
		return fmt.Errorf("it is no multiple of 1e%d, as its type's numbers are", -scale)
	case after > scale:
		return fmt.Errorf("it has %d digits after the point, and its type keeps %d", after, scale)
	case point > whole && whole < 0:
		return fmt.Errorf("it is not under 1e%d, as its type's numbers are", whole)
	case point > whole:
		return fmt.Errorf("it has %d digits before the point, and its type takes %d", point, whole)
	}
	return nil
}
`},
	"reyloCutText": {imports: []string{"fmt", "math", "strconv", "strings"}, src: `// reyloCutText is a time's text with the digits of a second past the ones its type keeps cut off, which a database
// would round, to a later day at the end of one.
func reyloCutText(text string, digits int) string {
	if rest, ok := strings.CutSuffix(text, " us"); ok {
		// An interval, whose time is in microseconds.
		at := strings.LastIndexByte(rest, ' ') + 1
		if us, err := strconv.ParseInt(rest[at:], 10, 64); err == nil {
			return fmt.Sprintf("%s%+d us", rest[:at], us-us%int64(math.Pow10(6-digits)))
		}
	}
	point := strings.IndexByte(text, '.')
	if point < 0 {
		return text
	}
	end := point + 1
	for end < len(text) && text[end] >= '0' && text[end] <= '9' {
		end++
	}
	keep := min(point+1+digits, end)
	if digits == 0 {
		keep = point
	}
	return text[:keep] + text[end:]
}
`},
	"reyloHolds": {imports: []string{"fmt", "strings", "unicode/utf16", "unicode/utf8"}, src: `// reyloHolds is why a type of n characters, bytes or UTF-16 units, or of exactly n, doesn't hold a value whole. A
// database cuts spaces past them, and in a cast anything, and reports nothing.
func reyloHolds(n int, exactly bool, unit, v string) error {
	count, only := len(v), "at most"
	switch unit {
	case "characters":
		count = utf8.RuneCountInString(v)
	case "UTF-16 units":
		count = 0
		for _, r := range v {
			count += utf16.RuneLen(r)
		}
	}
	if exactly {
		only = "exactly"
	}
	if count == 1 {
		unit = strings.TrimSuffix(unit, "s")
	}
	if count > n || exactly && count < n {
		return fmt.Errorf("it has %d %s, and its type takes %s %d", count, unit, only, n)
	}
	return nil
}
`},
	"reyloHeldTo": {needs: []string{"reyloHolds"}, src: `// reyloHeldTo writes text as write does, or is an error where the type of its member doesn't hold it whole.
func reyloHeldTo[T any](n int, exactly bool, unit string, write func(T) (*string, error)) func(T) (*string, error) {
	return func(v T) (*string, error) {
		s, err := write(v)
		if err == nil && s != nil {
			err = reyloHolds(n, exactly, unit, *s)
		}
		return s, err
	}
}
`},
	"reyloOneByte": {imports: []string{"regexp"}, needs: []string{"reyloHolds"}, src: `var reyloOctal = regexp.MustCompile("^[\\\\][23][0-7][0-7]$")

// reyloOneByte writes Postgres's "char" as write does, or is an error for more than the one byte it keeps, which text
// as \200 is too.
func reyloOneByte[T any](write func(T) (*string, error)) func(T) (*string, error) {
	return func(v T) (*string, error) {
		s, err := write(v)
		if err == nil && s != nil && !reyloOctal.MatchString(*s) {
			err = reyloHolds(1, false, "bytes", *s)
		}
		return s, err
	}
}
`},
	"reyloUTF8": {imports: []string{"errors", "unicode/utf8"}, needs: []string{"reyloUnwritten"}, src: `// reyloUTF8 binds text, or nil for a nil pointer. Of text that isn't UTF-8 MySQL keeps only the start in some columns,
// and a cast makes it NULL.
func reyloUTF8(v *string) any {
	if v == nil {
		return nil
	}
	if !utf8.ValidString(*v) {
		return reyloUnwritten{errors.New("it isn't valid UTF-8")}
	}
	return *v
}
`},
	"reyloTextHeld": {needs: []string{"reyloHolds", "reyloUTF8"}, src: `// reyloTextHeld is text as it is sent, or an error where the type written for it doesn't hold it whole.
func reyloTextHeld(n int, exactly bool, unit string, v *string) any {
	if v == nil {
		return nil
	}
	if err := reyloHolds(n, exactly, unit, *v); err != nil {
		return reyloUnwritten{err}
	}
	return reyloUTF8(v)
}
`},
	"reyloBytesHeld": {needs: []string{"reyloHolds", "reyloUnwritten"}, src: `// reyloBytesHeld is bytes as they are sent, or an error where the type written for them doesn't hold them whole.
func reyloBytesHeld[T []byte | *[]byte](n int, exactly bool, unit string, v T) any {
	b, given := any(v).([]byte)
	if p, _ := any(v).(*[]byte); p != nil {
		b, given = *p, true
	}
	if given && b != nil {
		if err := reyloHolds(n, exactly, unit, string(b)); err != nil {
			return reyloUnwritten{err}
		}
	}
	return v
}
`},
	"reyloHexHeld": {needs: []string{"reyloBytesHeld", "reyloHex"}, src: `// reyloHexHeld is a member's bytes in hexadecimal, or an error where its type doesn't hold them whole.
func reyloHexHeld[T []byte | *[]byte](n int, exactly bool, unit string, v T) any {
	if held, refused := reyloBytesHeld(n, exactly, unit, v).(reyloUnwritten); refused {
		return held
	}
	return reyloHex(v)
}
`},
	"reyloInPage": {imports: []string{"fmt", "strings", "unicode/utf8"}, needs: []string{"reyloUnwritten"}, src: `// reyloInPage is text as it is sent, or an error for a character past ASCII that a varchar's code page, whose are page,
// doesn't have: SQL Server writes a ? for it, or one that looks like it, and reports nothing.
func reyloInPage(page string, held any) any {
	text, _ := held.(string)
	for _, c := range text {
		if c >= utf8.RuneSelf && !strings.ContainsRune(page, c) {
			return reyloUnwritten{fmt.Errorf("it has the character %c, which a varchar may not have in the database's code page: cast it as nvarchar", c)}
		}
	}
	return held
}
`},
	"reyloCastHeld": {needs: []string{"reyloDeclared", "reyloNamed", "reyloUnwritten"}, src: `// reyloCastHeld is p, or an error that names the parameter where held is one: SQL Server's cast would cut the value.
func reyloCastHeld(parameter string, held any, p reyloParam) reyloParam {
	if _, refused := held.(reyloUnwritten); refused {
		p.value = reyloNamed(parameter, held)
	}
	return p
}
`},
	"reyloWithin": {needs: []string{"reyloKeeps"}, src: `// reyloWithin writes a decimal as write does, or is an error where the type of its member would round it.
func reyloWithin[T any](whole, scale int, write func(T) (*string, error)) func(T) (*string, error) {
	return func(v T) (*string, error) {
		s, err := write(v)
		if err == nil && s != nil {
			err = reyloKeeps(*s, whole, scale)
		}
		return s, err
	}
}
`},
	"reyloCut": {needs: []string{"reyloCutText"}, src: `// reyloCut writes a time as write does, cut to the digits of a second that the type of its member keeps.
func reyloCut[T any](digits int, write func(T) (*string, error)) func(T) (*string, error) {
	return func(v T) (*string, error) {
		s, err := write(v)
		if err != nil || s == nil {
			return s, err
		}
		cut := reyloCutText(*s, digits)
		return &cut, nil
	}
}
`},
	"reyloValueWithin": {needs: []string{"reyloKeeps", "reyloNumberText", "reyloUnwritten"}, src: `// reyloValueWithin is a decimal's text as it is sent, or an error where the type written for it would round it.
func reyloValueWithin(whole, scale int, v *string) any {
	if v == nil {
		return nil
	}
	text, err := reyloNumberText(*v)
	if err == nil {
		err = reyloKeeps(text, whole, scale)
	}
	if err != nil {
		return reyloUnwritten{err}
	}
	return text
}
`},
	"reyloNumberText": {imports: []string{"fmt", "regexp", "strings"}, src: `var reyloNumberForm = regexp.MustCompile("^[+-]?([0-9]+[.]?[0-9]*|[.][0-9]+)([eE][+-]?[0-9]+)?$")

// reyloNumberText is a number's text without the spaces around it, of which MySQL knows only some, or an error where it is
// none. MySQL would read the number other text begins with, 1,234.56 as 1, and SQL Server the money 15 in 1,5, and 0 in none.
func reyloNumberText(v string) (string, error) {
	text := strings.TrimSpace(v)
	if !reyloNumberForm.MatchString(text) {
		return "", fmt.Errorf("%q is no number", v)
	}
	return text, nil
}
`},
	"reyloMySQLDecimal": {needs: []string{"reyloNumberText", "reyloUnwritten"}, src: `// reyloMySQLDecimal is a decimal's text as it is sent, or an error where it is none.
func reyloMySQLDecimal(v *string) any {
	if v == nil {
		return nil
	}
	text, err := reyloNumberText(*v)
	if err != nil {
		return reyloUnwritten{err}
	}
	return text
}
`},
	"reyloMySQLWithin": {needs: []string{"reyloMySQLDecimal", "reyloValueWithin"}, src: `// reyloMySQLWithin is a decimal's text as it is sent, or an error where the type written for it would round it.
func reyloMySQLWithin(whole, scale int, v *string) any {
	sent := reyloMySQLDecimal(v)
	if text, ok := sent.(string); ok {
		return reyloValueWithin(whole, scale, &text)
	}
	return sent
}
`},
	"reyloKeptTime": {imports: []string{"math", "strings", "time"}, needs: []string{"reyloDeclared"}, src: `// reyloKeptTime declares a time as the type the statement gives it, which a result takes or arithmetic needs, with a
// finer one cut to the digits of a second it has.
func reyloKeptTime(typ string, digits int, v any) reyloParam {
	if t, ok := v.(*time.Time); ok {
		if v = nil; t != nil {
			v = *t
		}
	}
	switch t := v.(type) {
	case string:
		// A time of day.
		if whole, fraction, ok := strings.Cut(t, "."); ok && len(fraction) > digits {
			v = strings.TrimSuffix(whole+"."+fraction[:digits], ".")
		}
	case time.Time:
		switch typ {
		case "smalldatetime":
			v = t.Truncate(time.Minute)
		case "datetime":
			// Its ticks are 1/300 of a second: .000, .003 and .007 to the millisecond, and .0066667 is the last too.
			past, tick := time.Duration(t.Nanosecond()%1e7), time.Duration(0)
			switch {
			case past >= 6666700:
				tick = 7 * time.Millisecond
			case past >= 3*time.Millisecond:
				tick = 3 * time.Millisecond
			}
			v = t.Add(tick - past)
		default:
			v = t.Truncate(time.Duration(math.Pow10(9 - digits)))
		}
	}
	return reyloParam{typ, v}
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
			return fmt.Errorf("%s is no 64-bit integer", b)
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
	return fmt.Errorf("%s is no 64-bit integer", b)
}
`},
	"JSONFloat": {imports: []string{"encoding/json", "errors", "math", "strconv"}, src: `// JSONFloat is a number inside a JSON document. SQLite writes an infinity as one past float64's range, and
// reads that back as one.
type JSONFloat float64

func (f *JSONFloat) UnmarshalJSON(b []byte) error {
	v, err := strconv.ParseFloat(string(b), 64)
	if err != nil && !errors.Is(err, strconv.ErrRange) {
		return err
	}
	*f = JSONFloat(v)
	return nil
}

func (f JSONFloat) MarshalJSON() ([]byte, error) {
	switch v := float64(f); {
	case math.IsInf(v, 1):
		return []byte("9e999"), nil
	case math.IsInf(v, -1):
		return []byte("-9e999"), nil
	}
	return json.Marshal(float64(f))
}
`},
}

// rowsHelper finds the names of a composite's fields in the database a statement runs on.
const rowsHelper = `// reyloRows names the composite types among a statement's columns. pgx hands it the connection the
// statement runs on, which it asks once how its database orders their fields. Postgres sends those by
// position alone, and another database may order them otherwise than the one this code was generated on:
// a table made by migrations often does.
type reyloRows []string

func (labels reyloRows) RewriteQuery(ctx context.Context, conn *pgx.Conn, sql string, args []any) (string, []any, error) {
	if err := reyloAsk(ctx, conn, labels); err != nil {
		return "", nil, err
	}
	return sql, args, nil
}

// reyloComposite is a composite type as the database this code was generated on has it.
type reyloComposite struct {
	name   string
	fields []string
	inner  map[string]string // the composite type each field holds, by the field's name
}

// reyloDatabase is what a connection's database says of the composite types this package uses, nil for a
// connection that is no real one.
type reyloDatabase struct {
	asked map[string]bool // the names it was asked for
	types map[uint32]reyloType
}

// reyloType is a type in the database: the one its values are made of (an array's elements, a domain's
// base), 0 for none, and a composite's fields in order.
type reyloType struct {
	Of    uint32
	Names []string
	Types []uint32
}

// reyloTypesSQL is every composite type of the names given, in any schema, and every type their fields lead to,
// each with the domains over it, whose array the database names a column by.
const reyloTypesSQL = "with recursive t(oid) as (" +
	"select oid from pg_catalog.pg_type where typtype = 'c' and typname = any($1::name[]) " +
	"union " +
	"select n.oid from t join pg_catalog.pg_type p on p.oid = t.oid cross join lateral (" +
	"select a.atttypid from pg_catalog.pg_attribute a where p.typrelid <> 0 and a.attrelid = p.typrelid and a.attnum > 0 and not a.attisdropped " +
	"union all select p.typbasetype union all select p.typelem union all select p.typarray " +
	"union all select d.oid from pg_catalog.pg_type d where d.typtype = 'd' and d.typbasetype = p.oid) n(oid) where n.oid >= 10000) " +
	"select p.oid, coalesce(nullif(p.typbasetype, 0), p.typelem), " +
	"array(select a.attname::text from pg_catalog.pg_attribute a where p.typrelid <> 0 and a.attrelid = p.typrelid and a.attnum > 0 and not a.attisdropped order by a.attnum), " +
	"array(select a.atttypid from pg_catalog.pg_attribute a where p.typrelid <> 0 and a.attrelid = p.typrelid and a.attnum > 0 and not a.attisdropped order by a.attnum) " +
	"from t join pg_catalog.pg_type p on p.oid = t.oid"

// reyloKey is what a connection keeps its reyloDatabase under, this package's own.
var reyloKey = reflect.TypeFor[reyloDatabase]().PkgPath()

// reyloAsk keeps on conn what its database says of the types labels name, asked where it hasn't said it yet.
func reyloAsk(ctx context.Context, conn *pgx.Conn, labels []string) error {
	if conn == nil {
		return nil
	}
	data := conn.PgConn().CustomData()
	db, ok := data[reyloKey].(*reyloDatabase)
	if !ok {
		db = &reyloDatabase{map[string]bool{}, map[uint32]reyloType{}}
		data[reyloKey] = db
	}
	var names []string
	for _, label := range labels {
		if name := reyloComposites[label].name; !db.asked[name] {
			names = append(names, name)
		}
	}
	if len(names) == 0 {
		return nil
	}
	// One round trip, and no statement left prepared.
	mode := pgx.QueryExecModeExec
	if conn.Config().DefaultQueryExecMode == pgx.QueryExecModeSimpleProtocol {
		mode = pgx.QueryExecModeSimpleProtocol
	}
	rows, err := conn.Query(ctx, reyloTypesSQL, mode, names)
	if err != nil {
		return err
	}
	defer rows.Close()
	types := map[uint32]reyloType{}
	for rows.Next() {
		var oid uint32
		var t reyloType
		if err := rows.Scan(&oid, &t.Of, &t.Names, &t.Types); err != nil {
			return err
		}
		types[oid] = t
	}
	if err := rows.Err(); err != nil {
		return err
	}
	if len(db.asked) == 0 {
		clear(db.types)
	}
	maps.Copy(db.types, types)
	for _, name := range names {
		db.asked[name] = true
	}
	return nil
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
