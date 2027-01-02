package clickhousecheck

import (
	"context"
	"fmt"
	"math/big"
	"os"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/ClickHouse/clickhouse-go/v2"
	"github.com/reylosql/reylo/go/e2e/clickhousedb"
	"github.com/reylosql/reylo/go/e2e/clickhouseplain"
	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/shopspring/decimal"
)

// TestChanged alters a column's type after the code was generated, which the driver alone reads as another value.
func TestChanged(t *testing.T) {
	ctx := context.Background()
	admin := open(t, "native", nil)
	for name, items := range map[string]string{
		"same":            "Array(Tuple(sku String, quantity UInt32, note Nullable(String)))",
		"same in LC":      "Array(Tuple(sku LowCardinality(String), quantity UInt32, note LowCardinality(Nullable(String))))",
		"wider":           "Array(Tuple(sku String, quantity UInt64, note Nullable(String)))",
		"renamed":         "Array(Tuple(sku String, amount UInt32, note Nullable(String)))",
		"one more":        "Array(Tuple(sku String, quantity UInt32, note Nullable(String), extra String))",
		"never null":      "Array(Tuple(sku String, quantity UInt32, note String))",
		"same, reordered": "Array(Tuple(quantity UInt32, sku String, note Nullable(String)))",
	} {
		for _, q := range []string{"drop database if exists gogen_changed", "create database gogen_changed",
			"create table gogen_changed.orders (id UInt64, user_id UInt64, total Decimal(20, 4), placed_at DateTime64(6, 'UTC'), status Enum16('paid' = 1, 'refunded, once' = 300), items " + items + ", lines Nested(sku String, price Decimal(10, 2))) engine = MergeTree order by id settings allow_suspicious_low_cardinality_types = 1",
			"insert into gogen_changed.orders (id, user_id, status, placed_at) values (1, 7, 'paid', 0)"} {
			if err := admin.Exec(ctx, q); err != nil {
				t.Fatal(name, err)
			}
		}
		o := dsn.ClickHouse(os.Getenv("CLICKHOUSE_URL"), os.Getenv("REYLO_TEST_CLICKHOUSE_NATIVE"))
		o.Auth.Database = "gogen_changed"
		db, err := clickhouse.Open(o)
		if err != nil {
			t.Fatal(err)
		}
		rows, err := clickhousedb.UserOrdersQuery{UserID: 7, Since: time.Unix(-9, 0), Statuses: []clickhousedb.UserOrdersStatus{"paid"}}.Run(ctx, db)
		if fine := strings.HasPrefix(name, "same"); fine && (err != nil || len(rows) != 1) || !fine && (err == nil || !strings.Contains(err.Error(), `user_orders.sql: column "items" is Array(Tuple(`)) {
			t.Errorf("%s: %+v %v", name, rows, err)
		}
		db.Close()
	}
	admin.Exec(ctx, "drop database gogen_changed")
}

