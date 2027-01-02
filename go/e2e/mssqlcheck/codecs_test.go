package mssqlcheck

import (
	"database/sql"
	"encoding/json"
	"os"
	"reflect"
	"strings"
	"testing"
	"time"
	"uuid"

	"cloud.google.com/go/civil"
	guuid "github.com/google/uuid"
	"github.com/shopspring/decimal"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mssqlcodecs"
	"github.com/reylosql/reylo/go/e2e/mssqldb"
	"github.com/reylosql/reylo/go/e2e/mssqlplain"
)

func open(t *testing.T) *sql.DB {
	db, err := sql.Open("sqlserver", dsn.SQLServer(os.Getenv("SQLSERVER_URL")))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { db.Close() })
	if _, err := db.ExecContext(t.Context(), "delete from invoices"); err != nil {
		t.Fatal(err)
	}
	return db
}

// TestTimes writes and reads a time of day as its text.
func TestTimes(t *testing.T) {
	ctx, db := t.Context(), open(t)
	closes := "17:30:00"
	q := mssqldb.InsertInvoiceQuery{ID: guuid.New(), Total: "1.50", Due: time.Date(2026, 12, 29, 0, 0, 0, 0, time.UTC), SentAt: time.Date(2026, 12, 29, 0, 0, 0, 0, time.UTC), Opens: "09:00:00.1234567", Closes: &closes}
	if _, err := q.Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	if r, err := (mssqldb.GetInvoiceQuery{ID: q.ID}).Run(ctx, db); err != nil || r == nil || r.Opens != q.Opens || *r.Closes != closes {
		t.Fatalf("times %+v %v", r, err)
	}
	// SQL Server would pass over an offset, and take no text for midnight. A finer time is cut to what it holds.
	for _, opens := range []string{"09:00:00+02:00", "2026-12-29", ""} {
		bad := q
		bad.ID, bad.Opens = guuid.New(), opens
		if _, err := bad.Run(ctx, db); err == nil || !strings.Contains(err.Error(), "is no time of day's text") {
			t.Errorf("%q: %v", opens, err)
		}
	}
	q.ID, q.Opens = guuid.New(), "23:59:59.999999999"
	if _, err := q.Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	if r, err := (mssqldb.GetInvoiceQuery{ID: q.ID}).Run(ctx, db); err != nil || r.Opens != "23:59:59.9999999" {
		t.Errorf("times %+v %v", r, err)
	}
}

