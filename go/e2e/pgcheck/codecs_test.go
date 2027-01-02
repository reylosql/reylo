package pgcheck

import (
	"context"
	"encoding/json"
	"fmt"
	"math/big"
	"net/netip"
	"os"
	"reflect"
	"regexp"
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

func connect(t *testing.T) *pgx.Conn { return connectIn(t, pgx.QueryExecModeCacheStatement) }

func connectIn(t *testing.T, mode pgx.QueryExecMode) *pgx.Conn {
	config, err := pgx.ParseConfig(os.Getenv("PG_URL"))
	if err != nil {
		t.Fatal(err)
	}
	config.DefaultQueryExecMode = mode
	config.RuntimeParams["timezone"] = "UTC"
	conn, err := pgx.ConnectConfig(t.Context(), config)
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

// TestRefused gives a parameter a value that can't be sent, or a null it takes none of, which is an error that names it
// and sends nothing.
func TestRefused(t *testing.T) {
	for name, mode := range modes {
		t.Run(name, func(t *testing.T) {
			ctx, conn := t.Context(), connectIn(t, mode)
			for want, change := range map[string]func(q *pgdb.InsertInvoiceQuery){
				"insert_invoice.sql: parameter :total: it is null, and the statement takes no null for it":            func(q *pgdb.InsertInvoiceQuery) { q.Total = pgtype.Numeric{} },
				"insert_invoice.sql: parameter :term: it is null, and the statement takes no null for it":             func(q *pgdb.InsertInvoiceQuery) { q.Term = pgtype.Interval{} },
				"insert_invoice.sql: parameter :ip: it is null, and the statement takes no null for it":               func(q *pgdb.InsertInvoiceQuery) { q.IP = netip.Prefix{} },
				"insert_invoice.sql: parameter :parts: element 2: it is null, and the statement takes no null for it": func(q *pgdb.InsertInvoiceQuery) { q.Parts = []pgtype.Numeric{q.Total, {}} },
				// Go's last time, which pgx would send as one in 1 BC, and the first year past each type's last.
				"is not one of Postgres's, from 4714 BC to 294276":                                     func(q *pgdb.InsertInvoiceQuery) { q.SeenAt = time.Unix(1<<63-62135596801, 999999999) },
				"parameter :sent_at: the year 294277 is not one of Postgres's, from 4714 BC to 294276": func(q *pgdb.InsertInvoiceQuery) { q.SentAt = time.Date(294277, 1, 1, 0, 0, 0, 0, time.UTC) },
				"parameter :due: the year 5874898 is not one of Postgres's, from 4714 BC to 5874897":   func(q *pgdb.InsertInvoiceQuery) { q.Due = time.Date(5874898, 1, 1, 0, 0, 0, 0, time.UTC) },
			} {
				q := pgdb.InsertInvoiceQuery{ID: guuid.New(), Total: pgtype.Numeric{Int: big.NewInt(5), Valid: true}, Term: pgtype.Interval{Valid: true}, IP: netip.MustParsePrefix("10.1.2.3/8")}
				change(&q)
				if _, err := q.Run(ctx, conn); err == nil || !strings.HasSuffix(err.Error(), want) {
					t.Errorf("ran with %v, want %s", err, want)
				}
				var b pgx.Batch
				q.Queue(&b)
				if err := conn.SendBatch(ctx, &b).Close(); err == nil || !strings.HasSuffix(err.Error(), want) {
					t.Errorf("queued with %v, want %s", err, want)
				}
			}
			booking := pgdb.InsertCustomerBookingsBooking{During: pgtype.Range[time.Time]{LowerType: pgtype.Unbounded, UpperType: pgtype.Unbounded, Valid: true}, Extras: []pgtype.Numeric{}}
			want := "insert_customer_bookings.sql: parameter :bookings: row 1: member price: it is null, and the statement takes no null for it"
			if _, err := (pgdb.InsertCustomerBookingsQuery{Bookings: []pgdb.InsertCustomerBookingsBooking{booking}}).Run(ctx, conn); err == nil || !strings.HasSuffix(err.Error(), want) {
				t.Errorf("ran with %v, want %s", err, want)
			}
			want = "patch_user.sql: parameter :patch: text that isn't valid UTF-8"
			if _, err := (pgdb.PatchUserQuery{Patch: pgdb.PatchUserPatch{Name: ptr("\xff")}}).Run(ctx, conn); err == nil || !strings.HasSuffix(err.Error(), want) {
				t.Errorf("ran with %v, want %s", err, want)
			}
			if r, err := (pgdb.TablesNamedQuery{Name: "invoices", Kind: "r", Kinds: []string{"r"}}).Run(ctx, conn); err != nil || len(r) != 1 {
				t.Errorf("read %+v %v", r, err)
			}
			for want, q := range map[string]pgdb.TablesNamedQuery{"parameter :name: it has 64 bytes": {Name: strings.Repeat("n", 64), Kind: "r"}, "parameter :kind: it has 2 bytes": {Name: "invoices", Kind: "rv"}, "parameter :kinds: element 2: it has 4 bytes": {Name: "invoices", Kind: "r", Kinds: []string{"r", "view"}}} {
				if _, err := q.Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("ran with %v, want %s", err, want)
				}
			}
			coded := pgcodecs.InsertInvoiceQuery{ID: uuid.New(), IP: netip.MustParseAddr("fe80::1%eth0"), SeenAt: pgtype.Timestamptz{Time: time.Now(), Valid: true}, Due: civil.Date{Year: 2026, Month: 2, Day: 3}, SentAt: civil.DateTime{Date: civil.Date{Year: 2026, Month: 2, Day: 3}}}
			for want, change := range map[string]func(q *pgcodecs.InsertInvoiceQuery){
				"parameter :ip: fe80::1%eth0 has a zone, which Postgres doesn't keep": func(*pgcodecs.InsertInvoiceQuery) {},
				"parameter :seen_at: the year 600000 is not one of Postgres's":        func(q *pgcodecs.InsertInvoiceQuery) { q.SeenAt.Time = time.Date(600000, 1, 1, 0, 0, 0, 0, time.UTC) },
				"parameter :seen_at: the year -4714 is not one of Postgres's":         func(q *pgcodecs.InsertInvoiceQuery) { q.SeenAt.Time = time.Date(-4714, 1, 1, 0, 0, 0, 0, time.UTC) },
				"parameter :due: 2026-02-30 is no civil.Date":                         func(q *pgcodecs.InsertInvoiceQuery) { q.Due.Day = 30 },
			} {
				q := coded
				q.IP = netip.MustParseAddr("fe80::1")
				if strings.Contains(want, ":ip") {
					q = coded
				}
				change(&q)
				if _, err := q.Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("ran with %v, want %s", err, want)
				}
			}
			var n int
			if err := conn.QueryRow(ctx, "select count(*) from invoices").Scan(&n); err != nil || n != 0 {
				t.Errorf("%d rows stored %v", n, err)
			}
		})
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
	if d := r.Doc; d.ID != full.ID || !d.Total.Equal(full.Total) || !d.Discount.Equal(discount) || d.Due != date {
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
	// A row's members take the same types, and travel as JSON.
	member := pgcodecs.InsertInvoicesInvoice{ID: uuid.New(), Total: r.Total, Discount: r.Discount, Due: r.Due, SentAt: r.SentAt, SeenAt: r.SeenAt, Term: r.Term, IP: r.IP}
	if n, err := (pgcodecs.InsertInvoicesQuery{Invoices: []pgcodecs.InsertInvoicesInvoice{member}}).Run(ctx, conn); err != nil || n != 1 {
		t.Fatalf("rows %d %v", n, err)
	}
	sameInvoice(t, conn, full.ID, member.ID)
	// A constant takes its type too.
	if r, err := (pgcodecs.InvoiceRateQuery{ID: full.ID}).Run(ctx, conn); err != nil || r.Rate.String() != "0.1234567890123456789" {
		t.Errorf("read %+v %v", r, err)
	}
	// Each value a type can't hold is an error that names its column, or its place alone from pgx 5.7's first
	// releases, never another value.
	place := regexp.MustCompile(`dest\[\d+\]: `)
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
		if err == nil || !strings.Contains(err.Error(), "(col: "+c.column+")") && !place.MatchString(err.Error()) || !strings.Contains(err.Error(), c.want) {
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
	// A time of day's text is cut to the microsecond, and one that Postgres would take for another time is refused.
	for opens, want := range map[string]string{"23:59:59.9999999": "23:59:59.999999", "24:00:00": "24:00:00", "07:30": "07:30:00", "10:11:12+02:00": "", "10:11.5": "", "2026-12-29 10:11:12": "", "": ""} {
		q.ID, q.Opens = guuid.New(), &opens
		if _, err := q.Run(ctx, conn); want == "" {
			if err == nil || !strings.Contains(err.Error(), "is no time of day's text, as 10:11:12.5 is") {
				t.Errorf("%q: %v", opens, err)
			}
			continue
		} else if err != nil {
			t.Fatal(err)
		}
		if r, err := (pgexact.GetInvoiceQuery{ID: q.ID}).Run(ctx, conn); err != nil || *r.Opens != want {
			t.Errorf("%q was read as %+v %v", opens, r, err)
		}
	}
	// And a member of a row that travels as JSON, its NaN too.
	member := pgexact.InsertInvoicesInvoice{ID: guuid.New(), Total: r.Total, Discount: r.Discount, Due: r.Due, SentAt: r.SentAt, SeenAt: r.SeenAt, Term: r.Term, IP: r.IP}
	if _, err := (pgexact.InsertInvoicesQuery{Invoices: []pgexact.InsertInvoicesInvoice{member}}).Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	sameInvoice(t, conn, r.ID, member.ID)
	// One that isn't set is a null, which the statement would leave the whole row out for.
	member.ID, member.Term = guuid.New(), pgtype.Interval{}
	if n, err := (pgexact.InsertInvoicesQuery{Invoices: []pgexact.InsertInvoicesInvoice{{ID: guuid.New()}, member}}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "insert_invoices.sql: parameter :invoices: row 1: member due: it is null, and the statement takes no null for it") {
		t.Fatalf("%d rows with a null, error %v", n, err)
	}
}

// TestListModes passes a list of days in a zone far from UTC, each as its own day, in each of pgx's modes.
func TestListModes(t *testing.T) {
	zone := time.FixedZone("", 13*3600)
	for name, mode := range modes {
		config, err := pgx.ParseConfig(os.Getenv("PG_URL"))
		if err != nil {
			t.Fatal(err)
		}
		config.DefaultQueryExecMode = mode
		conn, err := pgx.ConnectConfig(t.Context(), config)
		if err != nil {
			t.Fatal(err)
		}
		defer conn.Close(context.Background())
		day, at := time.Date(2026, 1, 2, 0, 0, 0, 0, zone), time.Date(2026, 1, 2, 3, 4, 5, 6000, zone)
		id := guuid.MustParse("6f9619ff-8b86-d011-b42d-00c04fc964ff")
		r, err := pgdb.InvoiceListsQuery{Days: []time.Time{day}, Times: []time.Time{at}, IDs: []guuid.UUID{id}}.Run(t.Context(), conn)
		if err != nil || r.Days != "{2026-01-02}" || r.Times != `{"2026-01-02 03:04:05.000006"}` || r.IDs != "{"+id.String()+"}" {
			t.Errorf("%s: %+v %v", name, r, err)
		}
	}
}

// sameInvoice checks that a statement's rows parameter stored what a statement's parameters did.
func sameInvoice(t *testing.T, conn *pgx.Conn, one, member any) {
	t.Helper()
	var a, b string
	const columns = "(select row(total, discount, due, sent_at, seen_at, term, ip)::text from invoices where id = $%d)"
	if err := conn.QueryRow(t.Context(), "select "+fmt.Sprintf(columns, 1)+", "+fmt.Sprintf(columns, 2), one, member).Scan(&a, &b); err != nil || a != b {
		t.Fatalf("a row's members were stored as\n%s, not\n%s %v", b, a, err)
	}
}

// TestExactComposite writes and reads those types inside a composite, a NaN and an infinity among them.
func TestExactComposite(t *testing.T) {
	customers(t, func(t *testing.T, conn *pgx.Conn) {
		ctx, nan := t.Context(), "NaN"
		home := pgexact.Address{Balance: &nan, Since: &pgtype.Date{InfinityModifier: pgtype.Infinity, Valid: true}, Stay: &pgtype.Interval{Months: -1, Days: 2, Valid: true}}
		if _, err := (pgexact.InsertCustomerQuery{ID: 1, Input: pgexact.InsertCustomerInput{Home: home}, Moods: []pgexact.Mood{}, Embedding: []float32{1, 2, 3}}).Run(ctx, conn); err != nil {
			t.Fatal(err)
		}
		if r, err := (pgexact.GetCustomerQuery{ID: 1}).Run(ctx, conn); err != nil || *r.Home.Balance != nan || *r.Home.Since != *home.Since || *r.Home.Stay != *home.Stay {
			t.Fatalf("read %+v %v", r, err)
		}
	})
}

// TestSelectAll reads a select * on a table whose columns stand in another order than the one its code
// was generated on, with one added, as migrations leave it.
func TestSelectAll(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	insert := pgdb.InsertInvoiceQuery{ID: guuid.New(), Due: time.Date(2026, 1, 2, 0, 0, 0, 0, time.UTC), SentAt: time.Date(2026, 1, 3, 0, 0, 0, 0, time.UTC), Total: pgtype.Numeric{Int: big.NewInt(5), Valid: true}, Discount: &pgtype.Numeric{Int: big.NewInt(7), Valid: true}, Term: pgtype.Interval{Valid: true}, IP: netip.MustParsePrefix("10.1.2.3/8")}
	if _, err := insert.Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	if _, err := conn.Exec(ctx, "create temp table invoices as select discount, 'new' as added, total, paid, due, sent_at, seen_at, parts, opens, term, grace, net, ip, id from public.invoices"); err != nil {
		t.Fatal(err)
	}
	total := func(n pgtype.Numeric) any { v, _ := n.Value(); return v }
	r, err := pgdb.GetInvoiceQuery{ID: insert.ID}.Run(ctx, conn)
	if err != nil || r.ID != insert.ID || total(r.Total) != "5.00" || total(*r.Discount) != "7" || r.Paid != nil || !r.Due.Equal(insert.Due) || r.IP != insert.IP {
		t.Fatalf("read %+v %v", r, err)
	}
	if _, err := conn.Exec(ctx, "alter table pg_temp.invoices rename grace to grace_period"); err != nil {
		t.Fatal(err)
	}
	if err := conn.DeallocateAll(ctx); err != nil {
		t.Fatal(err)
	}
	if r, err := (pgdb.GetInvoiceQuery{ID: insert.ID}).Run(ctx, conn); err == nil || !strings.HasPrefix(err.Error(), "get_invoice.sql: ") || !strings.Contains(err.Error(), `no column is named "grace"`) {
		t.Errorf("read %+v, error %v", r, err)
	}
}

// TestWallClock writes a date and a time with no zone as their own wall clock in each of pgx's modes, and
// a time finer than Postgres's as the last microsecond before it.
func TestWallClock(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	far := time.FixedZone("", 5*3600)
	last := civil.Time{Hour: 23, Minute: 59, Second: 59, Nanosecond: 999999999}
	for _, mode := range []pgx.QueryExecMode{pgx.QueryExecModeCacheStatement, pgx.QueryExecModeSimpleProtocol} {
		simple := conn.Config().Copy()
		simple.DefaultQueryExecMode = mode
		conn, err := pgx.ConnectConfig(ctx, simple)
		if err != nil {
			t.Fatal(err)
		}
		defer conn.Close(ctx)
		q := pgdb.InsertInvoiceQuery{ID: guuid.New(), Due: time.Date(2026, 12, 29, 0, 0, 0, 0, far), Paid: ptr(time.Date(2026, 12, 31, 0, 0, 0, 0, far)), SentAt: time.Date(2026, 12, 29, 1, 2, 3, 0, far), SeenAt: time.Date(2026, 12, 29, 1, 2, 3, 0, far), Total: pgtype.Numeric{Int: big.NewInt(5), Valid: true}, Term: pgtype.Interval{Valid: true}, IP: netip.MustParsePrefix("10.1.2.3/8")}
		coded := pgcodecs.InsertInvoiceQuery{ID: uuid.New(), Due: civil.Date{Year: 2026, Month: 12, Day: 31}, SentAt: civil.DateTime{Date: civil.Date{Year: 2026, Month: 12, Day: 31}, Time: last}, Opens: &last, SeenAt: pgtype.Timestamptz{Time: q.SeenAt, Valid: true}, IP: netip.MustParseAddr("10.1.2.3")}
		if mode == pgx.QueryExecModeCacheStatement {
			if _, err := coded.Run(ctx, conn); err != nil {
				t.Fatalf("%v: %v", mode, err)
			}
			var sent, opens string
			if err := conn.QueryRow(ctx, "select sent_at::text, opens::text from invoices where id = $1", coded.ID).Scan(&sent, &opens); err != nil || sent != "2026-12-31 23:59:59.999999" || opens != "23:59:59.999999" {
				t.Errorf("%v: stored %s and %s %v", mode, sent, opens, err)
			}
		}
		if _, err := q.Run(ctx, conn); err != nil {
			t.Fatalf("%v: %v", mode, err)
		}
		var due, paid, sent string
		if err := conn.QueryRow(ctx, "select due::text, paid::text, sent_at::text from invoices where id = $1", q.ID).Scan(&due, &paid, &sent); err != nil || due != "2026-12-29" || paid != "2026-12-31" || sent != "2026-12-29 01:02:03" {
			t.Errorf("%v: stored %s, %s and %s %v", mode, due, paid, sent, err)
		}
	}
}

// TestPatch writes a partial update, whose object says for each column whether to keep it, clear it or
// replace it, as the JSON a request sends does.
func TestPatch(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	if _, err := conn.Exec(ctx, "delete from users where email = 'patch@x'"); err != nil {
		t.Fatal(err)
	}
	var id int64
	if err := conn.QueryRow(ctx, "insert into users (email, name, bio) values ('patch@x', 'Ada', 'old') returning id").Scan(&id); err != nil {
		t.Fatal(err)
	}
	defer conn.Exec(ctx, "delete from users where email = 'patch@x'")
	for _, c := range []struct {
		request   string
		name, bio any
	}{{`{"name":"Grace"}`, "Grace", "old"}, {`{"bio":"new"}`, "Grace", "new"}, {`{"bio":null}`, "Grace", nil}, {`{}`, "Grace", nil}} {
		var q pgdb.PatchUserQuery
		if err := json.Unmarshal([]byte(c.request), &q.Patch); err != nil {
			t.Fatal(err)
		}
		if b, err := json.Marshal(q.Patch); err != nil || string(b) != c.request {
			t.Errorf("%s was written as %s %v", c.request, b, err)
		}
		q.ID = id
		r, err := q.Run(ctx, conn)
		if err != nil || r == nil {
			t.Fatalf("%s: %v %v", c.request, r, err)
		}
		if bio := r.Bio; r.Name != c.name || (bio == nil) != (c.bio == nil) || bio != nil && *bio != c.bio {
			t.Errorf("%s left %+v", c.request, r)
		}
	}
	// By hand: a value, and a null.
	if r, err := (pgdb.PatchUserQuery{ID: id, Patch: pgdb.PatchUserPatch{Bio: pgdb.JSONOptional[string]{Value: ptr("by hand")}}}).Run(ctx, conn); err != nil || *r.Bio != "by hand" {
		t.Errorf("read %+v %v", r, err)
	}
	if r, err := (pgdb.PatchUserQuery{ID: id, Patch: pgdb.PatchUserPatch{Bio: pgdb.JSONOptional[string]{Null: true}}}).Run(ctx, conn); err != nil || r.Bio != nil {
		t.Errorf("read %+v %v", r, err)
	}
}

// TestNullDocument sends a nil slice as JSON's null where the parameter's schema admits one.
func TestNullDocument(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	for want, tags := range map[string][]string{"null": nil, "array": {}} {
		if r, err := (pgdb.JSONKindQuery{Tags: tags}).Run(ctx, conn); err != nil || r.Kind != want {
			t.Errorf("%v: %+v %v, want %s", tags, r, err, want)
		}
	}
}