// TestStar reads a select * from a table whose columns are in another order, among more of every kind, and refuses one
// whose column keeps a finer precision, which the driver alone reads as another time. A coarser one it reads as it is.
func TestStar(t *testing.T) {
	for _, proto := range []string{"native", "http"} {
		t.Run(proto, func(t *testing.T) {
			ctx := context.Background()
			admin := open(t, proto, nil)
			database := "gogen_star_" + proto
			run := func(statements ...string) {
				t.Helper()
				for _, q := range statements {
					if err := admin.Exec(ctx, q); err != nil {
						t.Fatal(err)
					}
				}
			}
			run("drop database if exists "+database, "create database "+database, "create table "+database+`.orders (n1 Array(Array(UInt8)), either Variant(UInt64, String), n2 Map(String, UInt8), n3 Tuple(UInt8, String),
				extra Tuple(UInt8, String), n4 IPv6, n5 Enum8('a' = 1), n6 Nullable(Int256), user_id UInt64, spot Point, n7 Tuple(a UInt8, b Tuple(c String)), n8 LowCardinality(String), n9 Array(Tuple(UInt8, String)),
				lines Nested(sku String, price Decimal(10, 2)), n10 Ring, n11 Variant(Date, Bool), items Array(Tuple(sku String, quantity UInt32, note Nullable(String))), status Enum16('paid' = 1, 'refunded, once' = 300),
				placed_at DateTime64(6, 'UTC'), n12 UUID, n13 Nullable(DateTime64(9)), total Decimal(20, 4), n14 Array(Nullable(Bool)), id UInt64) engine = MergeTree order by id settings allow_experimental_variant_type = 1`,
				"insert into "+database+".orders (id, user_id, total, placed_at, status, extra, either, n5) values (1, 2, 3.5, '2026-02-03 04:05:06.123456', 'paid', (4, 'x'), 5::UInt64::Variant(UInt64, String), 'a')")
			o := dsn.ClickHouse(os.Getenv("CLICKHOUSE_URL"), map[string]string{"native": os.Getenv("REYLO_TEST_CLICKHOUSE_NATIVE")}[proto])
			o.Auth.Database = database
			db, err := clickhouse.Open(o)
			if err != nil {
				t.Fatal(err)
			}
			defer db.Close()
			r, err := clickhousedb.GetOrderQuery{ID: 1}.Run(ctx, db)
			if err != nil || r == nil || r.ID != 1 || r.UserID != 2 || r.Total.String() != "3.5" || !r.PlacedAt.Equal(time.Date(2026, 2, 3, 4, 5, 6, 123456000, time.UTC)) || r.Extra.X1 != 4 || r.Either == nil || *r.Either.UInt64 != 5 {
				t.Errorf("%+v %v", r, err)
			}
			for want, change := range map[string]string{
				`get_order.sql: column "placed_at" is DateTime64(9, 'UTC'), not the DateTime64(6)`: "modify column placed_at DateTime64(9, 'UTC')",
				`get_order.sql: the statement returned no column "spot"`:                           "rename column spot to place",
			} {
				run("alter table " + database + ".orders " + change)
				if r, err := (clickhousedb.GetOrderQuery{ID: 1}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("want %s: %+v %v", want, r, err)
				}
				run(map[bool]string{true: "alter table " + database + ".orders modify column placed_at DateTime64(6, 'UTC')", false: "alter table " + database + ".orders rename column place to spot"}[strings.HasPrefix(change, "modify")])
			}
			run("alter table " + database + ".orders modify column placed_at DateTime64(3, 'UTC')")
			if r, err := (clickhousedb.GetOrderQuery{ID: 1}).Run(ctx, db); err != nil || !r.PlacedAt.Equal(time.Date(2026, 2, 3, 4, 5, 6, 123000000, time.UTC)) {
				t.Errorf("a coarser time: %+v %v", r, err)
			}
			run("drop database " + database)
		})
	}
}

// TestFolded reads a statement whose columns come back as a narrower type where a parameter's value settles an if, as a
// guard against a division by 0 does: a 0 as a UInt8, a null and an empty list as ones of no type.
func TestFolded(t *testing.T) {
	text, err := os.ReadFile("../clickhousedb/share_of.sql")
	if err != nil {
		t.Fatal(err)
	}
	day := func(n int) time.Time { return time.Date(2026, 1, n, 0, 0, 0, 0, time.UTC) }
	for _, proto := range []string{"native", "http"} {
		t.Run(proto, func(t *testing.T) {
			ctx, db := context.Background(), open(t, proto, nil)
			types := map[uint64]string{}
			for n, want := range map[uint64]clickhousedb.ShareOfRow{
				0: {Tags: []string{}, Large: new(big.Int), Flags: []*bool{ptr(true)}, Day: day(2), Weight: 1},
				2: {Scaled: 50, Share: 50, Price: ptr(decimal.New(100, -2)), Total: decimal.New(100, -2), Tags: []string{"2"}, Large: big.NewInt(-5), Flags: []*bool{ptr(true)}, Day: day(3), Weight: 1},
			} {
				rows, err := db.Query(clickhouse.Context(ctx, clickhouse.WithParameters(clickhouse.Parameters{"n": fmt.Sprint(n)})), string(text))
				if err != nil {
					t.Fatal(err)
				}
				for _, column := range rows.ColumnTypes() {
					types[n] += column.DatabaseTypeName() + " "
				}
				rows.Close()
				got, err := clickhousedb.ShareOfQuery{N: n}.Run(ctx, db)
				if err != nil {
					t.Errorf("%d: %v", n, err)
					continue
				}
				if !got.Total.Equal(want.Total) || (got.Price == nil) != (want.Price == nil) || got.Price != nil && !got.Price.Equal(*want.Price) || got.Large.Cmp(want.Large) != 0 {
					t.Errorf("%d: read %+v, not %+v", n, got, want)
				}
				got.Price, got.Total, got.Large = want.Price, want.Total, want.Large
				if !reflect.DeepEqual(got, want) {
					t.Errorf("%d: read %+v, not %+v", n, got, want)
				}
				if r, err := (clickhouseplain.ShareOfQuery{N: n}).Run(ctx, db); err != nil || (r.Price == nil) != (n == 0) || r.Total != want.Total.InexactFloat64() {
					t.Errorf("%d, as plain types: %+v %v", n, r, err)
				}
			}
			if !strings.HasPrefix(types[0], "UInt8 Float64 Nullable(Nothing) UInt8 Array(Nothing) UInt8 Array(Bool) Date UInt8") || types[0] == types[2] {
				t.Errorf("the server folded nothing: %s, and %s", types[0], types[2])
			}
		})
	}
}

