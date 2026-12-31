package pgcheck

import (
	"context"
	"encoding/json"
	"math"
	"net"
	"net/netip"
	"os"
	"reflect"
	"strings"
	"testing"
	"time"
	"uuid"

	"cloud.google.com/go/civil"
	guuid "github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgtype"
	pgxvec "github.com/pgvector/pgvector-go/pgx"
	"github.com/shopspring/decimal"

	"github.com/reylosql/reylo/go/e2e/pgcodecs"
	"github.com/reylosql/reylo/go/e2e/pgdb"
)

func ptr[T any](v T) *T { return &v }

// customers runs a check on a connection that knows none of the sample's own types, whose values arrive
// as text, and on one the program registered them with, whose values arrive in binary, each on the database
// the code was generated on and on one that has the fields of each type in another order.
func customers(t *testing.T, check func(t *testing.T, conn *pgx.Conn)) {
	for _, on := range []struct {
		name, url  string
		registered bool
	}{{"as text", "PG_URL", false}, {"in binary", "PG_URL", true}, {"moved, as text", "PG_MOVED_URL", false}, {"moved, in binary", "PG_MOVED_URL", true}} {
		t.Run(on.name, func(t *testing.T) {
			conn, err := pgx.Connect(t.Context(), os.Getenv(on.url))
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { conn.Close(context.Background()) })
			if _, err := conn.Exec(t.Context(), "truncate customers"); err != nil {
				t.Fatal(err)
			}
			if on.registered {
				types, err := conn.LoadTypes(t.Context(), []string{"mood", "_mood", "geo", "address", "_address"})
				if err != nil {
					t.Fatal(err)
				}
				conn.TypeMap().RegisterTypes(types)
				// pgvector's types as their own bytes.
				for _, name := range []string{"vector", "halfvec"} {
					var oid uint32
					if err := conn.QueryRow(t.Context(), "select $1::text::regtype::oid", name).Scan(&oid); err != nil {
						t.Fatal(err)
					}
					conn.TypeMap().RegisterType(&pgtype.Type{Name: name, OID: oid, Codec: pgtype.ByteaCodec{}})
				}
			}
			check(t, conn)
		})
	}
}

// awkward are texts whose quoting in an array's or a composite's text goes wrong most easily.
var awkward = []string{"", " ", "a,b", `say "hi"`, `back\slash`, `\"`, "(x)", "{y}", "NULL", "null", "line\nbreak\ttab", "é 日本 🙂", "'", `","`, " lead", "trail "}

