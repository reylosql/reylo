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
		"same":        "Array(Tuple(sku String, quantity UInt32, note Nullable(String)))",
		"same in LC":  "Array(Tuple(sku LowCardinality(String), quantity UInt32, note LowCardinality(Nullable(String))))",
		"wider":       "Array(Tuple(sku String, quantity UInt64, note Nullable(String)))",
		"renamed":     "Array(Tuple(sku String, amount UInt32, note Nullable(String)))",
		"one more":    "Array(Tuple(sku String, quantity UInt32, note Nullable(String), extra String))",
		"never null":  "Array(Tuple(sku String, quantity UInt32, note String))",
		"other order": "Array(Tuple(quantity UInt32, sku String, note Nullable(String)))",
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