// TestEarly leaves a result of ten billion rows unread: a loop that breaks, one that panics, and a result whose column is
// another than the code was generated for. Each frees its connection, of which there is one.
func TestEarly(t *testing.T) {
	for _, proto := range []string{"native", "http"} {
		t.Run(proto, func(t *testing.T) {
			o := dsn.ClickHouse(os.Getenv("CLICKHOUSE_URL"), map[string]string{"native": os.Getenv("REYLO_TEST_CLICKHOUSE_NATIVE")}[proto])
			o.MaxOpenConns, o.MaxIdleConns, o.DialTimeout = 1, 1, 5*time.Second
			db, err := clickhouse.Open(o)
			if err != nil {
				t.Fatal(err)
			}
			defer db.Close()
			ctx := context.Background()
			for _, q := range []string{"create or replace view ten_billion as select number from numbers(10000000000)"} {
				if err := db.Exec(ctx, q); err != nil {
					t.Fatal(err)
				}
			}
			start := time.Now()
			for range 3 {
				for r, err := range (clickhousedb.EveryNumberQuery{}).All(ctx, db) {
					if err != nil || r.Number != 0 {
						t.Error(r, err)
					}
					break
				}
				func() {
					defer func() { recover() }()
					for range (clickhousedb.EveryNumberQuery{}).All(ctx, db) {
						panic("in a loop")
					}
				}()
				if err := db.Exec(ctx, "create or replace view ten_billion as select toString(number) as number from numbers(10000000000)"); err != nil {
					t.Fatal(err)
				}
				if rows, err := (clickhousedb.EveryNumberQuery{}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), `column "number" is String`) {
					t.Errorf("%d rows, %v", len(rows), err)
				}
				if err := db.Exec(ctx, "create or replace view ten_billion as select number from numbers(10000000000)"); err != nil {
					t.Fatal(err)
				}
			}
			if took := time.Since(start); took > 20*time.Second {
				t.Errorf("it took %v", took)
			}
		})
	}
}

// TestExtremes turns on a setting whose two rows the driver gives over its native protocol as a statement's own.
func TestExtremes(t *testing.T) {
	for _, proto := range []string{"native", "http"} {
		db := open(t, proto, nil)
		ctx := clickhouse.Context(context.Background(), clickhouse.WithSettings(clickhouse.Settings{"extremes": 1}))
		if err := (clickhousedb.InsertPlaceQuery{ID: 1000}).Run(ctx, db); err != nil {
			t.Fatal(err)
		}
		all, err := clickhousedb.OrderPlacesQuery{}.Run(context.Background(), db)
		if err != nil {
			t.Fatal(err)
		}
		rows, err := clickhousedb.OrderPlacesQuery{}.Run(ctx, db)
		if refused := err != nil && strings.Contains(err.Error(), "the setting extremes is on"); refused != (proto == "native") || !refused && (err != nil || len(rows) == 0) {
			t.Errorf("%s: %d rows, %v", proto, len(rows), err)
		}
		n, last := 0, error(nil)
		for _, err := range (clickhousedb.OrderPlacesQuery{}).All(ctx, db) {
			n, last = n+1, err
		}
		if refused := last != nil; refused != (proto == "native") || n != len(all)+map[bool]int{true: 1}[refused] {
			t.Errorf("%s: %d rows of a loop, %v", proto, n, last)
		}
		if r, err := (clickhousedb.OrderStatsQuery{UserID: 7}).Run(ctx, db); (err != nil && strings.Contains(err.Error(), "the setting extremes is on")) != (proto == "native") {
			t.Errorf("%s: one row %+v, %v", proto, r, err)
		}
	}
}

