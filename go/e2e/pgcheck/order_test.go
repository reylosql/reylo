package pgcheck

import (
	"context"
	"encoding/json"
	"os"
	"strings"
	"testing"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgtype"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/reylosql/reylo/go/e2e/pgdb"
)

// asks counts the times a connection is asked how its types order their fields.
type asks int

func (n *asks) TraceQueryStart(ctx context.Context, _ *pgx.Conn, data pgx.TraceQueryStartData) context.Context {
	if strings.HasPrefix(data.SQL, "with recursive t(oid)") {
		*n++
	}
	return ctx
}

func (*asks) TraceQueryEnd(context.Context, *pgx.Conn, pgx.TraceQueryEndData) {}

// moved is a connection to the database that has each type's fields in another order, in a transaction.
func moved(t *testing.T, mode pgx.QueryExecMode, n *asks) pgx.Tx {
	t.Helper()
	config, err := pgx.ParseConfig(os.Getenv("PG_MOVED_URL"))
	if err != nil {
		t.Fatal(err)
	}
	config.DefaultQueryExecMode, config.Tracer = mode, n
	conn, err := pgx.ConnectConfig(t.Context(), config)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { conn.Close(context.Background()) })
	tx, err := conn.Begin(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	if _, err := tx.Exec(t.Context(), "truncate customers"); err != nil {
		t.Fatal(err)
	}
	return tx
}

// TestRowsByName passes and reads a table's whole row, and a member of a ::rows parameter, by the names of
// their fields.
func TestRowsByName(t *testing.T) {
	for name, mode := range map[string]pgx.QueryExecMode{"cached": pgx.QueryExecModeCacheStatement, "described": pgx.QueryExecModeCacheDescribe, "exec": pgx.QueryExecModeExec, "simple": pgx.QueryExecModeSimpleProtocol} {
		t.Run(name, func(t *testing.T) {
			ctx, n := t.Context(), asks(0)
			tx := moved(t, mode, &n)
			home := pgdb.Address{Street: ptr("Main"), Zip: ptr("90210"), At: &pgdb.Geo{Lat: ptr(1.5), Lng: ptr(-2.5)}, Moods: []*pgdb.Mood{ptr(pgdb.MoodSad)}}
			put := pgdb.Customers{ID: ptr(int64(7)), Home: &home, Past: []*pgdb.Address{&home, nil}, Moods: []*pgdb.Mood{ptr(pgdb.MoodNull)}, Embedding: []float32{1, 2, 3}, Docs: []json.RawMessage{}, Emails: []*string{}, Stays: nil}
			if _, err := (pgdb.PutCustomerQuery{Customer: put}).Run(ctx, tx); err == nil {
				t.Fatal("a null went into a column that takes none")
			}
			n = 0
			tx = moved(t, mode, &n)
			put.Stays = []*pgtype.Interval{}
			if _, err := (pgdb.PutCustomerQuery{Customer: put}).Run(ctx, tx); err != nil {
				t.Fatal(err)
			}
			row, err := pgdb.CustomerRowQuery{ID: 7}.Run(ctx, tx)
			if err != nil || row == nil {
				t.Fatalf("%v %v", row, err)
			}
			got, _ := json.Marshal(row.Customer)
			want, _ := json.Marshal(put)
			if string(got) != string(want) {
				t.Errorf("read\n%s, wrote\n%s", got, want)
			}
			var lat float64
			if err := tx.QueryRow(ctx, "select ((past[1]).at).lat from customers").Scan(&lat); err != nil || lat != 1.5 {
				t.Errorf("stored %v %v", lat, err)
			}
			moves := []pgdb.MoveCustomersMove{{ID: 7, Home: pgdb.MoveCustomersHome{Street: ptr("Side"), Zip: ptr("1"), At: &pgdb.MoveCustomersAt{Lat: ptr(pgdb.JSONFloat(3.5))}}, Past: []pgdb.MoveCustomersPast{}}}
			if changed, err := (pgdb.MoveCustomersQuery{Moves: moves}).Run(ctx, tx); err != nil || changed != 1 {
				t.Fatal(changed, err)
			}
			var batch pgx.Batch
			queued := pgdb.GetCustomerQuery{ID: 7}.Queue(&batch)
			if err := tx.SendBatch(ctx, &batch).Close(); err != nil {
				t.Fatal(err)
			}
			if r, err := queued.Result(); err != nil || *r.Home.Street != "Side" || *r.Home.Zip != "1" || *r.Home.At.Lat != 3.5 || r.Home.At.Lng != nil {
				t.Errorf("moved to %+v %v", r, err)
			}
			// Once for customers, and once for address, which get_customer.sql names.
			if n != 2 {
				t.Errorf("asked %d times", n)
			}
		})
	}
}

