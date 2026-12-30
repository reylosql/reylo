package clickhousecheck

import (
	"context"
	"os"
	"strings"
	"testing"
	"time"

	"github.com/ClickHouse/clickhouse-go/v2"
	"github.com/reylosql/reylo/go/e2e/clickhousedb"
	"github.com/reylosql/reylo/go/e2e/dsn"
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
// whose column keeps another precision, which the driver alone reads as another time.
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
				`get_order.sql: column "placed_at" is DateTime64(3, 'UTC'), not the DateTime64(6)`: "modify column placed_at DateTime64(3, 'UTC')",
				`get_order.sql: the statement returned no column "spot"`:                           "rename column spot to place",
			} {
				run("alter table " + database + ".orders " + change)
				if r, err := (clickhousedb.GetOrderQuery{ID: 1}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("want %s: %+v %v", want, r, err)
				}
				run(map[bool]string{true: "alter table " + database + ".orders modify column placed_at DateTime64(6, 'UTC')", false: "alter table " + database + ".orders rename column place to spot"}[strings.HasPrefix(change, "modify")])
			}
			run("drop database " + database)
		})
	}
}

// TestBreak ends a loop at its first row, which leaves a result of ten billion unread.
func TestBreak(t *testing.T) {
	for _, proto := range []string{"native", "http"} {
		db, start := open(t, proto, nil), time.Now()
		for r, err := range (clickhousedb.EveryNumberQuery{}).All(context.Background(), db) {
			if err != nil || r.Number != 0 {
				t.Error(r, err)
			}
			break
		}
		if took := time.Since(start); took > 5*time.Second {
			t.Errorf("%s: it took %v to leave the loop", proto, took)
		}
	}
}
