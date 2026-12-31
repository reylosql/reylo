package mysqlcheck

import (
	"database/sql"
	"os"
	"slices"
	"testing"
	"time"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqldb"
)

// TestInterpolated computes with a decimal, a float and a time, which MySQL reads as other values from the text the
// driver writes with interpolateParams: '0.15' as a double, 5.0 as an integer, and a time's digits as text.
func TestInterpolated(t *testing.T) {
	ctx := t.Context()
	for _, params := range []string{"", "interpolateParams=true"} {
		db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), params))
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		for _, s := range []string{
			"delete from invoices where id in (901, 902)", "delete from users where email in ('early@x', 'late@x')",
			"insert into invoices (id, total, due, sent_at, opened_at, seen_at) values (901, 1.50, '2026-12-30', now(), now(), now()), (902, 900719925474099.02, '2026-12-30', now(), now(), now())",
			"insert into users (email, name, created_at) values ('early@x', 'a', '2026-12-30 09:30:00'), ('late@x', 'b', '2026-12-30 23:59:59')",
		} {
			if _, err := db.ExecContext(ctx, s); err != nil {
				t.Fatal(s, err)
			}
		}
		r, err := mysqldb.ConvertInvoiceQuery{ID: 901, Rate: "0.15", Low: "1.50", High: "5"}.Run(ctx, db)
		if err != nil || r == nil || r.Converted == nil || *r.Converted != "0.23" {
			t.Errorf("%s: 1.50 * 0.15 is %+v %v", params, r, err)
		}
		q, err := mysqldb.DivideQuery{A: 5, B: 3}.Run(ctx, db)
		if err != nil || q.Quotient == nil || *q.Quotient != 5.0/3 {
			t.Errorf("%s: 5 / 3 is %+v %v", params, q, err)
		}
		var late, early uint64
		if err := db.QueryRowContext(ctx, "select max(if(email = 'late@x', id, 0)), max(if(email = 'early@x', id, 0)) from users").Scan(&late, &early); err != nil {
			t.Fatal(err)
		}
		after, err := mysqldb.WakesAfterQuery{After: 9 * time.Hour}.Run(ctx, db)
		var ids []uint64
		for _, u := range after {
			ids = append(ids, u.ID)
		}
		if err != nil || !slices.Contains(ids, late) || !slices.Contains(ids, early) {
			t.Errorf("%s: after nine are %v, without %d or %d %v", params, ids, early, late, err)
		}
		// In a transaction, a statement left while it still has rows makes way for the next.
		tx, err := db.BeginTx(ctx, nil)
		if err != nil {
			t.Fatal(err)
		}
		var first uint64
		for u, err := range (mysqldb.WakesAfterQuery{After: 9 * time.Hour}).All(ctx, tx) {
			if first = u.ID; err != nil {
				t.Errorf("%s: after nine: %v", params, err)
			}
			break
		}
		if first == 0 {
			t.Errorf("%s: All yielded no one after nine", params)
		}
		if r, err := (mysqldb.ConvertInvoiceQuery{ID: 902, Rate: "1", Low: "900719925474099.03", High: "5"}).Run(ctx, tx); err != nil || r == nil || *r.Matched {
			t.Errorf("%s: a total matched one a cent more: %+v %v", params, r, err)
		}
		if err := tx.Commit(); err != nil {
			t.Error(err)
		}
		if _, err := db.ExecContext(ctx, "delete from users where email in ('early@x', 'late@x')"); err != nil {
			t.Fatal(err)
		}
		if _, err := db.ExecContext(ctx, "delete from invoices where id in (901, 902)"); err != nil {
			t.Fatal(err)
		}
	}
}
