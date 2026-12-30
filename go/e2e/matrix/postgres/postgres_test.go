package postgres

import (
	"context"
	"errors"
	"net/url"
	"os"
	"testing"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"

	"github.com/reylosql/reylo/go/e2e/matrix"
	"github.com/reylosql/reylo/go/e2e/matrixdb/postgres"
)

// TestPostgres runs the matrix each way pgx sends a statement, in sessions of different zones.
func TestPostgres(t *testing.T) {
	modes := map[string]func(t *testing.T) matrix.Conn{}
	for name, how := range map[string]struct {
		mode pgx.QueryExecMode
		zone string
	}{
		"cached":    {pgx.QueryExecModeCacheStatement, "UTC"},
		"described": {pgx.QueryExecModeCacheDescribe, "Asia/Kolkata"},
		"exec":      {pgx.QueryExecModeExec, "Asia/Kolkata"},
		"simple":    {pgx.QueryExecModeSimpleProtocol, "America/St_Johns"},
	} {
		modes[name] = func(t *testing.T) matrix.Conn {
			u, err := url.Parse(os.Getenv("REYLO_TEST_PG"))
			if err != nil {
				t.Fatal(err)
			}
			u.Path = "/" + matrix.Database(name)
			config, err := pgx.ParseConfig(u.String())
			if err != nil {
				t.Fatal(err)
			}
			config.DefaultQueryExecMode, config.RuntimeParams["timezone"] = how.mode, how.zone
			conn, err := pgx.ConnectConfig(t.Context(), config)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { conn.Close(context.Background()) })
			return matrix.Conn{
				DB: conn,
				Text: func(ctx context.Context, sql string, args ...any) (s *string, err error) {
					err = conn.QueryRow(ctx, sql, args...).Scan(&s)
					return s, err
				},
				Exec: func(ctx context.Context, sql string) error {
					_, err := conn.Exec(ctx, sql)
					return err
				},
				Server: func(err error) bool { return errors.As(err, new(*pgconn.PgError)) },
			}
		}
	}
	matrix.Run(t, "postgres", "postgres", postgres.Entries, modes)
}