// TestKeptTimes cuts a time finer than its parameter's type where a result takes that type, or arithmetic does, and
// never to a later one.
func TestKeptTimes(t *testing.T) {
	ctx, db := t.Context(), open(t)
	if _, err := db.ExecContext(ctx, "delete from codes"); err != nil {
		t.Fatal(err)
	}
	stored := time.Date(2026, 1, 2, 12, 0, 0, 3e6, time.UTC)
	row, err := mssqldb.InsertCodeQuery{Code: "kept", At: &stored}.Run(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	for given, want := range map[time.Time]time.Time{
		time.Date(2026, 1, 3, 23, 59, 59, 999999999, time.UTC): time.Date(2026, 1, 3, 23, 59, 59, 997e6, time.UTC),
		time.Date(2026, 1, 3, 23, 59, 45, 5e6, time.UTC):       time.Date(2026, 1, 3, 23, 59, 45, 3e6, time.UTC),
		time.Date(2026, 1, 3, 23, 59, 45, 2e6, time.UTC):       time.Date(2026, 1, 3, 23, 59, 45, 0, time.UTC),
	} {
		rows, err := mssqldb.CodeTimesQuery{ID: row.ID, At: given, Minute: given, Clock: given.Format("15:04:05.9999999")}.Run(ctx, db)
		if err != nil || len(rows) != 2 {
			t.Fatalf("%s: %+v %v", given, rows, err)
		}
		if r := rows[1]; !r.At.Equal(want) || !r.Minute.Equal(given.Truncate(time.Minute)) || r.Clock == nil || *r.Clock != given.Format("15:04:05.000") || !rows[0].At.Equal(stored) {
			t.Errorf("%s: read %v, %v and %v", given, r.At, r.Minute, *r.Clock)
		}
	}
	for since, want := range map[time.Time]int{stored.Add(24*time.Hour - 2*time.Millisecond): 1, stored.Add(24 * time.Hour): 0} {
		if ids, err := (mssqldb.CodesSinceQuery{Since: since}).Run(ctx, db); err != nil || len(ids) != want {
			t.Errorf("since %s: %+v %v", since, ids, err)
		}
	}
	// A datetime's ticks are 1/300 of a second, so a time between two of them is compared as it is, inside dateadd too.
	for from, want := range map[time.Time]int{stored: 1, stored.Add(1500 * time.Microsecond): 0, stored.Add(1500*time.Microsecond - time.Hour): 1} {
		if codes, err := (mssqldb.CodesWithinQuery{From: from}).Run(ctx, db); err != nil || len(codes) != want {
			t.Errorf("within an hour of %s: %+v %v", from, codes, err)
		}
	}
}

// TestCodecs writes and reads the same table as the Go types codecs.yaml names.
func TestCodecs(t *testing.T) {
	ctx, db := t.Context(), open(t)
	date := civil.Date{Year: 2026, Month: 12, Day: 29}
	noon := civil.Time{Hour: 12, Nanosecond: 123456700}
	discount, opened, closes := decimal.RequireFromString("-0.0001"), civil.DateTime{Date: date, Time: civil.Time{Hour: 9, Minute: 30}}, civil.Time{Hour: 17}
	full := mssqlcodecs.InsertInvoiceQuery{ID: uuid.New(), Total: decimal.RequireFromString("123456789012345678.75"), Discount: &discount, Due: date, Paid: &date, SentAt: civil.DateTime{Date: date, Time: noon}, OpenedAt: &opened, Opens: noon, Closes: &closes}
	if n, err := full.Run(ctx, db); err != nil || n != 1 {
		t.Fatalf("insert %d %v", n, err)
	}
	r, err := mssqlcodecs.GetInvoiceQuery{ID: full.ID}.Run(ctx, db)
	if err != nil || r == nil || r.ID != full.ID || !r.Total.Equal(full.Total) || !r.Discount.Equal(discount) || r.Due != date || *r.Paid != date || r.SentAt != full.SentAt || *r.OpenedAt != opened || r.Opens != noon || *r.Closes != closes {
		t.Fatalf("read %+v %v", r, err)
	}
	if d := r.Doc; d.ID != full.ID || !d.Total.Equal(full.Total) || !d.Discount.Equal(discount) || d.Due != date {
		t.Fatalf("document %+v", d)
	}
	// The UUID is the one SQL Server writes as text.
	var text string
	if err := db.QueryRowContext(ctx, "select convert(nvarchar(36), id) from invoices").Scan(&text); err != nil || !strings.EqualFold(text, full.ID.String()) {
		t.Fatalf("id %s is %s in SQL Server %v", full.ID, text, err)
	}
	one := mssqlcodecs.InsertInvoiceQuery{ID: uuid.New(), Total: r.Doc.Total, Due: r.Due, SentAt: r.SentAt, Opens: r.Opens}
	if _, err := one.Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	if r, err := (mssqlcodecs.GetInvoiceQuery{ID: one.ID}).Run(ctx, db); err != nil || r.Discount != nil || r.Paid != nil || r.OpenedAt != nil || r.Closes != nil || r.Doc.Discount != nil {
		t.Fatalf("nulls %+v %v", r, err)
	}
	// A date no calendar holds is an error, not the one after it, and so are the zero date and one past
	// SQL Server's last.
	for _, due := range []civil.Date{{Year: 2026, Month: 2, Day: 30}, {}, {Year: 10000, Month: 1, Day: 1}} {
		bad := one
		bad.ID, bad.Due = uuid.New(), due
		if _, err := bad.Run(ctx, db); err == nil || !strings.Contains(err.Error(), "is no civil.Date") {
			t.Errorf("%v: %v", due, err)
		}
	}
}

// TestPlain writes and reads decimals as float64, and dates and times as text.
func TestPlain(t *testing.T) {
	ctx, db := t.Context(), open(t)
	discount, paid, opened, closes := -0.0001, "9999-12-31", "2026-12-29T09:30:00", "17:00:00"
	q := mssqlplain.InsertInvoiceQuery{ID: guuid.New(), Total: 1234.5, Discount: &discount, Due: "0001-01-01", Paid: &paid, SentAt: "2026-12-29T10:11:12.1234567", OpenedAt: &opened, Opens: "09:00:00", Closes: &closes}
	if _, err := q.Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	r, err := mssqlplain.GetInvoiceQuery{ID: q.ID}.Run(ctx, db)
	if err != nil || r == nil {
		t.Fatalf("get %v %v", r, err)
	}
	if got := (mssqlplain.InsertInvoiceQuery{ID: r.ID, Total: r.Total, Discount: r.Discount, Due: r.Due, Paid: r.Paid, SentAt: r.SentAt, OpenedAt: r.OpenedAt, Opens: r.Opens, Closes: r.Closes}); !reflect.DeepEqual(got, q) || r.Doc.Total != 1234.5 || r.Doc.Due != q.Due {
		t.Errorf("read %+v\nwrote %+v", r, q)
	}
	// A datetime read is the one its row holds, whose ticks are 1/300 of a second, and none after itself.
	if _, err := db.ExecContext(ctx, "delete from codes; insert into codes (code, at) values ('tick', '2026-12-29T10:11:12.003')"); err != nil {
		t.Fatal(err)
	}
	ticks, err := mssqlplain.CodesAfterQuery{At: "2026-12-29"}.Run(ctx, db)
	if err != nil || len(ticks) != 1 || ticks[0].At != "2026-12-29T10:11:12.003" {
		t.Fatalf("read %+v %v", ticks, err)
	}
	if after, err := (mssqlplain.CodesAfterQuery{At: ticks[0].At}).Run(ctx, db); err != nil || len(after) != 0 {
		t.Errorf("after itself %+v %v", after, err)
	}
	// Text SQL Server would take for another value is an error.
	for want, change := range map[string]func(q *mssqlplain.InsertInvoiceQuery){
		`"2026-12-29T10:11:12+02:00" is no text of the form`: func(q *mssqlplain.InsertInvoiceQuery) { q.SentAt = "2026-12-29T10:11:12+02:00" },
		`"0000-01-01" is no text of the form`:                func(q *mssqlplain.InsertInvoiceQuery) { q.Due = "0000-01-01" },
		`"2026-02-30" is no text of the form`:                func(q *mssqlplain.InsertInvoiceQuery) { q.Due = "2026-02-30" },
	} {
		bad := q
		bad.ID = guuid.New()
		change(&bad)
		if _, err := bad.Run(ctx, db); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%s: %v", want, err)
		}
	}
	// A decimal no float64 is, is an error and never the nearest one.
	if _, err := db.ExecContext(ctx, "update invoices set total = 123456789012345678.91"); err != nil {
		t.Fatal(err)
	}
	if r, err := (mssqlplain.GetInvoiceQuery{ID: q.ID}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "a float64 can't hold 123456789012345678.91 exactly") {
		t.Errorf("read %+v %v", r, err)
	}
}

