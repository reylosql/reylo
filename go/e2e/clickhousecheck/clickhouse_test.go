package clickhousecheck

import (
	"context"
	"math/big"
	"net/netip"
	"os"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/ClickHouse/clickhouse-go/v2"
	"github.com/ClickHouse/clickhouse-go/v2/lib/driver"
	"github.com/google/uuid"
	"github.com/reylosql/reylo/go/e2e/clickhousedb"
	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/shopspring/decimal"
)

func ptr[T any](v T) *T { return &v }

func big10(s string) *big.Int { n, _ := new(big.Int).SetString(s, 10); return n }

// open is a client of the checks' database, over HTTP or the native protocol.
func open(t *testing.T, proto string, settings clickhouse.Settings) driver.Conn {
	native := ""
	if proto == "native" {
		native = os.Getenv("REYLO_TEST_CLICKHOUSE_NATIVE")
	}
	o := dsn.ClickHouse(os.Getenv("CLICKHOUSE_URL"), native)
	o.Settings = settings
	db, err := clickhouse.Open(o)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { db.Close() })
	return db
}

// TestTrip writes each type at its limits, reads it back on both protocols, and gives values its types can't hold.
func TestTrip(t *testing.T) {
	for _, proto := range []string{"native", "http"} {
		t.Run(proto, func(t *testing.T) {
			db := open(t, proto, clickhouse.Settings{"session_timezone": "Asia/Tokyo"})
			ctx := context.Background()
			db.Exec(ctx, "truncate table users")
			db.Exec(ctx, "truncate table orders")
			text := "a'b\\c\t\n\r\x00\"é\xff,]"
			u := clickhousedb.InsertUserQuery{ID: 1<<64 - 1, Email: text, Name: "", Bio: &text, Role: "member", Tags: []string{text, "", "x"}, Balance: decimal.RequireFromString("-9999999999.99"), Score: ptr(0.1), Ratio: 0.1, Active: true,
				UID: uuid.New(), IP: netip.MustParseAddr("203.0.113.7"), Host: ptr(netip.MustParseAddr("::ffff:1.2.3.4")), Born: ptr(time.Date(2299, 12, 31, 23, 0, 0, 0, time.Local)), Joined: time.Date(2149, 6, 6, 0, 0, 0, 0, time.UTC),
				CreatedAt: time.Date(1969, 12, 31, 23, 59, 59, 999999999, time.UTC), SeenAt: ptr(time.Unix(5, 9)), Code: "ab\x00\x00", Attributes: map[string]string{text: "v", "k": text}, Tiny: -128, Small: 65535,
				Huge: big10("115792089237316195423570985008687907853269984665640564039457584007913129639935"), Wide: big10("-170141183460469231731687303715884105728")}
			if err := u.Run(ctx, db); err != nil {
				t.Fatal(err)
			}
			if err := (clickhousedb.InsertUserQuery{ID: 2, Role: "admin", Code: "usd\x00", IP: u.IP, Joined: time.Unix(0, 0).UTC(), CreatedAt: time.Date(2299, 12, 31, 23, 59, 59, 999e6, time.UTC), Huge: new(big.Int)}).Run(ctx, db); err != nil {
				t.Fatal(err)
			}
			r, err := clickhousedb.GetUserQuery{ID: u.ID}.Run(ctx, db)
			if err != nil || r == nil {
				t.Fatal(r, err)
			}
			want := clickhousedb.GetUserRow{ID: u.ID, Email: text, Name: "", Bio: &text, Role: "member", Tags: u.Tags, Balance: r.Balance, Score: u.Score, Ratio: 0.1, Active: true, UID: u.UID, IP: u.IP, Host: u.Host, Born: ptr(time.Date(2299, 12, 31, 0, 0, 0, 0, time.UTC)), Joined: u.Joined,
				CreatedAt: time.Date(1969, 12, 31, 23, 59, 59, 999e6, time.UTC), SeenAt: ptr(time.Unix(5, 0).UTC()), Code: u.Code, Attributes: u.Attributes, Tiny: -128, Small: 65535, Huge: u.Huge, Wide: u.Wide}
			g, w := reflect.ValueOf(*r), reflect.ValueOf(want)
			for i := range g.NumField() {
				if !reflect.DeepEqual(g.Field(i).Interface(), w.Field(i).Interface()) {
					t.Errorf("%s: read %#v, not %#v", g.Type().Field(i).Name, g.Field(i).Interface(), w.Field(i).Interface())
				}
			}
			if !r.Balance.Equal(u.Balance) {
				t.Error("balance", r.Balance)
			}
			if r, err := (clickhousedb.GetUserQuery{ID: 2}).Run(ctx, db); err != nil || r.Bio != nil || r.Host != nil || r.Wide != nil || r.Tags == nil || len(r.Attributes) != 0 || !r.CreatedAt.Equal(time.Date(2299, 12, 31, 23, 59, 59, 999e6, time.UTC)) {
				t.Errorf("nulls %+v %v", r, err)
			}
			if r, err := (clickhousedb.GetUserQuery{ID: 3}).Run(ctx, db); r != nil || err != nil {
				t.Error(r, err)
			}
			for i, at := range []time.Time{time.Date(1900, 1, 1, 0, 0, 0, 0, time.UTC), time.Date(2026, 3, 8, 2, 30, 0, 123456789, time.UTC), time.Date(2299, 12, 31, 23, 59, 59, 999999000, time.UTC)} {
				items := []clickhousedb.InsertOrderItem{{Sku: text, Quantity: 4294967295, Note: &text}, {}}
				if err := (clickhousedb.InsertOrderQuery{ID: uint64(i), UserID: 7, Total: decimal.RequireFromString("1234567890123456.7890"), PlacedAt: at, Status: "refunded, once", Items: items[:i%3]}).Run(ctx, db); err != nil {
					t.Fatal(err)
				}
			}
			rows, err := clickhousedb.UserOrdersQuery{UserID: 7, Since: time.Date(1900, 1, 1, 0, 0, 0, 0, time.UTC), Statuses: []clickhousedb.UserOrdersStatus{"paid", "refunded, once"}}.Run(ctx, db)
			if err != nil || len(rows) != 3 || len(rows[0].Items) != 0 || len(rows[2].Items) != 2 || rows[2].Items[0].Sku != text || *rows[2].Items[0].Note != text || rows[2].Items[0].Quantity != 4294967295 || rows[2].Items[1].Note != nil {
				t.Fatalf("%+v %v", rows, err)
			}
			for i, w := range []string{"1900-01-01T00:00:00Z", "2026-03-08T02:30:00.123456Z", "2299-12-31T23:59:59.999999Z"} {
				if got := rows[i].PlacedAt.Format(time.RFC3339Nano); got != w {
					t.Errorf("placed_at %s, not %s", got, w)
				}
			}
			n := 0
			for _, err := range (clickhousedb.UserOrdersQuery{UserID: 7, Since: time.Unix(0, 0), Statuses: []clickhousedb.UserOrdersStatus{"refunded, once"}}).All(ctx, db) {
				if n++; err != nil {
					t.Fatal(err)
				}
			}
			// A context's own settings stay beside the parameters.
			few := clickhouse.Context(ctx, clickhouse.WithSettings(clickhouse.Settings{"max_result_rows": 1, "result_overflow_mode": "throw"}))
			if _, err := (clickhousedb.UserOrdersQuery{UserID: 7, Since: time.Unix(0, 0), Statuses: []clickhousedb.UserOrdersStatus{"paid", "refunded, once"}}).Run(few, db); err == nil || !strings.Contains(err.Error(), "max rows: 1") {
				t.Errorf("a context's settings: %v", err)
			}
			if s, err := (clickhousedb.OrderStatsQuery{UserID: 7}).Run(ctx, db); err != nil || s.N != 3 || n != 2 {
				t.Errorf("%+v %v, %d streamed", s, err, n)
			}
			for want, change := range map[string]func(*clickhousedb.InsertUserQuery){
				"insert_user.sql: parameter :balance: it has 3 digits after the point": func(q *clickhousedb.InsertUserQuery) { q.Balance = decimal.RequireFromString("1.259") },
				"parameter :role: \"\" is none of its labels":                          func(q *clickhousedb.InsertUserQuery) { q.Role = "" },
				"parameter :joined: 1969-12-31 is not from 1970-01-01":                 func(q *clickhousedb.InsertUserQuery) { q.Joined = time.Date(1969, 12, 31, 0, 0, 0, 0, time.UTC) },
				"parameter :created_at: 2300-01-01T00:00:00Z is not from":              func(q *clickhousedb.InsertUserQuery) { q.CreatedAt = time.Date(2300, 1, 1, 0, 0, 0, 0, time.UTC) },
				"parameter :seen_at: 1969-12-31T23:59:59Z is not from":                 func(q *clickhousedb.InsertUserQuery) { q.SeenAt = ptr(time.Unix(-1, 0)) },
				"parameter :huge: -1 is past its type's integers":                      func(q *clickhousedb.InsertUserQuery) { q.Huge = big.NewInt(-1) },
				"parameter :huge: null, which it takes none of":                        func(q *clickhousedb.InsertUserQuery) { q.Huge = nil },
				"parameter :ip: ::1 is no address of its type":                         func(q *clickhousedb.InsertUserQuery) { q.IP = netip.IPv6Loopback() },
				"parameter :code: it has 3 bytes, and its type takes exactly 4":        func(q *clickhousedb.InsertUserQuery) { q.Code = "usd" },
			} {
				q := u
				change(&q)
				if err := q.Run(ctx, db); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("want %q: %v", want, err)
				}
			}
		})
	}
}