// TestRowOrder writes a composite in the order the types of its name have where its own has another, and
// refuses one with two orders, or whose fields or type are gone, until the schema is put right.
func TestRowOrder(t *testing.T) {
	place := pgdb.Geo{Lat: ptr(1.0), Lng: ptr(2.0)}
	near := pgdb.CustomersNearQuery{Embedding: []float32{1, 2, 3}, Moods: []pgdb.Mood{pgdb.MoodSad}, At: &place}
	for name, c := range map[string]struct{ change, want, mend string }{
		"its own order":                 {"create schema api; create type api.geo as (lat float8, lng float8)", "types named geo that order them differently: (lat, lng) and (lng, lat).", "drop type api.geo"},
		"a namesake of other fields":    {"create schema api; create type api.geo as (lat float8)", "", ""},
		"a namesake of its own order":   {"create schema api; create type api.geo as (lng float8, lat float8)", "", ""},
		"a field renamed":               {"alter type geo rename attribute lng to lon", "customers_near.sql: parameter :at is public.geo, whose fields were (lat, lng) when this code was generated and are (lon, lat) in this database", "alter type geo rename attribute lon to lng"},
		"a field added":                 {"alter type geo add attribute alt float8 cascade", "and are (lng, lat, alt) in this database", "alter type geo drop attribute alt cascade"},
		"a namesake with a field added": {"alter type geo add attribute alt float8 cascade; create schema api; create type api.geo as (lat float8, lng float8)", "and are (lng, lat, alt) in this database", ""},
		"a dropped column":              {"alter type geo add attribute alt float8 cascade; alter type geo drop attribute alt cascade", "", ""},
	} {
		t.Run(name, func(t *testing.T) {
			ctx, n := t.Context(), asks(0)
			tx := moved(t, pgx.QueryExecModeCacheStatement, &n)
			if _, err := (pgdb.InsertCustomerQuery{ID: 1, Home: pgdb.Address{At: &place}, Moods: []pgdb.Mood{pgdb.MoodSad}, Embedding: []float32{1, 2, 3}}).Run(ctx, tx); err != nil {
				t.Fatal(err)
			}
			if _, err := tx.Exec(ctx, c.change); err != nil {
				t.Fatal(err)
			}
			run := func(want string) {
				t.Helper()
				rows, err := near.Run(ctx, tx)
				if want == "" && (err != nil || len(rows) != 1 || *rows[0].Home.At.Lat != 1 || *rows[0].Home.At.Lng != 2) || want != "" && (err == nil || !strings.Contains(err.Error(), want)) {
					t.Fatalf("read %+v, error %v, want %q", rows, err, want)
				}
			}
			run(c.want)
			if c.mend != "" {
				if _, err := tx.Exec(ctx, c.mend); err != nil {
					t.Fatal(err)
				}
				run("")
			}
		})
	}
	t.Run("no type of its name", func(t *testing.T) {
		n := asks(0)
		tx := moved(t, pgx.QueryExecModeExec, &n)
		if _, err := tx.Exec(t.Context(), "alter type geo rename to spot"); err != nil {
			t.Fatal(err)
		}
		if _, err := near.Run(t.Context(), tx); err == nil || !strings.Contains(err.Error(), "and this database has no type named geo") {
			t.Fatal(err)
		}
	})
}

// TestRowOrderPool asks each connection of a pool once, whatever runs on it.
func TestRowOrderPool(t *testing.T) {
	ctx, n := t.Context(), asks(0)
	config, err := pgxpool.ParseConfig(os.Getenv("PG_MOVED_URL"))
	if err != nil {
		t.Fatal(err)
	}
	config.MaxConns, config.ConnConfig.Tracer = 1, &n
	pool, err := pgxpool.NewWithConfig(ctx, config)
	if err != nil {
		t.Fatal(err)
	}
	defer pool.Close()
	if _, err := pool.Exec(ctx, "truncate customers"); err != nil {
		t.Fatal(err)
	}
	home := pgdb.Address{Street: ptr("Main"), Zip: ptr("1")}
	for id := range int64(3) {
		if _, err := (pgdb.InsertCustomerQuery{ID: id, Home: home, Moods: []pgdb.Mood{}, Embedding: []float32{1, 2, 3}}).Run(ctx, pool); err != nil {
			t.Fatal(err)
		}
	}
	for row, err := range (pgdb.CustomersNearQuery{Embedding: []float32{1, 2, 3}}).All(ctx, pool) {
		if err != nil || *row.Home.Street != "Main" || *row.Home.Zip != "1" {
			t.Fatalf("%+v %v", row, err)
		}
	}
	err = pgx.BeginFunc(ctx, pool, func(tx pgx.Tx) error {
		r, err := pgdb.GetCustomerQuery{ID: 2}.Run(ctx, tx)
		if err == nil && *r.Home.Zip != "1" {
			t.Errorf("read %+v", r.Home)
		}
		return err
	})
	// Once for address, and once for geo, which customers_near.sql alone names.
	if err != nil || n != 2 {
		t.Fatalf("asked %d times, %v", n, err)
	}
}

