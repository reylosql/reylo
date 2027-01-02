package mysqlcheck

import (
	"database/sql"
	"encoding/json"
	"math"
	"os"
	"strings"
	"testing"
	"time"

	"cloud.google.com/go/civil"
	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqlcodecs"
	"github.com/reylosql/reylo/go/e2e/mysqldb"
	"github.com/reylosql/reylo/go/e2e/mysqlplain"
	"github.com/shopspring/decimal"
)

// TestLimits gives a row's member and a cast values one unit past what their types keep: a time is cut and never
// rounded up, on the last instant of a day, and a number is refused by name.
func TestLimits(t *testing.T) {
	for _, params := range []string{"", "parseTime=true&loc=America%2FNew_York", "interpolateParams=true"} {
		t.Run(params, func(t *testing.T) {
			db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), params))
			if err != nil {
				t.Fatal(err)
			}
			defer db.Close()
			tx, err := db.BeginTx(t.Context(), nil)
			if err != nil {
				t.Fatal(err)
			}
			defer tx.Rollback()
			zone := time.UTC
			if strings.Contains(params, "loc") {
				if zone, err = time.LoadLocation("America/New_York"); err != nil {
					t.Fatal(err)
				}
			}
			at := "2026-12-31 23:59:59.999999"
			for given, want := range map[string]string{at: "2026-12-31 23:59:59", "2026-01-02T03:04:05.9": "2026-01-02 03:04:05", "2026-01-02 03:04": "2026-01-02 03:04:00", "2026-01-02": "2026-01-02 00:00:00"} {
				if _, err := (mysqldb.InsertMembersQuery{Members: []mysqldb.InsertMembersMember{{Email: given, At: &given}}}).Run(t.Context(), tx); err != nil {
					t.Fatal(err)
				}
				var stored string
				if err := tx.QueryRow("select cast(at as char) from members where email = '" + given + "'").Scan(&stored); err != nil || stored != want {
					t.Errorf("a datetime member of %s is stored as %s %v", given, stored, err)
				}
			}
			// MySQL moves one with an offset to the session's time zone, and reads a time of day as a date.
			for _, given := range []string{"2026-01-02T03:04:05+02:00", "2026-01-02T03:04:05Z", "10:11:12", "20260102030405", "2026-01-02 03.04.05", "2026-02-30 00:00:00"} {
				if _, err := (mysqldb.InsertMembersQuery{Members: []mysqldb.InsertMembersMember{{Email: given, At: &given}}}).Run(t.Context(), tx); err == nil || !strings.Contains(err.Error(), "parameter :members: row 1: member at: \""+given+"\" is no ") {
					t.Errorf("a datetime member of %s: %v", given, err)
				}
			}
			for balance, want := range map[string]string{"9999999999.990": "", "-0.005": "3 digits after the point, and its type keeps 2", "10000000000": "11 digits before the point, and its type takes 10"} {
				_, err := mysqldb.InsertUsersDefaultsQuery{Users: []mysqldb.InsertUsersDefaultsUser{{Email: balance, Name: "L", Balance: &balance}}}.Run(t.Context(), tx)
				if (err == nil) != (want == "") || err != nil && !strings.Contains(err.Error(), "parameter :users: row 1: member balance: it has "+want) {
					t.Errorf("a balance of %s: %v", balance, err)
				}
			}
			last := time.Date(2026, 12, 31, 23, 59, 59, 999999999, zone)
			q := mysqldb.CastLimitsQuery{Total: "\u00a09999.990 ", At: last, Bare: last, Span: 838*time.Hour + 59*time.Minute + 58*time.Second + 999999*time.Microsecond}
			r, err := q.Run(t.Context(), tx)
			if err != nil {
				t.Fatal(err)
			}
			b, _ := json.Marshal([]any{r.Total, r.At.Format("2006-01-02 15:04:05.999999"), r.Bare.Format("2006-01-02 15:04:05.999999"), *r.Span})
			if want := `["9999.99","2026-12-31 23:59:59.999","2026-12-31 23:59:59.999999",3020398900000000]`; string(b) != want {
				t.Errorf("read %s, not %s", b, want)
			}
			// MySQL would read the number other text begins with.
			for _, total := range []string{"1,234.56", "1.23xyz", "", "0x1F"} {
				bad := q
				bad.Total = total
				if _, err := bad.Run(t.Context(), tx); err == nil || !strings.Contains(err.Error(), "parameter :total: \""+total+"\" is no number") {
					t.Errorf("a decimal of %q: %v", total, err)
				}
			}
			// A time whose parts could be a date's.
			q.Span = 10*time.Hour + 5*time.Minute + 20*time.Second
			if r, err := q.Run(t.Context(), tx); err != nil || *r.Span != q.Span {
				t.Errorf("a time of 10:05:20: %+v %v", r, err)
			}
			q.Total = "1.235"
			if _, err := q.Run(t.Context(), tx); err == nil || !strings.Contains(err.Error(), "cast_limits.sql: parameter :total: it has 3 digits after the point, and its type keeps 2") {
				t.Errorf("a finer decimal in a cast: %v", err)
			}
			// The same as the Go types codecs.yaml names.
			day := civil.DateTime{Date: civil.Date{Year: 2026, Month: 12, Day: 31}, Time: civil.Time{Hour: 23, Minute: 59, Second: 59, Nanosecond: 999999999}}
			if _, err := (mysqlcodecs.InsertMembersQuery{Members: []mysqlcodecs.InsertMembersMember{{Email: "civil@x", At: &day}}}).Run(t.Context(), tx); err != nil {
				t.Fatal(err)
			}
			var stored string
			if err := tx.QueryRow("select cast(at as char) from members where email = 'civil@x'").Scan(&stored); err != nil || stored != "2026-12-31 23:59:59" {
				t.Errorf("a civil.DateTime member is stored as %s %v", stored, err)
			}
			coded := mysqlcodecs.CastLimitsQuery{Total: decimal.RequireFromString("9999.990"), At: day, Bare: day}
			cr, err := coded.Run(t.Context(), tx)
			if err != nil {
				t.Fatal(err)
			}
			if got := cr.Total.String() + " " + cr.At.String() + " " + cr.Bare.String(); got != "9999.99 2026-12-31T23:59:59.999000000 2026-12-31T23:59:59.999999000" {
				t.Errorf("under the codecs, read %s", got)
			}
			for total, want := range map[string]string{"1.235": "it has 3 digits after the point", "1000000": "it has 7 digits before the point"} {
				coded.Total = decimal.RequireFromString(total)
				if _, err := coded.Run(t.Context(), tx); err == nil || !strings.Contains(err.Error(), "parameter :total: "+want) {
					t.Errorf("a decimal.Decimal of %s: %v", total, err)
				}
			}
		})
	}
}