func TestCustomers(t *testing.T) {
	customers(t, func(t *testing.T, conn *pgx.Conn) {
		ctx := t.Context()
		numeric := func(s string) *pgtype.Numeric {
			var n pgtype.Numeric
			if err := n.Scan(s); err != nil {
				t.Fatal(err)
			}
			return &n
		}
		at := time.Date(2026, 12, 29, 10, 11, 12, 345678000, time.UTC)
		full := pgdb.Address{
			Street: ptr(`1 "Main", \St`), Zip: ptr("(1)"), Moods: []*pgdb.Mood{ptr(pgdb.MoodOkFine), nil, ptr(pgdb.MoodNull)}, At: &pgdb.Geo{Lat: ptr(-0.1), Lng: nil},
			Seen: &at, Since: ptr(at.Truncate(24 * time.Hour)), Balance: numeric("-1234567890123456789.120"), Photo: []byte{0, '\\', '"', 0xff}, Meta: json.RawMessage(`{"a": "b\"\\,)"}`), Notes: []json.RawMessage{json.RawMessage("[1, 2]"), json.RawMessage(`["}", null]`), json.RawMessage("null"), nil},
			Ref: ptr(guuid.New()), Stay: &pgtype.Interval{Months: 1, Days: -2, Microseconds: 3, Valid: true}, IP: ptr(netip.MustParsePrefix("10.1.2.3/8")), Visits: []*int32{ptr(int32(-1)), nil}, Mac: ptr(net.HardwareAddr{8, 0, 0x2b, 1, 2, 3}),
		}
		q := pgdb.InsertCustomerQuery{
			ID: 1, Input: pgdb.InsertCustomerInput{Home: full, Other: &pgdb.Address{}, Past: []pgdb.Address{full, {}, {Street: ptr("")}}}, Moods: []pgdb.Mood{pgdb.MoodSad, pgdb.MoodOkFine, pgdb.MoodNull}, Wishes: []pgdb.Mood{},
			Embedding: []float32{1.5, -0.25, 3e-5}, Half: []float32{0.5, -2, 0}, Docs: []json.RawMessage{json.RawMessage(`{"k": [1, "}"]}`), json.RawMessage(`null`), json.RawMessage(`"text"`)}, Stays: []pgtype.Interval{{Days: 1, Valid: true}}, Mac: ptr(net.HardwareAddr{1, 2, 3, 4, 5, 6}), Macs: []net.HardwareAddr{{8, 0, 0x2b, 1, 2, 3, 4, 5}}, Emails: []string{"a@b.c", `"q,"@{x}`},
		}
		if n, err := q.Run(ctx, conn); err != nil || n != 1 {
			t.Fatalf("insert %d %v", n, err)
		}
		same := func(what string, got, want any) {
			t.Helper()
			// A time's zone and a numeric's exponent have several forms of one value.
			g, _ := json.Marshal(got)
			w, _ := json.Marshal(want)
			if string(g) != string(w) {
				t.Errorf("%s:\n got %s\nwant %s", what, g, w)
			}
		}
		r, err := pgdb.GetCustomerQuery{ID: 1}.Run(ctx, conn)
		if err != nil || r == nil {
			t.Fatalf("get %v %v", r, err)
		}
		if r.Home.Seen != nil {
			*r.Home.Seen, *r.Past[0].Seen = r.Home.Seen.UTC(), r.Past[0].Seen.UTC()
		}
		same("home", r.Home, q.Input.Home)
		same("other", r.Other, q.Input.Other)
		same("past", r.Past, q.Input.Past)
		same("moods", r.Moods, q.Moods)
		same("wishes", r.Wishes, q.Wishes)
		same("docs", r.Docs, q.Docs)
		same("mac", r.Mac, q.Mac)
		same("macs", r.Macs, q.Macs)
		same("emails", r.Emails, q.Emails)
		if !reflect.DeepEqual(r.Embedding, q.Embedding) || !reflect.DeepEqual(r.Half, q.Half) || string(r.Home.Photo) != string(full.Photo) || r.Home.At.Lng != nil || r.Other.Moods != nil || r.Wishes == nil {
			t.Errorf("read %+v", r)
		}
		// What one statement reads goes into another, and each null is nil.
		again := pgdb.InsertCustomerQuery{ID: 2, Input: pgdb.InsertCustomerInput{Home: r.Home}, Moods: []pgdb.Mood{*r.Moods[0]}, Embedding: r.Embedding}
		if _, err := again.Run(ctx, conn); err != nil {
			t.Fatal(err)
		}
		two, err := pgdb.GetCustomerQuery{ID: 2}.Run(ctx, conn)
		if err != nil || two.Other != nil || two.Past == nil || len(two.Past) != 0 || two.Wishes != nil || two.Half != nil || two.Docs == nil || len(two.Docs) != 0 {
			t.Fatalf("nulls %+v %v", two, err)
		}
		if two.Home.Seen != nil {
			*two.Home.Seen = two.Home.Seen.UTC()
		}
		same("home again", two.Home, q.Input.Home)
		// The same rows through a rows parameter, whose members take the same types.
		rows := pgdb.InsertCustomersQuery{Customers: []pgdb.InsertCustomersCustomer{
			{ID: 4, Home: q.Input.Home, Other: q.Input.Other, Past: q.Input.Past, Moods: q.Moods, Wishes: q.Wishes, Embedding: q.Embedding, Half: q.Half, Docs: q.Docs, Stays: q.Stays, Mac: q.Mac, Macs: q.Macs, Emails: q.Emails},
			{ID: 5, Home: q.Input.Home, Embedding: q.Embedding},
		}}
		if n, err := rows.Run(ctx, conn); err != nil || n != 2 {
			t.Fatalf("insert %d rows %v", n, err)
		}
		var stored int
		if err := conn.QueryRow(ctx, "select count(*) from customers a join customers b on b.id = a.id + 3 where a.id in (1, 2) and (a.home, a.other, a.past, a.wishes, a.embedding, a.half, a.docs, a.stays, a.mac, a.macs, a.emails)::text = (b.home, b.other, b.past, b.wishes, b.embedding, b.half, b.docs, b.stays, b.mac, b.macs, b.emails)::text").Scan(&stored); err != nil || stored != 2 {
			t.Fatalf("%d of 2 rows were stored alike %v", stored, err)
		}
		if _, err := conn.Exec(ctx, "delete from customers where id in (4, 5)"); err != nil {
			t.Fatal(err)
		}
		// Each awkward text survives as a field, inside an array of composites, and in the server's eyes.
		for i, s := range awkward {
			one := pgdb.InsertCustomerQuery{ID: int64(10 + i), Input: pgdb.InsertCustomerInput{Home: pgdb.Address{Street: &s}, Past: []pgdb.Address{{Street: &s, At: &pgdb.Geo{}}}}, Moods: []pgdb.Mood{}, Embedding: []float32{0, 0, 1}}
			if _, err := one.Run(ctx, conn); err != nil {
				t.Fatalf("%q: %v", s, err)
			}
			var stored, past string
			if err := conn.QueryRow(ctx, "select (home).street, (past[1]).street from customers where id = $1", one.ID).Scan(&stored, &past); err != nil || stored != s || past != s {
				t.Errorf("%q was stored as %q and %q, %v", s, stored, past, err)
			}
			if r, err := (pgdb.GetCustomerQuery{ID: one.ID}).Run(ctx, conn); err != nil || *r.Home.Street != s || *r.Past[0].Street != s || r.Past[0].At == nil {
				t.Errorf("%q was read as %+v %v", s, r, err)
			}
		}
		// An array of a domain over a composite, and of a domain over that one, which the database names by neither.
		known, err := pgdb.CustomerAddressesQuery{ID: 2}.Run(ctx, conn)
		if err != nil || known == nil || len(known.Known) != 2 || known.Known[1] != nil || !reflect.DeepEqual(known.Known[0].Street, full.Street) || len(known.Billing) != 1 || !reflect.DeepEqual(known.Billing[0].At, full.At) {
			t.Fatalf("domains over a composite %+v %v", known, err)
		}
		// An array of composites the statement builds, and one in a row parameter.
		near, err := pgdb.CustomersNearQuery{Embedding: q.Embedding, Moods: []pgdb.Mood{pgdb.MoodNull}, Place: pgdb.CustomersNearPlace{At: full.At}}.Run(ctx, conn)
		if err != nil || len(near) != 1 || near[0].ID != 1 {
			// Two composites are equal where the same field is null in both.
			t.Fatalf("near a composite with a null field %v %v", near, err)
		}
		near, err = pgdb.CustomersNearQuery{Embedding: q.Embedding, Moods: []pgdb.Mood{pgdb.MoodSad}}.Run(ctx, conn)
		if err != nil || len(near) != 2 {
			t.Fatalf("near any place %v %v", near, err)
		}
		place := pgdb.Geo{Lat: ptr(math.Pi), Lng: ptr(-1e300)}
		if _, err := (pgdb.InsertCustomerQuery{ID: 3, Input: pgdb.InsertCustomerInput{Home: pgdb.Address{At: &place}}, Moods: []pgdb.Mood{pgdb.MoodSad}, Embedding: []float32{1, 0, 0}}).Run(ctx, conn); err != nil {
			t.Fatal(err)
		}
		near, err = pgdb.CustomersNearQuery{Embedding: []float32{1, 0, 0}, Moods: []pgdb.Mood{pgdb.MoodSad}, Place: pgdb.CustomersNearPlace{At: &place}}.Run(ctx, conn)
		if err != nil || len(near) != 1 || near[0].ID != 3 || *near[0].Distance != 0 || *near[0].Home.At.Lat != math.Pi || len(near[0].Homes) != 1 || *near[0].Homes[0].At.Lng != -1e300 {
			t.Fatalf("near %+v %v", near, err)
		}
		// Through a batch, too.
		var batch pgx.Batch
		queued := pgdb.GetCustomerQuery{ID: 3}.Queue(&batch)
		if err := conn.SendBatch(ctx, &batch).Close(); err != nil {
			t.Fatal(err)
		}
		if r, err := queued.Result(); err != nil || *r.Home.At.Lat != math.Pi {
			t.Fatalf("batch %+v %v", r, err)
		}
	})
}

