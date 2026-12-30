package pgcheck

import (
	"context"
	"encoding/json"
	"os"
	"reflect"
	"strings"
	"sync"
	"testing"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgtype"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/reylosql/reylo/go/e2e/pgdb"
)

// modes are the ways pgx runs a statement. A connection through PgBouncer uses exec or simple.
var modes = map[string]pgx.QueryExecMode{"cached": pgx.QueryExecModeCacheStatement, "described": pgx.QueryExecModeCacheDescribe, "exec": pgx.QueryExecModeExec, "simple": pgx.QueryExecModeSimpleProtocol}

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
	for name, mode := range modes {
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
			moves := []pgdb.MoveCustomersMove{{ID: 7, Home: pgdb.Address{Street: ptr("Side"), Zip: ptr("1"), At: &pgdb.Geo{Lat: ptr(3.5)}}}}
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

// TestRowsTenant writes a composite in a ::rows parameter to a schema whose types of the same names have their
// fields in another order, which the search_path finds first.
func TestRowsTenant(t *testing.T) {
	ctx := t.Context()
	conn, err := pgx.Connect(ctx, os.Getenv("PG_URL"))
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close(ctx)
	tx, err := conn.Begin(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback(ctx)
	if _, err := tx.Exec(ctx, `create schema tenant; create type tenant.geo as (lng float8, lat float8);
		do $$ begin execute (select 'create type tenant.address as (' || string_agg(quote_ident(attname) || ' ' || case attname when 'at' then 'tenant.geo' else format_type(atttypid, atttypmod) end, ', ' order by attnum desc) || ')'
			from pg_attribute where attrelid = 'public.address'::regclass and attnum > 0 and not attisdropped); end $$;
		create table tenant.customers (id bigint, home tenant.address, past tenant.address[]);
		insert into tenant.customers values (7);
		set local search_path = tenant, public`); err != nil {
		t.Fatal(err)
	}
	home := pgdb.Address{Street: ptr(`Main "St", 1`), Zip: ptr("90210"), At: &pgdb.Geo{Lat: ptr(1.0), Lng: ptr(2.0)}, Moods: []*pgdb.Mood{ptr(pgdb.MoodNull), nil}, Meta: json.RawMessage(`{"a": [1]}`), Photo: []byte{0, 255}}
	if n, err := (pgdb.MoveCustomersQuery{Moves: []pgdb.MoveCustomersMove{{ID: 7, Home: home, Past: []pgdb.Address{home}}}}).Run(ctx, tx); err != nil || n != 1 {
		t.Fatal(n, err)
	}
	// A JSON null there would be read as NULL.
	void := pgdb.Address{Meta: json.RawMessage("null")}
	for want, move := range map[string]pgdb.MoveCustomersMove{"member home: member meta: a JSON null": {ID: 7, Home: void}, "member past: element 1: member meta: a JSON null": {ID: 7, Past: []pgdb.Address{void}}} {
		if _, err := (pgdb.MoveCustomersQuery{Moves: []pgdb.MoveCustomersMove{move}}).Run(ctx, tx); err == nil || !strings.Contains(err.Error(), "move_customers.sql: parameter :moves: row 1: "+want) {
			t.Errorf("%s: %v", want, err)
		}
	}
	for _, at := range []string{"home", "past[1]"} {
		var got string
		if err := tx.QueryRow(ctx, "select row_to_json(v)::text from (select (a).street, (a).zip, ((a).at).lat, ((a).at).lng, (a).moods, (a).meta, (a).photo, (a).visits from (select "+at+" from customers) c(a)) v").Scan(&got); err != nil {
			t.Fatal(err)
		}
		if want := `{"street":"Main \"St\", 1","zip":"90210","lat":1,"lng":2,"moods":["NULL",null],"meta":{"a": [1]},"photo":"\\x00ff","visits":null}`; got != want {
			t.Errorf("%s was stored as\n%s, not\n%s", at, got, want)
		}
	}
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

// TestConcurrent runs one query's value many times at once on a pool, beside others that share its slices, as a
// server's requests do. run.sh runs it under Go's race detector.
func TestConcurrent(t *testing.T) {
	ctx := t.Context()
	pool, err := pgxpool.New(ctx, os.Getenv("PG_MOVED_URL"))
	if err != nil {
		t.Fatal(err)
	}
	defer pool.Close()
	if _, err := pool.Exec(ctx, "truncate customers"); err != nil {
		t.Fatal(err)
	}
	full := pgdb.InsertCustomerQuery{ID: 1, Home: pgdb.Address{Street: ptr("Main"), Zip: ptr("1"), Moods: []*pgdb.Mood{ptr(pgdb.MoodSad)}, Photo: []byte{0, 255}}, Moods: []pgdb.Mood{pgdb.MoodSad}, Embedding: []float32{1, 2, 3}, Emails: []string{"a@b"}}
	if _, err := full.Run(ctx, pool); err != nil {
		t.Fatal(err)
	}
	get, near := pgdb.GetCustomerQuery{ID: 1}, pgdb.CustomersNearQuery{Embedding: full.Embedding, Moods: full.Moods}
	want, err := get.Run(ctx, pool)
	if err != nil {
		t.Fatal(err)
	}
	var all sync.WaitGroup
	for i := range 40 {
		all.Go(func() {
			q := full
			q.ID = int64(i) + 2
			if _, err := q.Run(ctx, pool); err != nil {
				t.Error(err)
			}
			if got, err := get.Run(ctx, pool); err != nil || !reflect.DeepEqual(got, want) {
				t.Errorf("read %+v %v, not %+v", got, err, want)
			}
			for row, err := range near.All(ctx, pool) {
				if err != nil || *row.Home.Zip != "1" {
					t.Errorf("near %+v %v", row, err)
				}
			}
		})
	}
	all.Wait()
	var different int
	if err := pool.QueryRow(ctx, "select count(distinct (home, moods, embedding::text, emails)) from customers").Scan(&different); err != nil || different != 1 {
		t.Errorf("%d different rows stored %v", different, err)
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
	moves := pgdb.MoveCustomersQuery{Moves: []pgdb.MoveCustomersMove{{ID: id, Home: pgdb.Address{At: &pgdb.Geo{Lng: ptr(9.0)}}}}}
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
