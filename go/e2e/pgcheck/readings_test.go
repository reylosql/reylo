package pgcheck

import (
	"math/big"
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

// TestMemberLimits gives a row's members values one unit past what their own types keep: a time is cut and never
// rounded up, on the last instant of a day, and a number is refused by name, in an array and a composite too.
func TestMemberLimits(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	if _, err := conn.Exec(ctx, "truncate readings; set timezone = 'UTC'"); err != nil {
		t.Fatal(err)
	}
	number := func(text string) (n pgtype.Numeric) {
		if err := n.Scan(text); err != nil {
			t.Fatal(err)
		}
		return n
	}
	last := time.Date(2026, 12, 31, 23, 59, 59, 999999999, time.UTC)
	clock := pgtype.Time{Microseconds: 24*3600e6 - 1, Valid: true}
	stay := pgtype.Interval{Days: 1, Microseconds: -1_999_999, Valid: true}
	level := number("-999.9")
	reading := pgdb.Reading{Level: &level, Taken: &last}
	row := pgdb.InsertCustomerReadingsReading{ID: 1, Total: number("9999.99"), At: last, Seen: last, Opens: clock, Stay: stay, Levels: []pgtype.Numeric{number("0.10"), {Int: big.NewInt(1), Exp: 2, Valid: true}}, Days: []time.Time{last}, First: reading, Rest: []pgdb.Reading{reading, {}}}
	if _, err := (pgdb.InsertCustomerReadingsQuery{Readings: []pgdb.InsertCustomerReadingsReading{row}}).Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	exact := "9999.99"
	coded := pgcodecs.InsertCustomerReadingsReading{ID: 2, Total: decimal.RequireFromString(exact), At: civil.DateTimeOf(last), Seen: pgtype.Timestamptz{Time: last, Valid: true}, Opens: civil.TimeOf(last), Stay: -1_999_999 * time.Microsecond, Levels: []decimal.Decimal{decimal.RequireFromString("0.10"), decimal.New(1, 2)}, Days: []civil.DateTime{civil.DateTimeOf(last)}}
	fine := decimal.RequireFromString("-999.9")
	coded.First = pgcodecs.Reading{Level: &fine, Taken: &pgtype.Timestamptz{Time: last, Valid: true}}
	coded.Rest = []pgcodecs.Reading{coded.First, {}}
	if _, err := (pgcodecs.InsertCustomerReadingsQuery{Readings: []pgcodecs.InsertCustomerReadingsReading{coded}}).Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	least := "-999.9"
	text := pgexact.InsertCustomerReadingsReading{ID: 3, Total: exact, At: pgtype.Timestamp{Time: last, Valid: true}, Seen: last, Opens: "23:59:59.999999", Stay: stay, Levels: []string{"0.10", "1e2"}, Days: []pgtype.Timestamp{{Time: last, Valid: true}}, First: pgexact.Reading{Level: &least, Taken: &last}}
	text.Rest = []pgexact.Reading{text.First, {}}
	if _, err := (pgexact.InsertCustomerReadingsQuery{Readings: []pgexact.InsertCustomerReadingsReading{text}}).Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	for id, stay := range map[int]string{1: "1 day -00:00:01.9", 2: "-00:00:01.9", 3: "1 day -00:00:01.9"} {
		want := `[9999.99, "2026-12-31T23:59:59.999", "2026-12-31T23:59:59+00:00", "23:59:59.99", "` + stay + `", [0.1, 100.0], ["2026-12-31T23:59:59"], {"level": -999.9, "taken": "2026-12-31T23:59:59+00:00"}, [{"level": -999.9, "taken": "2026-12-31T23:59:59+00:00"}, {"level": null, "taken": null}]]`
		var got string
		if err := conn.QueryRow(ctx, "select jsonb_build_array(total, at, seen, opens, stay, levels, days, first, rest)::text from readings where id = $1", id).Scan(&got); err != nil || got != want {
			t.Errorf("%d: stored\n%s\nnot\n%s (%v)", id, got, want, err)
		}
	}
	for name, c := range map[string]struct {
		change func(*pgdb.InsertCustomerReadingsReading)
		want   string
	}{
		"finer":          {func(r *pgdb.InsertCustomerReadingsReading) { r.Total = number("1.235") }, "member total: it has 3 digits after the point, and its type keeps 2"},
		"larger":         {func(r *pgdb.InsertCustomerReadingsReading) { r.Total = number("10000") }, "member total: it has 5 digits before the point, and its type takes 4"},
		"in an array":    {func(r *pgdb.InsertCustomerReadingsReading) { r.Levels = []pgtype.Numeric{number("1"), number("0.05")} }, "member levels: element 2: it has 2 digits after the point, and its type keeps 1"},
		"in a composite": {func(r *pgdb.InsertCustomerReadingsReading) { n := number("1000"); r.First.Level = &n }, "member first: member level: it has 4 digits before the point, and its type takes 3"},
		"in one of a few": {func(r *pgdb.InsertCustomerReadingsReading) {
			n := number("0.01")
			r.Rest = []pgdb.Reading{{}, {Level: &n}}
		}, "member rest: element 2: member level: it has 2 digits after the point"},
	} {
		bad := row
		bad.ID = 9
		c.change(&bad)
		if _, err := (pgdb.InsertCustomerReadingsQuery{Readings: []pgdb.InsertCustomerReadingsReading{bad}}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "insert_customer_readings.sql: parameter :readings: row 1: "+c.want) {
			t.Errorf("%s: %v", name, err)
		}
	}
	// Postgres 16 and later read more than decimal digits.
	wide := pgexact.InsertCustomerReadingsReading{ID: 9}
	for total, want := range map[string]string{"1_0.0_05": "it has 3 digits after the point", "0x2710": "it has 5 digits before the point", "1.5e-0_3": "it has 4 digits after the point"} {
		wide.Total = total
		if _, err := (pgexact.InsertCustomerReadingsQuery{Readings: []pgexact.InsertCustomerReadingsReading{wide}}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "row 1: member total: "+want) {
			t.Errorf("a decimal of %s: %v", total, err)
		}
	}
	// NaN is a number the type holds.
	row.ID, row.Total = 4, pgtype.Numeric{NaN: true, Valid: true}
	if _, err := (pgdb.InsertCustomerReadingsQuery{Readings: []pgdb.InsertCustomerReadingsReading{row}}).Run(ctx, conn); err != nil {
		t.Error(err)
	}
}