func TestCustomerCodecs(t *testing.T) {
	customers(t, func(t *testing.T, conn *pgx.Conn) {
		ctx := t.Context()
		home := pgcodecs.Address{
			Street: ptr("x"), Moods: []*pgcodecs.Mood{ptr(pgcodecs.MoodSad)}, Seen: &pgtype.Timestamptz{InfinityModifier: pgtype.NegativeInfinity, Valid: true}, Since: &civil.Date{Year: 2026, Month: 12, Day: 29},
			Balance: ptr(decimal.RequireFromString("-0.00000000000000000001")), Ref: ptr(uuid.New()), Stay: ptr(-90 * time.Second), IP: ptr(netip.MustParseAddr("2001:db8::1")),
			Checked: &civil.DateTime{Date: civil.Date{Year: 2026, Month: 12, Day: 29}, Time: civil.Time{Hour: 23, Minute: 59, Second: 59, Nanosecond: 999999999}},
		}
		q := pgcodecs.InsertCustomerQuery{ID: 1, Input: pgcodecs.InsertCustomerInput{Home: home, Past: []pgcodecs.Address{home}}, Moods: []pgcodecs.Mood{}, Embedding: []float32{1, 2, 3}, Stays: []time.Duration{time.Hour, -time.Microsecond}}
		if _, err := q.Run(ctx, conn); err != nil {
			t.Fatal(err)
		}
		r, err := pgcodecs.GetCustomerQuery{ID: 1}.Run(ctx, conn)
		if err != nil {
			t.Fatal(err)
		}
		for _, got := range []pgcodecs.Address{r.Home, *r.Past[0]} {
			if *got.Checked != (civil.DateTime{Date: *home.Since, Time: civil.Time{Hour: 23, Minute: 59, Second: 59, Nanosecond: 999999000}}) {
				t.Errorf("a time finer than Postgres's was stored as %v", got.Checked)
			}
			if got.Seen.InfinityModifier != pgtype.NegativeInfinity || *got.Since != *home.Since || !got.Balance.Equal(*home.Balance) || *got.Ref != *home.Ref || *got.Stay != *home.Stay || *got.IP != *home.IP || got.Meta != nil || got.At != nil {
				t.Errorf("read %+v", got)
			}
		}
		if len(r.Stays) != 2 || *r.Stays[0] != time.Hour || *r.Stays[1] != -time.Microsecond {
			t.Errorf("stays %v", r.Stays)
		}
		// What a chosen type can't hold is an error that says where it is, inside a composite and an array.
		for set, want := range map[string]string{
			"home.stay = '1 mon'": "field stay: ", "home.balance = 'NaN'": "field balance: ", "home.ip = '10.0.0.0/8'": "field ip: ", "home.since = 'infinity'": "field since: ",
			"stays = '{1 hour,1 day}'": "element 2: ",
		} {
			tx, err := conn.Begin(ctx)
			if err != nil {
				t.Fatal(err)
			}
			if _, err := tx.Exec(ctx, "update customers set "+set); err != nil {
				t.Fatalf("%s: %v", set, err)
			}
			if r, err := (pgcodecs.GetCustomerQuery{ID: 1}).Run(ctx, tx); err == nil || !strings.HasPrefix(err.Error(), "get_customer.sql: ") || !strings.Contains(err.Error(), want) {
				t.Errorf("%s: read %+v, error %v", set, r, err)
			}
			tx.Rollback(ctx)
		}
	})
}

