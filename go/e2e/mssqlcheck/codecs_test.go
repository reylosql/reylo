package mssqlcheck

import (
	"database/sql"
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
	if d := r.Doc; d.ID != full.ID || !d.Total.Equal(full.Total) || !d.Discount.Equal(discount) || d.Due != "2026-12-29" {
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