// TestRealTimes gives days and times there aren't, and ones MySQL doesn't hold, in each Go type. A cast makes one a null,
// which turns off a filter such as `:until::date is null or day <= :until::date`, or the nearest time it has.
func TestRealTimes(t *testing.T) {
	ctx := t.Context()
	for _, params := range []string{"", "parseTime=true", "interpolateParams=true"} {
		t.Run(params, func(t *testing.T) {
			db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), params))
			if err != nil {
				t.Fatal(err)
			}
			defer db.Close()
			is := func(what string, err error) {
				t.Helper()
				if err == nil || !strings.Contains(err.Error(), "is no real date or time") && !strings.Contains(err.Error(), "is no civil.DateTime") {
					t.Errorf("%s: %v", what, err)
				}
			}
			for _, day := range []string{"2026-02-30", "2026-13-01", "2026-00-10", "0000-00-00", "12026-01-01"} {
				_, err := mysqlplain.UsersBornQuery{Born: day}.Run(ctx, db)
				is(day, err)
			}
			for _, at := range []string{"2026-02-30T10:00", "2026-02-10T24:00:00", "2026-02-10 23:59:60", "0000-00-00 00:00:00", "2026-02-29"} {
				_, err := mysqlplain.CastLimitsQuery{Total: 1, At: at, Bare: "2026-02-10"}.Run(ctx, db)
				is(at, err)
			}
			for _, day := range []civil.Date{{}, {Year: 2026, Month: 2, Day: 30}, {Year: 20260, Month: 2, Day: 3}} {
				_, err := mysqlcodecs.UsersBornQuery{Born: day}.Run(ctx, db)
				is(day.String(), err)
				_, err = mysqlcodecs.CastLimitsQuery{At: civil.DateTime{Date: day}, Bare: civil.DateTime{Date: civil.Date{Year: 2026, Month: 2, Day: 3}}}.Run(ctx, db)
				is(day.String(), err)
			}
			_, err = mysqlcodecs.InsertInvoicesQuery{Invoices: []mysqlcodecs.InsertInvoicesInvoice{{ID: 91, SentAt: civil.DateTimeOf(time.Unix(1, 0)), SeenAt: civil.DateTimeOf(time.Unix(1, 0)), Due: civil.Date{Year: 2026, Month: 2, Day: 30}}}}.Run(ctx, db)
			if is("a member", err); err != nil && !strings.Contains(err.Error(), "row 1: member due: ") {
				t.Errorf("a member: %v", err)
			}
			for _, year := range []int{-1, 10000} {
				_, err := mysqldb.UsersBornQuery{Born: time.Date(year, 1, 1, 0, 0, 0, 0, time.UTC)}.Run(ctx, db)
				is("a year", err)
				if _, err := (mysqldb.CastLimitsQuery{Total: "1", At: time.Date(year, 1, 1, 0, 0, 0, 0, time.UTC)}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "year is not in the range") {
					t.Errorf("the year %d: %v", year, err)
				}
			}
			// The last two are what subtracting a time nobody set gives.
			for _, span := range []time.Duration{839 * time.Hour, -839 * time.Hour, math.MaxInt64, math.MinInt64} {
				if _, err := (mysqldb.CastLimitsQuery{Total: "1", Span: span}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "is longer than MySQL's TIME") {
					t.Errorf("%v: %v", span, err)
				}
			}
			for _, year := range []int16{26, 1900, 2156, -1} {
				if _, err := (mysqldb.CastLimitsQuery{Total: "1", Joined: year}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "parameter :joined: ") || !strings.Contains(err.Error(), "is no YEAR of MySQL's") {
					t.Errorf("the year %d: %v", year, err)
				}
			}
			// The zero time, which the driver writes as 0000-00-00, is the first instant of the year 1.
			if r, err := (mysqldb.CastLimitsQuery{Total: "1"}).Run(ctx, db); err != nil || !r.At.IsZero() || !r.Bare.IsZero() {
				t.Errorf("the zero time: %+v %v", r, err)
			}
			// A time of day taken from a date and time is its own, at midnight too, which the driver writes as a date alone.
			for at, want := range map[time.Time]string{time.Date(2026, 1, 2, 0, 0, 0, 0, time.UTC): "00:00:00", time.Date(2026, 1, 2, 10, 11, 12, 0, time.UTC): "10:11:12", {}: "00:00:00"} {
				if r, err := (mysqldb.ClockOfQuery{At: at}).Run(ctx, db); err != nil || *r.Clock != want {
					t.Errorf("the clock of %v: %+v %v", at, r, err)
				}
				if r, err := (mysqlcodecs.ClockOfQuery{At: civil.DateTimeOf(at)}).Run(ctx, db); err != nil || *r.Clock != want {
					t.Errorf("the clock of a civil %v: %+v %v", at, r, err)
				}
			}
			for at, want := range map[string]string{"2026-01-02T10:11:12": "10:11:12", "2026-01-02": "00:00:00", "2026-01-02T10:11": "10:11:00"} {
				if r, err := (mysqlplain.ClockOfQuery{At: at}).Run(ctx, db); err != nil || *r.Clock != want {
					t.Errorf("the clock of %s: %+v %v", at, r, err)
				}
			}
			// A cast makes text that isn't UTF-8 a null.
			if r, err := (mysqldb.ClockOfQuery{Word: "caf\xe9"}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "parameter :word: it isn't valid UTF-8") {
				t.Errorf("text that isn't UTF-8: %+v %v", r, err)
			}
			if _, err := (mysqldb.InsertUserQuery{Email: "caf\xe9", Name: "L", Role: "admin", Balance: "1"}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "parameter :email: it isn't valid UTF-8") {
				t.Errorf("text that isn't UTF-8: %v", err)
			}
			var text string
			if _, err := db.ExecContext(ctx, "delete from invoices where id = 90"); err != nil {
				t.Fatal(err)
			}
			if _, err := (mysqldb.InsertInvoiceQuery{ID: 90, Total: "1", SeenAt: time.Unix(1, 0)}).Run(ctx, db); err != nil {
				t.Fatal(err)
			}
			if err := db.QueryRowContext(ctx, "select concat_ws(' ', due, sent_at) from invoices where id = 90").Scan(&text); err != nil || text != "0001-01-01 0001-01-01 00:00:00.000000" {
				t.Errorf("the zero time is stored as %s %v", text, err)
			}
			if _, err := db.ExecContext(ctx, "delete from invoices where id = 90"); err != nil {
				t.Fatal(err)
			}
		})
	}
}