// TestChangedComposite reads a composite type that gains a field and then loses one while the connection is
// open: one it has gained is passed over, once the connection has been asked again.
func TestChangedComposite(t *testing.T) {
	customers(t, func(t *testing.T, conn *pgx.Conn) {
		ctx := t.Context()
		if _, err := (pgdb.InsertCustomerQuery{ID: 1, Moods: []pgdb.Mood{}, Embedding: []float32{1, 2, 3}}).Run(ctx, conn); err != nil {
			t.Fatal(err)
		}
		// The connection is told the fields at its first read.
		if _, err := (pgdb.GetCustomerQuery{ID: 1}).Run(ctx, conn); err != nil {
			t.Fatal(err)
		}
		tx, err := conn.Begin(ctx)
		if err != nil {
			t.Fatal(err)
		}
		defer tx.Rollback(ctx)
		if _, err := tx.Exec(ctx, "alter type geo add attribute alt double precision cascade; update customers set home.at = row(1, 2, 3)"); err != nil {
			t.Fatal(err)
		}
		get := pgdb.GetCustomerQuery{ID: 1}
		if r, err := get.Run(ctx, tx); err == nil || !strings.Contains(err.Error(), "public.geo has changed since this connection was told its fields: run the statement again") {
			t.Errorf("read %+v, error %v", r, err)
		}
		if r, err := get.Run(ctx, tx); err != nil || *r.Home.At.Lat+*r.Home.At.Lng != 3 {
			t.Errorf("read %+v, error %v", r, err)
		}
		if _, err := tx.Exec(ctx, "alter type geo drop attribute alt cascade; alter type geo drop attribute lat cascade; alter type geo add attribute latitude double precision cascade; discard plans"); err != nil {
			t.Fatal(err)
		}
		for _, want := range []string{"", "a value of public.geo has the fields (lng, latitude) here, where (lat, lng) were expected: run reylo generate again"} {
			if r, err := get.Run(ctx, tx); err == nil || !strings.Contains(err.Error(), want) {
				t.Errorf("read %+v, error %v", r, err)
			}
		}
	})
}

