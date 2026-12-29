package pgcheck

import (
	"context"
	"net/netip"
	"os"
	"reflect"
	"strings"
	"testing"
	"time"
	"uuid"

	"cloud.google.com/go/civil"
	guuid "github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgtype"
	"github.com/shopspring/decimal"

	"github.com/reylosql/reylo/go/e2e/pgcodecs"
	"github.com/reylosql/reylo/go/e2e/pgdb"
	"github.com/reylosql/reylo/go/e2e/pgexact"
)

func connect(t *testing.T) *pgx.Conn {
	conn, err := pgx.Connect(t.Context(), os.Getenv("PG_URL"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { conn.Close(context.Background()) })
	if _, err := conn.Exec(t.Context(), "truncate invoices"); err != nil {
		t.Fatal(err)
	}
	return conn
}

// TestDefaultTypes writes and reads each family of values as the types a project that names none gets.
func TestDefaultTypes(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	numeric := func(s string) (n pgtype.Numeric) {
		if err := n.Scan(s); err != nil {
			t.Fatal(err)
		}
		return n
	}
	nan, last := numeric("NaN"), pgtype.Time{Microseconds: 24 * 60 * 60 * 1e6, Valid: true}
	q := pgdb.InsertInvoiceQuery{
		ID: guuid.New(), Total: numeric("1234567890123456.70"), Discount: &nan, Parts: []pgtype.Numeric{numeric("0.10")},
		Due: time.Date(2026, 12, 29, 0, 0, 0, 0, time.UTC), SentAt: time.Date(2026, 12, 29, 10, 11, 12, 345678000, time.UTC),
		SeenAt: time.Date(2026, 12, 29, 10, 11, 12, 0, time.UTC), Opens: &last, Term: pgtype.Interval{Months: 1, Days: 2, Microseconds: 3, Valid: true}, IP: netip.MustParsePrefix("10.1.2.3/8"),
	}
	if _, err := q.Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	r, err := pgdb.GetInvoiceQuery{ID: q.ID}.Run(ctx, conn)
	if err != nil || r == nil {
		t.Fatalf("get %v %v", r, err)
	}
	if total, err := r.Total.Value(); err != nil || total != "1234567890123456.70" || !r.Discount.NaN || *r.Opens != last || r.Term != q.Term || r.IP != q.IP || !r.SentAt.Equal(q.SentAt) || !r.Doc.Discount.NaN {
		t.Fatalf("read %+v %v", r, err)
	}
}

// TestCodecs writes and reads the same table as the types codecs.yaml names.
func TestCodecs(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	date := civil.Date{Year: 2026, Month: 12, Day: 29}
	noon := civil.Time{Hour: 12, Nanosecond: 345678000}
	discount, grace, net := decimal.RequireFromString("0.12345678901234567890123456789"), -90*time.Minute, netip.MustParsePrefix("10.0.0.0/8")
	full := pgcodecs.InsertInvoiceQuery{
		ID: uuid.New(), Total: decimal.RequireFromString("123456789012345678.75"), Discount: &discount, Parts: []decimal.Decimal{decimal.New(1, -1), decimal.New(2, 0)},
		Due: date, Paid: &date, SentAt: civil.DateTime{Date: date, Time: noon}, SeenAt: pgtype.Timestamptz{InfinityModifier: pgtype.Infinity, Valid: true},
		Opens: &noon, Term: 36*time.Hour + time.Microsecond, Grace: &grace, IP: netip.MustParseAddr("2001:db8::1"), Net: &net,
	}
	if n, err := full.Run(ctx, conn); err != nil || n != 1 {
		t.Fatalf("insert %d %v", n, err)
	}
	r, err := pgcodecs.GetInvoiceQuery{ID: full.ID}.Run(ctx, conn)
	if err != nil || r == nil {
		t.Fatalf("get %v %v", r, err)
	}
	if r.ID != full.ID || !r.Total.Equal(full.Total) || !r.Discount.Equal(discount) || len(r.Parts) != 2 || !r.Parts[0].Equal(full.Parts[0]) || r.Due != date || *r.Paid != date || r.SentAt != full.SentAt ||
		r.SeenAt.InfinityModifier != pgtype.Infinity || *r.Opens != noon || r.Term != full.Term || *r.Grace != grace || r.IP != full.IP || *r.Net != net {
		t.Fatalf("read %+v", r)
	}
	if d := r.Doc; d.ID != full.ID || !d.Total.Equal(full.Total) || !d.Discount.Equal(discount) || d.Due != "2026-12-29" {
		t.Fatalf("document %+v", d)
	}
	// A value read inside a document goes into another statement as it is, and each null is nil.
	one := pgcodecs.InsertInvoiceQuery{ID: uuid.New(), Total: r.Doc.Total, Due: r.Due, SentAt: r.SentAt, SeenAt: r.SeenAt, Term: r.Term, IP: r.IP}
	if _, err := one.Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	if r, err := (pgcodecs.GetInvoiceQuery{ID: one.ID}).Run(ctx, conn); err != nil || r.Discount != nil || len(r.Parts) != 0 || r.Paid != nil || r.Opens != nil || r.Grace != nil || r.Net != nil || r.Doc.Discount != nil {
		t.Fatalf("nulls %+v %v", r, err)
	}
	// A row's members travel as JSON.
	member := pgcodecs.InsertInvoicesInvoice{ID: uuid.New(), Total: full.Total, Discount: &discount, Due: "2026-12-29", SentAt: "2026-12-29T12:00:00", SeenAt: pgcodecs.JSONTime{Time: time.Unix(0, 0)}, Term: "1 day", IP: "10.0.0.1"}
	if n, err := (pgcodecs.InsertInvoicesQuery{Invoices: []pgcodecs.InsertInvoicesInvoice{member}}).Run(ctx, conn); err != nil || n != 1 {
		t.Fatalf("rows %d %v", n, err)
	}
	// Each value a type can't hold is an error that names its column, never another value.
	for _, c := range []struct{ set, column, want string }{
		{"term = '1 mon'", "term", "can't hold the interval 1 mon"},
		{"term = '1 day'", "term", "can't hold the interval 1 day"},
		{"term = 'infinity'", "term", "can't hold the interval"},
		{"term = '3000000 hours'", "term", "can't hold the interval"},
		{"discount = 'NaN'", "discount", "can't convert NaN to decimal"},
		{"discount = '-Infinity'", "discount", "can't convert -Infinity to decimal"},
		{"due = 'infinity'", "due", "infinity"},
		{"ip = '10.1.2.3/8'", "ip", "10.1.2.3/8"},
		{"opens = '24:00:00'", "opens", ""},
	} {
		tx, err := conn.Begin(ctx)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := tx.Exec(ctx, "update invoices set "+c.set+" where id = $1", one.ID); err != nil {
			t.Fatal(err)
		}
		r, err := pgcodecs.GetInvoiceQuery{ID: one.ID}.Run(ctx, tx)
		if err == nil || !strings.Contains(err.Error(), "(col: "+c.column+")") || !strings.Contains(err.Error(), c.want) {
			t.Errorf("%s: read %+v, error %v", c.set, reflect.ValueOf(r).Elem(), err)
		}
		tx.Rollback(ctx)
	}
	// So is a date no calendar holds, which the server refuses.
	bad := one
	bad.ID, bad.Due = uuid.New(), civil.Date{Year: 2026, Month: 2, Day: 30}
	if _, err := bad.Run(ctx, conn); err == nil {
		t.Error("30 February was written")
	}
}

// TestExactTypes writes and reads the same table as the types exact.yaml names, which hold every value
// Postgres does: an infinite date, a NaN, and a decimal's trailing zeros.
func TestExactTypes(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	at := time.Date(2026, 12, 29, 12, 0, 0, 0, time.UTC)
	nan, infinite := "NaN", pgtype.Date{InfinityModifier: pgtype.NegativeInfinity, Valid: true}
	q := pgexact.InsertInvoiceQuery{
		ID: guuid.New(), Total: "1.50", Discount: &nan, Parts: []string{"0.10", "-Infinity"}, Due: pgtype.Date{InfinityModifier: pgtype.Infinity, Valid: true}, Paid: &infinite,
		SentAt: pgtype.Timestamp{InfinityModifier: pgtype.Infinity, Valid: true}, SeenAt: at, Term: pgtype.Interval{Months: 1, Valid: true}, IP: netip.MustParsePrefix("10.0.0.0/8"),
	}
	if _, err := q.Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	r, err := pgexact.GetInvoiceQuery{ID: q.ID}.Run(ctx, conn)
	if err != nil || r.Total != "1.50" || *r.Discount != nan || len(r.Parts) != 2 || *r.Parts[0] != "0.10" || *r.Parts[1] != "-Infinity" || r.Due != q.Due || *r.Paid != infinite || r.SentAt != q.SentAt || !r.SeenAt.Equal(at) || r.Term != q.Term || r.IP != q.IP {
		t.Fatalf("read %+v %v", r, err)
	}
	if r.Doc.Total != "1.50" || *r.Doc.Discount != "NaN" {
		t.Fatalf("document %+v", r.Doc)
	}
	// And a member of a row that travels as JSON, its NaN too.
	member := pgexact.InsertInvoicesInvoice{ID: guuid.New(), Total: "-0.10", Discount: ptr(pgexact.JSONDecimal("NaN")), Due: "2026-12-29", SentAt: "2026-12-29T12:00:00", SeenAt: pgexact.JSONTime{Time: at}, Term: "1 day", IP: "10.0.0.1"}
	if _, err := (pgexact.InsertInvoicesQuery{Invoices: []pgexact.InsertInvoicesInvoice{member}}).Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	if r, err := (pgexact.GetInvoiceQuery{ID: member.ID}).Run(ctx, conn); err != nil || r.Total != "-0.10" || *r.Discount != nan {
		t.Fatalf("a row's decimals %+v %v", r, err)
	}
}

// TestExactComposite writes and reads those types inside a composite, a NaN and an infinity among them.
func TestExactComposite(t *testing.T) {
	customers(t, func(t *testing.T, conn *pgx.Conn) {
		ctx, nan := t.Context(), "NaN"
		home := pgexact.Address{Balance: &nan, Since: &pgtype.Date{InfinityModifier: pgtype.Infinity, Valid: true}, Stay: &pgtype.Interval{Months: -1, Days: 2, Valid: true}}
		if _, err := (pgexact.InsertCustomerQuery{ID: 1, Home: home, Moods: []pgexact.Mood{}, Embedding: []float32{1, 2, 3}}).Run(ctx, conn); err != nil {
			t.Fatal(err)
		}
		if r, err := (pgexact.GetCustomerQuery{ID: 1}).Run(ctx, conn); err != nil || *r.Home.Balance != nan || *r.Home.Since != *home.Since || *r.Home.Stay != *home.Stay {
			t.Fatalf("read %+v %v", r, err)
		}
	})
}
