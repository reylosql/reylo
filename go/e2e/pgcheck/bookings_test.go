package pgcheck

import (
	"reflect"
	"strings"
	"testing"
	"time"

	"cloud.google.com/go/civil"
	"github.com/jackc/pgx/v5/pgtype"
	"github.com/shopspring/decimal"

	"github.com/reylosql/reylo/go/e2e/pgcodecs"
	"github.com/reylosql/reylo/go/e2e/pgdb"
	"github.com/reylosql/reylo/go/e2e/pgexact"
)

func span[T any](lower T, l pgtype.BoundType, upper T, u pgtype.BoundType) pgtype.Range[T] {
	return pgtype.Range[T]{Lower: lower, LowerType: l, Upper: upper, UpperType: u, Valid: true}
}

// TestBookings writes and reads ranges, money and a time with its offset, as parameters and as members of a
// row, with each set of types.
func TestBookings(t *testing.T) {
	const i, e, none = pgtype.Inclusive, pgtype.Exclusive, pgtype.Unbounded
	at := time.Date(2026, 12, 29, 10, 11, 12, 345678000, time.UTC)
	for name, mode := range modes {
		t.Run(name, func(t *testing.T) {
			ctx, conn := t.Context(), connectIn(t, mode)
			if _, err := conn.Exec(ctx, "truncate bookings"); err != nil {
				t.Fatal(err)
			}
			same := func(id int64, want string) {
				t.Helper()
				for _, id := range []int64{id, id + 1} {
					var got string
					if err := conn.QueryRow(ctx, "select row(during, days, free, seats, price, extras, opens)::text from bookings where id = $1", id).Scan(&got); err != nil || got != want {
						t.Errorf("%d is %s, not %s %v", id, got, want, err)
					}
				}
			}
			number := func(s string) (n pgtype.Numeric) {
				if err := n.Scan(s); err != nil {
					t.Fatal(err)
				}
				return n
			}
			opens := "10:00:00+02"
			q := pgdb.InsertCustomerBookingQuery{ID: 1, During: span(at, i, at.Add(time.Hour), e), Days: ptr(span(at, none, at, e)), Free: pgtype.Multirange[pgtype.Range[pgtype.Numeric]]{span(number("1.50"), i, number("2"), e), span(number("3"), i, number("0"), none)},
				Seats: []pgtype.Range[int32]{span(int32(1), i, int32(5), e), {LowerType: pgtype.Empty, UpperType: pgtype.Empty, Valid: true}}, Price: number("-1234.5"), Extras: []pgtype.Numeric{number("0.07")}, Opens: &opens}
			if _, err := q.Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			r, err := pgdb.GetCustomerBookingQuery{ID: 1}.Run(ctx, conn)
			if err != nil || !r.During.Lower.Equal(at) || r.During.UpperType != e || r.Days.LowerType != none || len(r.Free) != 2 || r.Free[1].UpperType != none || len(r.Seats) != 2 || r.Seats[0].Upper != 5 || r.Seats[1].LowerType != pgtype.Empty || *r.Opens != opens {
				t.Fatalf("read %+v %v", r, err)
			}
			rows := pgdb.InsertCustomerBookingsQuery{Bookings: []pgdb.InsertCustomerBookingsBooking{{ID: 2, During: r.During, Days: r.Days, Free: r.Free, Seats: q.Seats, Price: r.Price, Extras: q.Extras, Opens: r.Opens}, {ID: 4, During: r.During, Price: r.Price}}}
			if _, err := rows.Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			same(1, `("[""2026-12-29 10:11:12.345678+00"",""2026-12-29 11:11:12.345678+00"")","(,2026-12-29)","{[1.50,2),[3,)}","{""[1,5)"",empty}","-$1,234.50",{$0.07},10:00:00+02)`)
			if _, err := (pgdb.InsertCustomerBookingQuery{ID: 3, During: r.During, Price: r.Price}).Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			same(3, `("[""2026-12-29 10:11:12.345678+00"",""2026-12-29 11:11:12.345678+00"")",,{},{},"-$1,234.50",{},)`)
			// With the types the project chose.
			day := civil.Date{Year: -43, Month: 3, Day: 15}
			full := pgcodecs.InsertCustomerBookingQuery{ID: 5, During: span(pgtype.Timestamptz{Time: at, Valid: true}, i, pgtype.Timestamptz{InfinityModifier: pgtype.Infinity, Valid: true}, e), Days: ptr(span(day, i, day.AddDays(1), e)), Free: pgtype.Multirange[pgtype.Range[decimal.Decimal]]{span(decimal.New(15, -1), i, decimal.New(2, 0), e)}, Price: decimal.New(7, -2), Extras: []decimal.Decimal{decimal.New(-9, 0)}}
			if _, err := full.Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			c, err := pgcodecs.GetCustomerBookingQuery{ID: 5}.Run(ctx, conn)
			if err != nil || !c.During.Lower.Time.Equal(at) || c.During.Upper.InfinityModifier != pgtype.Infinity || c.Days.Lower != day || !c.Price.Equal(full.Price) || !c.Free[0].Lower.Equal(full.Free[0].Lower) {
				t.Fatalf("read %+v %v", c, err)
			}
			if _, err := (pgcodecs.InsertCustomerBookingsQuery{Bookings: []pgcodecs.InsertCustomerBookingsBooking{{ID: 6, During: c.During, Days: c.Days, Free: c.Free, Price: c.Price, Extras: full.Extras}}}).Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			same(5, `("[""2026-12-29 10:11:12.345678+00"",infinity)","[""0044-03-15 BC"",""0044-03-16 BC"")","{[1.5,2)}",{},$0.07,{-$9.00},)`)
			x, err := pgexact.GetCustomerBookingQuery{ID: 1}.Run(ctx, conn)
			if err != nil || x.Price != "-1234.50" || x.Free[0].Lower != "1.50" || !reflect.DeepEqual(x.Extras, []*string{ptr("0.07")}) {
				t.Fatalf("read %+v %v", x, err)
			}
			// What a type can't hold is an error.
			for price, want := range map[string]string{"0.001": `money can't hold "0.001"`, "NaN": `money can't hold "NaN"`, "": `money can't hold ""`, "-": `money can't hold "-"`, "92233720368547758.08": "out of range"} {
				if _, err := (pgexact.InsertCustomerBookingQuery{ID: 9, During: x.During, Price: price}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%s: %v", price, err)
				}
			}
			for want, free := range map[string]pgtype.Range[string]{"a multirange holds no null range": {}, "bound has no type": {Lower: "5", LowerType: i, UpperType: pgtype.Empty, Valid: true}} {
				if _, err := (pgexact.InsertCustomerBookingQuery{ID: 9, During: x.During, Price: "1", Free: pgtype.Multirange[pgtype.Range[string]]{free}}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%+v: %v", free, err)
				}
			}
			for text, want := range map[string]string{"10:00:00": `"10:00:00" is no time of day's text, as 10:11:12.5+02:00 is`, "": `"" is no time of day's text`} {
				if _, err := (pgdb.InsertCustomerBookingQuery{ID: 9, During: r.During, Price: r.Price, Opens: &text}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%q: %v", text, err)
				}
			}
			for want, during := range map[string]pgtype.Range[time.Time]{"bound has no type": {Lower: at, Upper: at, Valid: true}, "isn't Valid": {Lower: at, LowerType: i, UpperType: none}, "parameter :during: it is null, and the statement takes no null for it": {}} {
				if _, err := (pgdb.InsertCustomerBookingQuery{ID: 9, During: during, Price: r.Price}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%+v: %v", during, err)
				}
			}
		})
	}
}