// TestPgvectorTypes reads and writes vectors where the program registered pgvector-go's types.
func TestPgvectorTypes(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	if err := pgxvec.RegisterTypes(ctx, conn); err != nil {
		t.Fatal(err)
	}
	if _, err := conn.Exec(ctx, "truncate customers"); err != nil {
		t.Fatal(err)
	}
	q := pgdb.InsertCustomerQuery{ID: 1, Moods: []pgdb.Mood{}, Embedding: []float32{1.5, -0.25, 3e-5}, Half: []float32{0.5, -2, 0}}
	if _, err := q.Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	if r, err := (pgdb.GetCustomerQuery{ID: 1}).Run(ctx, conn); err != nil || !reflect.DeepEqual(r.Embedding, q.Embedding) || !reflect.DeepEqual(r.Half, q.Half) {
		t.Fatalf("read %+v %v", r, err)
	}
	if _, err := conn.Exec(ctx, "update customers set half = null"); err != nil {
		t.Fatal(err)
	}
	if r, err := (pgdb.GetCustomerQuery{ID: 1}).Run(ctx, conn); err != nil || r.Half != nil {
		t.Fatalf("read a null %+v %v", r, err)
	}
}

// TestDeepArrays refuses an array of more dimensions than its type has, which Postgres lets any column
// hold and pgx would read as one list.
func TestDeepArrays(t *testing.T) {
	customers(t, func(t *testing.T, conn *pgx.Conn) {
		ctx := t.Context()
		if _, err := (pgdb.InsertCustomerQuery{ID: 1, Moods: []pgdb.Mood{pgdb.MoodSad}, Embedding: []float32{1, 2, 3}}).Run(ctx, conn); err != nil {
			t.Fatal(err)
		}
		for _, set := range []string{
			"moods = '{{sad,sad},{sad,sad}}'", "past = array[[home, home]]", "docs = array[['1', '2']]::jsonb[]", "stays = '{{1 day}}'", "emails = '{{a@b}}'", "home.visits = '{{1},{2}}'",
		} {
			tx, err := conn.Begin(ctx)
			if err != nil {
				t.Fatal(err)
			}
			if _, err := tx.Exec(ctx, "update customers set "+set); err != nil {
				t.Fatalf("%s: %v", set, err)
			}
			if r, err := (pgdb.GetCustomerQuery{ID: 1}).Run(ctx, tx); err == nil || !strings.Contains(err.Error(), "the array has 2 dimensions") {
				t.Errorf("%s: read %+v, error %v", set, r, err)
			}
			tx.Rollback(ctx)
		}
		// One that starts at another index is the same list.
		if _, err := conn.Exec(ctx, "update customers set moods = '[0:1]={sad,NULL}'"); err != nil {
			t.Fatal(err)
		}
		if r, err := (pgdb.GetCustomerQuery{ID: 1}).Run(ctx, conn); err != nil || len(r.Moods) != 2 || *r.Moods[0] != pgdb.MoodSad || r.Moods[1] != nil {
			t.Errorf("read %+v %v", r, err)
		}
	})
}