// TestRowOrderMigrated runs statements on a connection while another session changes their types.
func TestRowOrderMigrated(t *testing.T) {
	ctx, n := t.Context(), asks(0)
	open := func() *pgx.Conn {
		config, err := pgx.ParseConfig(os.Getenv("PG_MOVED_URL"))
		if err != nil {
			t.Fatal(err)
		}
		config.DefaultQueryExecMode, config.Tracer = pgx.QueryExecModeExec, &n
		conn, err := pgx.ConnectConfig(ctx, config)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { conn.Close(context.Background()) })
		return conn
	}
	conn, other := open(), open()
	change := func(sql string) {
		t.Helper()
		if _, err := other.Exec(context.Background(), sql); err != nil {
			t.Fatal(err)
		}
	}
	check := func(what string, err error, want string) {
		t.Helper()
		if want == "" && err != nil || want != "" && (err == nil || !strings.Contains(err.Error(), want)) {
			t.Fatalf("%s: error %v, want %q", what, err, want)
		}
	}
	change("truncate customers")
	id := int64(0)
	insert := func() error {
		id++
		_, err := pgdb.InsertCustomerQuery{ID: id, Home: pgdb.Address{Street: ptr("Main"), Zip: ptr("1"), At: &pgdb.Geo{Lat: ptr(1.0), Lng: ptr(2.0)}}, Moods: []pgdb.Mood{}, Embedding: []float32{1, 2, 3}}.Run(ctx, conn)
		return err
	}
	row := func() error {
		r, err := pgdb.CustomerRowQuery{ID: id}.Run(ctx, conn)
		if err == nil && (*r.Customer.Home.Street != "Main" || *r.Customer.Home.Zip != "1" || *r.Customer.Home.At.Lat != 1 || *r.Customer.Home.At.Lng != 2) {
			t.Fatalf("read %+v", r.Customer.Home)
		}
		return err
	}
	check("insert", insert(), "")
	// A field more, which another statement's types tell the connection of after it has worked out an order.
	change("alter type address add attribute extra text cascade")
	check("read after a field is added", row(), "")
	check("insert after a field is added", insert(), "zip, street, extra) in this database")
	change("alter type address drop attribute extra cascade")
	check("insert after it is dropped", insert(), "")
	// The same number of fields in another order.
	check("read", row(), "")
	change("alter type geo drop attribute lng cascade; alter type geo add attribute lng double precision cascade; truncate customers")
	other.Close(ctx)
	conn, other = open(), open()
	check("insert in the order the code was generated in", insert(), "")
	check("read it", row(), "")
	change("alter type geo drop attribute lat cascade; alter type geo add attribute lat double precision cascade; truncate customers")
	conn = open()
	check("insert after its fields move back", insert(), "")
	check("read it", row(), "")
	// A field renamed is refused, in a composite and in a row parameter's, until it has its name again.
	change("alter type geo rename attribute lng to lon")
	conn = open()
	moves := pgdb.MoveCustomersQuery{Moves: []pgdb.MoveCustomersMove{{ID: id, Home: pgdb.MoveCustomersHome{At: &pgdb.MoveCustomersAt{Lng: ptr(pgdb.JSONFloat(9))}}, Past: []pgdb.MoveCustomersPast{}}}}
	const renamed = "where (lat, lng) were expected: run reylo generate again"
	check("read a field renamed", row(), renamed)
	check("read it again", row(), renamed)
	_, err := moves.Run(ctx, conn)
	check("a row parameter", err, "move_customers.sql: parameter :moves is public.address, whose fields were (street, zip,")
	change("alter type geo rename attribute lon to lng")
	check("read once it has its name again", row(), "")
	_, err = moves.Run(ctx, conn)
	check("a row parameter again", err, "")
	// A batch's arguments are written for the connection it is first sent on.
	var batch pgx.Batch
	pgdb.GetCustomerQuery{ID: id}.Queue(&batch)
	check("a batch", conn.SendBatch(ctx, &batch).Close(), "")
	check("the same batch on another connection", open().SendBatch(ctx, &batch).Close(), "isn't the public.address this connection was told of")
}