// TestZones reads dates in zones whose clocks pass over midnight on them, or over a whole day, when the driver gives two
// dates as one time.
func TestZones(t *testing.T) {
	for zone, dates := range map[string]map[string]bool{
		"America/Santiago":  {"2026-09-06": true, "2026-09-05": true, "2026-04-05": true},
		"America/Sao_Paulo": {"2018-11-04": true, "2018-11-03": true},
		"America/Havana":    {"2026-03-08": true},
		"Pacific/Apia":      {"2011-12-29": false, "2011-12-30": false, "2011-12-31": true},
		"Asia/Tokyo":        {"2026-01-01": true},
	} {
		at, err := time.LoadLocation(zone)
		if err != nil {
			t.Fatal(err)
		}
		for _, proto := range []string{"native", "http"} {
			db := open(t, proto, nil)
			ctx := clickhouse.Context(context.Background(), clickhouse.WithUserLocation(at))
			for text, exact := range dates {
				day, _ := time.Parse(time.DateOnly, text)
				r, err := clickhousedb.EchoPlacesQuery{Days: []*time.Time{&day}}.Run(ctx, db)
				if exact && (err != nil || !r.Days[0].Equal(day)) || !exact && (err == nil || !strings.Contains(err.Error(), "can't tell this date")) {
					t.Errorf("%s in %s, %s: %+v %v", text, zone, proto, r.Days, err)
				}
			}
		}
	}
}

// TestKeys gives maps whose keys are two to Go and one to ClickHouse, and a number that a BFloat16 would cut.
func TestKeys(t *testing.T) {
	db, ctx := open(t, "native", nil), context.Background()
	r, err := clickhousedb.PickNestedQuery{M: map[string]map[string]uint8{"a": {"b": 7}, "c": nil}, T: []map[uint8]string{{2: "it's"}}}.Run(ctx, db)
	if err != nil || r.N != 7 || r.S != "it's" {
		t.Errorf("%+v %v", r, err)
	}
	at := time.Unix(1700000000, 0)
	for want, days := range map[string]map[time.Time]float32{
		"":                          {at: 1.5, at.Add(time.Second): 0.099609375},
		"which another is too":      {at: 1, at.UTC().Add(1): 2},
		"0.1 is no BFloat16, which": {at: 0.1},
	} {
		s, err := clickhousedb.DayWeightsQuery{Days: days}.Run(ctx, db)
		if want == "" && (err != nil || len(s.Days) != 2) || want != "" && (err == nil || !strings.Contains(err.Error(), "day_weights.sql: parameter :days: the key ") || !strings.Contains(err.Error(), want)) {
			t.Errorf("want %q: %+v %v", want, s, err)
		}
	}
}

// TestJoined gives the first table of a join a column that the second's was read by, whose name it then takes.
func TestJoined(t *testing.T) {
	db, ctx := open(t, "native", nil), context.Background()
	for _, q := range []string{"truncate table flows", "truncate table users", "insert into flows (id) values (1)", "insert into users (id, name) values (1, 'the user')"} {
		if err := db.Exec(ctx, q); err != nil {
			t.Fatal(err)
		}
	}
	if rows, err := (clickhousedb.JoinFlowsQuery{}).Run(ctx, db); err != nil || len(rows) != 1 || rows[0].Name != "the user" {
		t.Fatalf("%+v %v", rows, err)
	}
	if err := db.Exec(ctx, "alter table flows add column name String default 'the flow'"); err != nil {
		t.Fatal(err)
	}
	rows, err := clickhousedb.JoinFlowsQuery{}.Run(ctx, db)
	if err == nil || !strings.Contains(err.Error(), `returned a column "u.name" that it didn't when this code was generated`) {
		t.Errorf("%+v %v", rows, err)
	}
	if err := db.Exec(ctx, "alter table flows drop column name"); err != nil {
		t.Fatal(err)
	}
}
