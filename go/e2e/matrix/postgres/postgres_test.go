package postgres

import (
	"context"
	"errors"
	"net/url"
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgtype"
	pgxvec "github.com/pgvector/pgvector-go/pgx"

	"github.com/reylosql/reylo/go/e2e/matrix"
	"github.com/reylosql/reylo/go/e2e/matrixdb/postgres"
	"github.com/reylosql/reylo/go/e2e/matrixdb/postgres/nested"
)

// register tells a connection of each type the database defines that pgx can load, as a program may, whose values
// then arrive in binary.
func register(t *testing.T, conn *pgx.Conn) {
	rows, err := conn.Query(t.Context(), "select oid::regtype::text from pg_type where typnamespace = 'public'::regnamespace and typname !~ '^_?(in|out|nn)_|geo|box|raster'")
	if err != nil {
		t.Fatal(err)
	}
	names, err := pgx.CollectRows(rows, pgx.RowTo[string])
	if err != nil {
		t.Fatal(err)
	}
	if err := pgxvec.RegisterTypes(t.Context(), conn); err != nil {
		t.Fatal(err)
	}
	// One made of others loads once they have, and an older pgx loads fewer.
	all := len(names)
	for before := 0; before != len(names); {
		before = len(names)
		names = slices.DeleteFunc(names, func(name string) bool {
			own, err := conn.LoadType(t.Context(), name)
			if err == nil {
				conn.TypeMap().RegisterType(own)
			}
			return err == nil
		})
	}
	if len(names) > all/3 {
		t.Fatalf("%d types of %d can't be loaded: %v", len(names), all, names)
	}
}

// TestPostgres runs the matrix each way pgx sends a statement, in sessions of different zones, and once on a
// connection the program registered the database's types on.
func TestPostgres(t *testing.T) {
	modes := map[string]func(t *testing.T) matrix.Conn{}
	for name, how := range map[string]struct {
		mode pgx.QueryExecMode
		zone string
	}{
		"cached":     {pgx.QueryExecModeCacheStatement, "UTC"},
		"described":  {pgx.QueryExecModeCacheDescribe, "Asia/Kolkata"},
		"exec":       {pgx.QueryExecModeExec, "Asia/Kolkata"},
		"registered": {pgx.QueryExecModeCacheStatement, "Asia/Kolkata"},
		"simple":     {pgx.QueryExecModeSimpleProtocol, "America/St_Johns"},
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
			if name == "registered" {
				register(t, conn)
			}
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

// TestDimensions refuses an array that Postgres would store with other dimensions than it was given, or whose own
// don't hold its elements, and writes an empty one of any kind.
func TestDimensions(t *testing.T) {
	u, err := url.Parse(os.Getenv("REYLO_TEST_PG"))
	if err != nil {
		t.Fatal(err)
	}
	u.Path = "/" + matrix.Database("cached")
	conn, err := pgx.Connect(t.Context(), u.String())
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close(context.Background())
	tx, err := conn.Begin(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	dims := func(lengths ...int32) (d []pgtype.ArrayDimension) {
		for _, n := range lengths {
			d = append(d, pgtype.ArrayDimension{Length: n, LowerBound: 1})
		}
		return d
	}
	id := int32(1 << 20)
	for _, c := range []struct {
		elements int
		dims     []pgtype.ArrayDimension
		want     string
	}{
		{0, nil, ""}, {0, dims(), ""}, {0, dims(0), ""}, {4, nil, ""}, {4, dims(2, 2), ""}, {4, dims(1, 4), ""},
		{0, dims(2, 0), "several dimensions and no elements"}, {0, dims(0, 0), "several dimensions and no elements"}, {0, dims(1<<16, 1<<16), "several dimensions and no elements"},
		{4, dims(2, 0), "another number of elements than its 4"}, {4, dims(3, 2), "another number of elements than its 4"}, {4, dims(1<<16, 1<<16, 1<<30, 4), "another number of elements than its 4"},
		{4, dims(-2, -2), "a dimension of -2"},
	} {
		id++
		_, scalars := nested.BigintDimensionsWriteQuery{ID: id, V: &pgtype.Array[int64]{Elements: make([]int64, c.elements), Dims: c.dims, Valid: true}}.Run(t.Context(), tx)
		id++
		rows := nested.BigintCompositesWriteP{ID: id, V: &pgtype.Array[nested.RBigint]{Elements: make([]nested.RBigint, c.elements), Dims: c.dims, Valid: true}}
		_, composites := nested.BigintCompositesWriteQuery{P: rows}.Run(t.Context(), tx)
		for what, err := range map[string]error{"bigint[]": scalars, "composites": composites} {
			if (err == nil) != (c.want == "") || err != nil && !strings.Contains(err.Error(), c.want) {
				t.Errorf("%d elements of %s in %v: %v, want %q", c.elements, what, c.dims, err, c.want)
			}
		}
	}
}