// TestMoneyLocale refuses money in a session that writes it another way, where a parameter could be stored
// as another amount, and one read is another number.
func TestMoneyLocale(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	if _, err := conn.Exec(ctx, "create or replace function pg_temp.set_money() returns text language plpgsql as $$ declare l text; begin foreach l in array array['de_DE.UTF-8', 'de_DE.utf8', 'fr_FR.UTF-8', 'en_GB.UTF-8', 'en_GB.utf8'] loop begin perform set_config('lc_monetary', l, false); return l; exception when others then end; end loop; return null; end $$"); err != nil {
		t.Fatal(err)
	}
	var locale *string
	if err := conn.QueryRow(ctx, "select pg_temp.set_money()").Scan(&locale); err != nil {
		t.Fatal(err)
	}
	if locale == nil {
		t.Log("the server has no other locale")
		return
	}
	q := pgexact.InsertCustomerBookingQuery{ID: 1, During: pgtype.Range[time.Time]{LowerType: pgtype.Empty, UpperType: pgtype.Empty, Valid: true}, Price: "1234.50"}
	if _, err := q.Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "set lc_monetary = 'C'") {
		t.Errorf("%s: written, %v", *locale, err)
	}
	if _, err := conn.Exec(ctx, "truncate bookings; insert into bookings (id, during, price) values (1, 'empty', 1234.50::numeric::money)"); err != nil {
		t.Fatal(err)
	}
	if r, err := (pgexact.GetCustomerBookingQuery{ID: 1}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "which is not the C locale's form") {
		t.Errorf("%s: read %+v, %v", *locale, r, err)
	}
	if _, err := conn.Exec(ctx, "set lc_monetary = 'C'"); err != nil {
		t.Fatal(err)
	}
	q.ID = 2
	if _, err := q.Run(ctx, conn); err != nil {
		t.Errorf("once the locale is C: %v", err)
	}
	// And refuses it again once the session has another.
	if err := conn.QueryRow(ctx, "select pg_temp.set_money()").Scan(&locale); err != nil {
		t.Fatal(err)
	}
	q.ID = 3
	if _, err := q.Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "set lc_monetary = 'C'") {
		t.Errorf("%s after C: written, %v", *locale, err)
	}
}
