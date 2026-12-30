package clickhouse

import (
	"context"
	"errors"
	"os"
	"strings"
	"testing"

	"github.com/ClickHouse/clickhouse-go/v2"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/matrix"
	matrixdb "github.com/reylosql/reylo/go/e2e/matrixdb/clickhouse"
)

func TestClickHouse(t *testing.T) {
	modes := map[string]func(t *testing.T) matrix.Conn{}
	for mode, native := range map[string]string{"native": os.Getenv("REYLO_TEST_CLICKHOUSE_NATIVE"), "http": ""} {
		modes[mode] = func(t *testing.T) matrix.Conn {
			o := dsn.ClickHouse(os.Getenv("REYLO_TEST_CLICKHOUSE"), native)
			o.Auth.Database = matrix.Database(mode)
			o.Settings = clickhouse.Settings{"session_timezone": "Asia/Tokyo"}
			db, err := clickhouse.Open(o)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { db.Close() })
			return matrix.Conn{
				DB: db,
				Text: func(ctx context.Context, sql string, _ ...any) (s *string, err error) {
					if strings.Contains(sql, "_newyork ") && !strings.Contains(sql, "toTimeZone") {
						// In whose own zone two times an hour apart have one text.
						sql += " settings date_time_output_format = 'unix_timestamp'"
					}
					err = db.QueryRow(ctx, sql).Scan(&s)
					return s, err
				},
				Exec: func(ctx context.Context, sql string) error { return db.Exec(ctx, sql) },
				Server: func(err error) bool {
					return errors.As(err, new(*clickhouse.Exception)) || strings.Contains(err.Error(), "DB::Exception")
				},
			}
		}
	}
	matrix.Run(t, "clickhouse", "clickhouse", matrixdb.Entries, modes)
}