// TestSessionSettings writes a composite whose text a session's settings read another way.
func TestSessionSettings(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	if _, err := conn.Exec(ctx, "truncate customers; set intervalstyle = 'sql_standard'; set datestyle = 'SQL, DMY'; set timezone = 'Asia/Kolkata'"); err != nil {
		t.Fatal(err)
	}
	at := time.Date(2026, 2, 1, 23, 59, 59, 999999000, time.FixedZone("", -5*3600))
	stay := pgtype.Interval{Months: -1, Days: 2, Microseconds: 3 * 3600e6, Valid: true}
	if _, err := (pgdb.InsertCustomerQuery{ID: 1, Input: pgdb.InsertCustomerInput{Home: pgdb.Address{Stay: &stay, Seen: &at, Since: &at, Checked: &at}}, Moods: []pgdb.Mood{}, Embedding: []float32{1, 2, 3}}).Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	if _, err := conn.Exec(ctx, "reset intervalstyle; reset datestyle"); err != nil {
		t.Fatal(err)
	}
	r, err := pgdb.GetCustomerQuery{ID: 1}.Run(ctx, conn)
	if err != nil || *r.Home.Stay != stay || !r.Home.Seen.Equal(at) || r.Home.Since.Format(time.DateOnly) != "2026-02-01" || r.Home.Checked.Format(time.DateTime) != "2026-02-01 23:59:59" {
		t.Fatalf("read %+v %v", r.Home, err)
	}
}

// TestDocumentSettings reads a document under each setting that Postgres writes its values' text by: the same value,
// or an error that names the setting.
func TestDocumentSettings(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	var id int64
	if err := conn.QueryRow(ctx, "insert into users (email, name) values ('settings@x', 'S') returning id").Scan(&id); err != nil {
		t.Fatal(err)
	}
	defer conn.Exec(context.Background(), "delete from users where id = $1", id)
	for _, set := range []string{"bytea_output = 'hex'", "bytea_output = 'escape'", "intervalstyle = 'postgres'", "intervalstyle = 'postgres_verbose'", "intervalstyle = 'sql_standard'", "intervalstyle = 'iso_8601'", "datestyle = 'SQL, DMY'"} {
		if _, err := conn.Exec(ctx, "reset all; set "+set); err != nil {
			t.Fatal(err)
		}
		r, err := pgdb.JSONValuesQuery{Label: `{"admin":true}`, ID: id}.Run(ctx, conn)
		switch {
		case strings.HasPrefix(set, "intervalstyle") && !strings.HasSuffix(set, "'postgres'"):
			if err == nil || !strings.Contains(err.Error(), `key "iv": reylo: the interval "`) || !strings.Contains(err.Error(), "intervalstyle") {
				t.Errorf("with %s: %v %v", set, r, err)
			}
		case err != nil || string(r.Doc.B) != "\x00\xff\\a" || r.Doc.Iv != (pgtype.Interval{Days: 1, Microseconds: 2 * 3600e6, Valid: true}):
			t.Errorf("with %s: %v %v", set, r, err)
		}
	}
}
