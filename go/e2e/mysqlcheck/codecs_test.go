package mysqlcheck

import (
	"database/sql"
	"os"
	"strings"
	"testing"

	"cloud.google.com/go/civil"
	"github.com/shopspring/decimal"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqlcodecs"
)

// TestCodecs writes and reads a table as the Go types codecs.yaml names, whichever way the driver gives
// a time.
func TestCodecs(t *testing.T) {
	for _, options := range []string{"", "parseTime=true&loc=America%2FNew_York"} {
		ctx := t.Context()
		db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), options))
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		if _, err := db.ExecContext(ctx, "truncate invoices"); err != nil {
			t.Fatal(err)
		}
		date := civil.Date{Year: 2026, Month: 12, Day: 29}
		at := civil.DateTime{Date: date, Time: civil.Time{Hour: 23, Minute: 59, Nanosecond: 345678000}}
		discount := decimal.RequireFromString("-0.01")
		full := mysqlcodecs.InsertInvoiceQuery{ID: 1, Total: decimal.RequireFromString("123456789012345678.75"), Discount: &discount, Due: date, Paid: &date, SentAt: at, OpenedAt: &at, SeenAt: civil.DateTime{Date: date}}
		if n, err := full.Run(ctx, db); err != nil || n != 1 {
			t.Fatalf("insert %d %v", n, err)
		}
		r, err := mysqlcodecs.GetInvoiceQuery{ID: 1}.Run(ctx, db)
		if err != nil || r == nil || !r.Total.Equal(full.Total) || !r.Discount.Equal(discount) || r.Due != date || *r.Paid != date || r.SentAt != at || *r.OpenedAt != at || !r.Doc.Total.Equal(full.Total) || !r.Doc.Discount.Equal(discount) || r.Doc.Due != "2026-12-29" {
			t.Fatalf("read %+v %v", r, err)
		}
		if _, err := (mysqlcodecs.InsertInvoiceQuery{ID: 2, Total: r.Doc.Total, Due: r.Due, SentAt: r.SentAt, SeenAt: at}).Run(ctx, db); err != nil {
			t.Fatal(err)
		}
		if r, err := (mysqlcodecs.GetInvoiceQuery{ID: 2}).Run(ctx, db); err != nil || r.Discount != nil || r.Paid != nil || r.OpenedAt != nil || r.Doc.Discount != nil {
			t.Fatalf("nulls %+v %v", r, err)
		}
		member := mysqlcodecs.InsertInvoicesInvoice{ID: 3, Total: full.Total, Due: "2026-12-29", SentAt: "2026-12-29 12:00:00", SeenAt: "2026-12-29 12:00:00"}
		if n, err := (mysqlcodecs.InsertInvoicesQuery{Invoices: []mysqlcodecs.InsertInvoicesInvoice{member}}).Run(ctx, db); err != nil || n != 1 {
			t.Fatalf("rows %d %v", n, err)
		}
		var total string
		if err := db.QueryRowContext(ctx, "select total from invoices where id = 3").Scan(&total); err != nil || total != "123456789012345678.75" {
			t.Fatalf("a row's decimal was written as %s %v", total, err)
		}
		// A time finer than MySQL's is the last microsecond before it, not the next day.
		late := full
		late.ID, late.SentAt.Time = 5, civil.Time{Hour: 23, Minute: 59, Second: 59, Nanosecond: 999999999}
		if _, err := late.Run(ctx, db); err != nil {
			t.Fatal(err)
		}
		if r, err := (mysqlcodecs.GetInvoiceQuery{ID: 5}).Run(ctx, db); err != nil || r.SentAt.Date != date {
			t.Errorf("read %+v %v", r, err)
		}
		bad := full
		bad.ID, bad.Due = 4, civil.Date{Year: 2026, Month: 2, Day: 30}
		if _, err := bad.Run(ctx, db); err == nil || !strings.Contains(err.Error(), "2026-02-30") {
			t.Errorf("30 February: %v", err)
		}
	}
}
