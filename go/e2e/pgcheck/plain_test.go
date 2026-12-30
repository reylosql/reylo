package pgcheck

import (
	"encoding/json"
	"errors"
	"math"
	"net/netip"
	"reflect"
	"strings"
	"testing"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgtype"
	"github.com/pgvector/pgvector-go"
	pgxvec "github.com/pgvector/pgvector-go/pgx"

	"github.com/reylosql/reylo/go/e2e/pgexact"
	"github.com/reylosql/reylo/go/e2e/pgplain"
)

// TestPlain writes and reads decimals as float64, dates and times as text, and pgvector-go's vectors.
func TestPlain(t *testing.T) {
	for name, mode := range modes {
		t.Run(name, func(t *testing.T) {
			ctx, conn := t.Context(), connectIn(t, mode)
			q := pgplain.InsertInvoiceQuery{ID: uuid.New(), Total: 1234.5, Discount: ptr(0.1), Parts: []float64{-2, 1e-7}, Due: "0044-03-15 BC", Paid: ptr("infinity"), SentAt: "2026-12-29T10:11:12.345678", SeenAt: "2026-12-29T12:11:12+02:00", Opens: ptr("10:00:00.5"), Term: pgtype.Interval{Days: 1, Valid: true}, IP: netip.MustParsePrefix("10.0.0.0/8")}
			if _, err := q.Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			r, err := pgplain.GetInvoiceQuery{ID: q.ID}.Run(ctx, conn)
			if err != nil || r == nil {
				t.Fatalf("get %v %v", r, err)
			}
			got := pgplain.InsertInvoiceQuery{ID: r.ID, Total: r.Total, Discount: r.Discount, Parts: []float64{*r.Parts[0], *r.Parts[1]}, Due: r.Due, Paid: r.Paid, SentAt: r.SentAt, SeenAt: r.SeenAt, Opens: r.Opens, Term: r.Term, IP: r.IP}
			q.SeenAt = "2026-12-29T10:11:12Z"
			if !reflect.DeepEqual(got, q) || r.Doc.Total != 1234.5 || *r.Doc.Discount != 0.1 || r.Doc.Due != q.Due {
				t.Errorf("read %+v\nwrote %+v", r, q)
			}
			member := pgplain.InsertInvoicesInvoice{ID: uuid.New(), Total: r.Total, Discount: r.Discount, Due: r.Due, SentAt: r.SentAt, SeenAt: r.SeenAt, Term: r.Term, IP: r.IP}
			if _, err := (pgplain.InsertInvoicesQuery{Invoices: []pgplain.InsertInvoicesInvoice{member}}).Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			sameInvoice(t, conn, q.ID, member.ID)
			// A decimal no float64 is, is an error and never the nearest one.
			if _, err := conn.Exec(ctx, "update invoices set discount = 0.12345678901234567891 where id = $1", q.ID); err != nil {
				t.Fatal(err)
			}
			if r, err := (pgplain.GetInvoiceQuery{ID: q.ID}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "a float64 can't hold 0.12345678901234567891 exactly") {
				t.Errorf("read %+v %v", r, err)
			}
			if r, err := (pgplain.InvoiceRateQuery{ID: q.ID}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "a float64 can't hold 0.1234567890123456789 exactly") {
				t.Errorf("read %+v %v", r, err)
			}
			if r, err := (pgexact.InvoiceRateQuery{ID: q.ID}).Run(ctx, conn); err != nil || r.Rate != "0.1234567890123456789" {
				t.Errorf("read %+v %v", r, err)
			}
			// From 2^53 on, a float64 is a whole number, and is written and read as that one.
			for text, whole := range map[string]float64{"1152921504606846976": 1 << 60, "36028797018963968": 1 << 55, "36028797018963970": 0, "NaN": math.NaN(), "-Infinity": math.Inf(-1)} {
				if whole != 0 {
					if _, err := conn.Exec(ctx, "delete from invoices where id = $1", member.ID); err != nil {
						t.Fatal(err)
					}
					one := q
					one.ID, one.Discount = member.ID, &whole
					var stored string
					if _, err := one.Run(ctx, conn); err != nil {
						t.Fatal(err)
					}
					if err := conn.QueryRow(ctx, "select discount::text from invoices where id = $1", one.ID).Scan(&stored); err != nil || stored != text {
						t.Errorf("%v was stored as %s %v", whole, stored, err)
					}
				} else if _, err := conn.Exec(ctx, "update invoices set discount = $2::text::numeric where id = $1", member.ID, text); err != nil {
					t.Fatal(err)
				}
				r, err := pgplain.GetInvoiceQuery{ID: member.ID}.Run(ctx, conn)
				if whole == 0 && err == nil || whole != 0 && (err != nil || *r.Discount != whole && !math.IsNaN(whole)) {
					t.Errorf("%s was read as %+v %v", text, r, err)
				}
			}
			// A document's decimal writes what it reads.
			for _, v := range []float64{1 << 60, 1e-7, 1e21, 0.1, -0.5, 0, math.Inf(1)} {
				b, err := json.Marshal(pgplain.JSONExact(v))
				var back pgplain.JSONExact
				if err := errors.Join(err, json.Unmarshal(b, &back)); err != nil || float64(back) != v {
					t.Errorf("%v was written as %s and read as %v %v", v, b, back, err)
				}
			}
			// A document may write one with an exponent.
			for text, want := range map[string]float64{"1e3": 1000, "1.5E+3": 1500, "15e-3": 0.015, "-1.25e1": -12.5, "0e5": 0, "1e-7": 1e-7, "12345678901234567890e-1": 0, "1e999999": 0} {
				var v pgplain.JSONExact
				if err := json.Unmarshal([]byte(text), &v); want == 0 && text != "0e5" && err == nil || (want != 0 || text == "0e5") && (err != nil || float64(v) != want) {
					t.Errorf("%s was read as %v %v", text, v, err)
				}
			}
			// Text a database would take for another value is an error, and a fraction finer than it holds is cut.
			for want, change := range map[string]func(q *pgplain.InsertInvoiceQuery){
				`"2026-12-29T10:11:12+02:00" is no datetime's text`: func(q *pgplain.InsertInvoiceQuery) { q.SentAt = "2026-12-29T10:11:12+02:00" },
				`"2026-12-29T10:11:12" is no instant's text`:        func(q *pgplain.InsertInvoiceQuery) { q.SeenAt = "2026-12-29T10:11:12" },
				`"2026-12-29T23:30:00-05:00" is no date's text`:     func(q *pgplain.InsertInvoiceQuery) { q.Due = "2026-12-29T23:30:00-05:00" },
				`"" is no date's text`:                              func(q *pgplain.InsertInvoiceQuery) { q.Paid = ptr("") },
				`"2026-12-29T10:11.5" is no datetime's text`:        func(q *pgplain.InsertInvoiceQuery) { q.SentAt = "2026-12-29T10:11.5" },
				`"now" is no instant's text`:                        func(q *pgplain.InsertInvoiceQuery) { q.SeenAt = "now" },
			} {
				bad := q
				bad.ID = uuid.New()
				change(&bad)
				if _, err := bad.Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%s: %v", want, err)
				}
			}
			fine := q
			fine.ID, fine.SentAt, fine.SeenAt = uuid.New(), "2026-12-31 23:59:59.9999999", "2026-12-31T23:59:59.9999999Z"
			if _, err := fine.Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			if r, err := (pgplain.GetInvoiceQuery{ID: fine.ID}).Run(ctx, conn); err != nil || r.SentAt != "2026-12-31T23:59:59.999999" || r.SeenAt != "2026-12-31T23:59:59.999999Z" {
				t.Errorf("read %+v %v", r, err)
			}

			if _, err := conn.Exec(ctx, "truncate customers"); err != nil {
				t.Fatal(err)
			}
			home := pgplain.Address{Since: ptr("2026-12-29"), Checked: ptr("2026-12-29T10:11:12"), Seen: ptr("2026-12-29T10:11:12.5Z"), Balance: ptr(0.3)}
			c := pgplain.InsertCustomerQuery{ID: 1, Home: home, Moods: []pgplain.Mood{}, Embedding: pgvector.NewVector([]float32{1, 2.5, -3}), Half: ptr(pgvector.NewHalfVector([]float32{0.5, 0, 1}))}
			if _, err := c.Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			one, err := pgplain.GetCustomerQuery{ID: 1}.Run(ctx, conn)
			if err != nil || !reflect.DeepEqual(one.Embedding, c.Embedding) || !reflect.DeepEqual(one.Half, c.Half) || !reflect.DeepEqual(one.Home, home) {
				t.Fatalf("read %+v %v", one, err)
			}
			if _, err := (pgplain.InsertCustomersQuery{Customers: []pgplain.InsertCustomersCustomer{{ID: 2, Home: one.Home, Embedding: one.Embedding, Half: one.Half}}}).Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			var same bool
			if err := conn.QueryRow(ctx, "select a.home = b.home and a.embedding = b.embedding and a.half = b.half from customers a, customers b where a.id = 1 and b.id = 2").Scan(&same); err != nil || !same {
				t.Errorf("a row's members were stored as other values %v", err)
			}
			// The same on a connection that registered pgvector's types as their own bytes, and then as pgvector-go's.
			for i, registered := range []struct {
				as       string
				register func() error
			}{
				{"bytes", func() error {
					if mode == pgx.QueryExecModeExec || mode == pgx.QueryExecModeSimpleProtocol {
						// Postgres sends text here, which pgx's bytea codec takes for hexadecimal.
						return nil
					}
					for _, name := range []string{"vector", "halfvec"} {
						var oid uint32
						if err := conn.QueryRow(ctx, "select $1::text::regtype::oid", name).Scan(&oid); err != nil {
							return err
						}
						conn.TypeMap().RegisterType(&pgtype.Type{Name: name, OID: oid, Codec: pgtype.ByteaCodec{}})
					}
					return nil
				}},
				{"pgvector-go", func() error { return pgxvec.RegisterTypes(ctx, conn) }},
			} {
				if err := registered.register(); err != nil {
					t.Fatal(err)
				}
				again, err := pgplain.GetCustomerQuery{ID: 2}.Run(ctx, conn)
				if err != nil || !reflect.DeepEqual(again.Embedding, c.Embedding) || !reflect.DeepEqual(again.Half, c.Half) {
					t.Errorf("%s: read %+v %v", registered.as, again, err)
				}
				c.ID = 3 + int64(i)
				if _, err := c.Run(ctx, conn); err != nil {
					t.Errorf("%s: %v", registered.as, err)
				}
				if err := conn.QueryRow(ctx, "select a.embedding = b.embedding and a.half = b.half from customers a, customers b where a.id = 1 and b.id = $1::bigint", c.ID).Scan(&same); err != nil || !same {
					t.Errorf("%s: a vector was stored as another value %v", registered.as, err)
				}
				near, err := pgplain.CustomersNearQuery{Embedding: c.Embedding, Moods: []pgplain.Mood{}}.Run(ctx, conn)
				if err != nil || len(near) != 0 {
					t.Errorf("%s: near %+v %v", registered.as, near, err)
				}
			}
		})
	}
}