// TestCastLimits gives a cast values one unit past what its type keeps: a time is cut and never rounded up, on the
// last instant of a day, and a number is refused.
func TestCastLimits(t *testing.T) {
	ctx, db := t.Context(), open(t)
	last := time.Date(2026, 12, 31, 23, 59, 59, 999999999, time.UTC)
	q := mssqldb.CastLimitsQuery{Total: "9999.990", At: last, Legacy: last, Minute: last, Opens: "23:59:59.9999999", Price: "-1.20640"}
	r, err := q.Run(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	b, _ := json.Marshal(r)
	if want := `{"total":"9999.99","at":"2026-12-31T23:59:59.999Z","legacy":"2026-12-31T23:59:59.997Z","minute":"2026-12-31T23:59:00Z","opens":"23:59:59","price":"-1.2064"}`; string(b) != want {
		t.Errorf("read %s, not %s", b, want)
	}
	// A datetime's ticks are 1/300 of a second, .0033333 and .0066667, which are .003 and .007 to the millisecond.
	for given, want := range map[int]int{2999999: 0, 3e6: 3e6, 3333300: 3e6, 6e6: 3e6, 6666600: 3e6, 6666700: 7e6, 7e6: 7e6, 999999999: 997e6} {
		q.Legacy = time.Date(2026, 12, 31, 23, 59, 59, given, time.UTC)
		if r, err := q.Run(ctx, db); err != nil || !r.Legacy.Equal(time.Date(2026, 12, 31, 23, 59, 59, want, time.UTC)) {
			t.Errorf("a datetime of %d nanoseconds: %+v %v", given, r, err)
		}
	}
	for total, want := range map[string]string{"1.235": "it has 3 digits after the point, and its type keeps 2", "-1e4": "it has 5 digits before the point, and its type takes 4"} {
		q.Total = total
		if _, err := q.Run(ctx, db); err == nil || !strings.Contains(err.Error(), "cast_limits.sql: parameter :total: "+want) {
			t.Errorf("%s: %v", total, err)
		}
	}
	// The driver would send the last instant of 9999, or the first of year 1.
	for _, given := range []time.Time{time.Date(10000, 1, 1, 0, 0, 0, 0, time.UTC), time.Date(0, 12, 31, 0, 0, 0, 0, time.UTC)} {
		past := q
		past.Total, past.At = "1", given
		if _, err := past.Run(ctx, db); err == nil || !strings.Contains(err.Error(), "cast_limits.sql: parameter :at: the year of ") {
			t.Errorf("%v: %v", given, err)
		}
	}
	q.Total = "1"
	for _, price := range []string{"1.20646", "1000.55555"} {
		q.Price = price
		if _, err := q.Run(ctx, db); err == nil || !strings.Contains(err.Error(), "parameter :price: it has 5 digits after the point, and its type keeps 4") {
			t.Errorf("a money of %s: %v", price, err)
		}
	}
	// SQL Server reads text with no number in it as the money 0, and passes over a comma wherever it is.
	for _, price := range []string{"", "-", " ", "1,5", "$1,000"} {
		q.Price = price
		if _, err := q.Run(ctx, db); err == nil || !strings.Contains(err.Error(), "parameter :price: \""+price+"\" is no number") {
			t.Errorf("a money of %q: %v", price, err)
		}
		if _, err := (mssqldb.InsertInvoiceQuery{Total: "1", Discount: &price}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "parameter :discount: \""+price+"\" is no number") {
			t.Errorf("a money of %q: %v", price, err)
		}
	}
	coded := mssqlcodecs.CastLimitsQuery{Total: decimal.RequireFromString("9999.99"), At: civil.DateTimeOf(last), Legacy: civil.DateTimeOf(last), Minute: civil.DateTimeOf(last), Opens: civil.TimeOf(last), Price: decimal.RequireFromString("-1.2064")}
	cr, err := coded.Run(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	if b, _ := json.Marshal(cr); string(b) != `{"total":"9999.99","at":"2026-12-31T23:59:59.999000000","legacy":"2026-12-31T23:59:59.997000000","minute":"2026-12-31T23:59:00","opens":"23:59:59","price":"-1.2064"}` {
		t.Errorf("under the codecs, read %s", b)
	}
	for _, bad := range []func(*mssqlcodecs.CastLimitsQuery){func(q *mssqlcodecs.CastLimitsQuery) { q.Total = decimal.RequireFromString("10000") }, func(q *mssqlcodecs.CastLimitsQuery) { q.Price = decimal.RequireFromString("0.00001") }} {
		q := coded
		bad(&q)
		if _, err := q.Run(ctx, db); err == nil || !strings.Contains(err.Error(), "the point, and its type") {
			t.Errorf("under the codecs: %v", err)
		}
	}
}
