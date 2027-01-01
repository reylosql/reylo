package sqlitecheck

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"math"
	"os"
	"path/filepath"
	"reflect"
	"strconv"
	"strings"
	"testing"
	"time"
	stduuid "uuid"

	"cloud.google.com/go/civil"
	"github.com/google/uuid"

	"github.com/reylosql/reylo/go/e2e/sqlitecodecs"
	"github.com/reylosql/reylo/go/e2e/sqlitedb"
)

// Run checks the generated SQLite package on a database/sql driver.
func Run(t *testing.T, driver string) {
	ctx := context.Background()
	path := filepath.Join(t.TempDir(), "db.sqlite")
	db, err := sql.Open(driver, path)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	schema, _ := os.ReadFile("../../internal/gen/testdata/sqlite/schema.sql")
	if _, err := db.ExecContext(ctx, string(schema)); err != nil {
		t.Fatal(err)
	}
	t.Run("checks", func(t *testing.T) { checks(t, ctx, db) })
	t.Run("date as text", func(t *testing.T) {
		if _, err := db.ExecContext(ctx, "insert into visits default values"); err != nil {
			t.Fatal(err)
		}
		if rows, err := (sqlitedb.VisitDaysQuery{}).Run(ctx, db); err != nil || len(rows) != 1 || rows[0].Day != nil {
			t.Fatalf("NULL day: %v %v", rows, err)
		}
		if rows, err := (sqlitedb.VisitTextQuery{}).Run(ctx, db); err != nil || len(rows) != 1 || rows[0].Day != nil {
			t.Fatalf("NULL bytes: %v %v", rows, err)
		}
		for _, day := range []string{"not-a-date", "2026-01-02", "2026-01-02T03:04:05Z", ""} {
			if _, err := db.ExecContext(ctx, "update visits set day = ?", day); err != nil {
				t.Fatal(err)
			}
			// Some drivers turn even an invalid date into a time.Time. The union drops
			// the declared type from the analysis, but the driver still sees it.
			var raw any
			if err := db.QueryRowContext(ctx, "select day from visits").Scan(&raw); err != nil {
				t.Fatal(err)
			}
			rows, err := (sqlitedb.VisitDaysQuery{}).Run(ctx, db)
			if _, converted := raw.(time.Time); converted {
				if err == nil || !strings.Contains(err.Error(), "visit_days.sql") || !strings.Contains(err.Error(), `"day"`) || !strings.Contains(err.Error(), "time.Time") {
					t.Fatalf("driver converted %q to %v: %v", day, raw, err)
				}
			} else if err != nil || len(rows) != 1 || rows[0].Day == nil || *rows[0].Day != day {
				t.Fatalf("stored %q: %v %v", day, rows, err)
			}
			// Even a cast to text can come back as a time.Time for RFC 3339 text.
			text, err := (sqlitedb.VisitTextQuery{}).Run(ctx, db)
			if err != nil || len(text) != 1 || text[0].Day == nil || string(text[0].Day) != day {
				t.Fatalf("cast %q: %v %v", day, text, err)
			}
		}
	})
	t.Run("checked dates", func(t *testing.T) { checkedDates(t, ctx, db) })
	t.Run("ordinary table", func(t *testing.T) { orders(t, ctx, db, driver) })
	t.Run("chosen types", func(t *testing.T) { codedOrders(t, ctx, db) })
	profiles, err := sqlitedb.InsertProfilesQuery{Profiles: []sqlitedb.InsertProfilesProfile{{X姓名: "Han", X: "dash"}}}.Run(ctx, db)
	if err != nil || len(profiles) != 1 {
		t.Fatalf("insert profiles: %v %v", profiles, err)
	}
	raw, err := json.Marshal(profiles[0])
	if err != nil {
		t.Fatal(err)
	}
	var got map[string]any
	want := map[string]any{"姓名": "Han", "-": "dash", "profile": map[string]any{"姓名": "Han", "-": "dash"}}
	if err := json.Unmarshal(raw, &got); err != nil || !reflect.DeepEqual(got, want) {
		t.Fatalf("profile keys: %s %v", raw, err)
	}
	bio := "hi"
	a, err := sqlitedb.InsertUserQuery{Email: "a@x", Name: "Ada", Bio: &bio, Role: "admin"}.Run(ctx, db)
	if err != nil || a.ID == 0 || a.CreatedAt == "" {
		t.Fatalf("insert: %v %v", a, err)
	}
	b, err := sqlitedb.InsertUserQuery{Email: "b@x", Name: "Bob", Role: "member"}.Run(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	score := 2.5
	if n, err := (sqlitedb.SetScoreQuery{Score: &score, ID: a.ID}).Run(ctx, db); err != nil || n != 1 {
		t.Fatalf("set score: %d %v", n, err)
	}
	// SQLite would store a NaN as NULL.
	none := math.NaN()
	if n, err := (sqlitedb.SetScoreQuery{Score: &none, ID: a.ID}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "set_score.sql: parameter :score: SQLite holds no NaN") {
		t.Fatalf("a NaN: %d %v", n, err)
	}
	if _, err := db.ExecContext(ctx, `update users set avatar = x'00ff', prefs = '{"k":1}' where id = ?`, a.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := db.ExecContext(ctx, `insert into posts (user_id, title, body) values (?, 'P1', 'b')`, a.ID); err != nil {
		t.Fatal(err)
	}
	// A parameter written twice binds its one value at each use.
	if rows, err := (sqlitedb.UserActivityQuery{UserID: a.ID, Pattern: "P%"}).Run(ctx, db); err != nil || len(rows) != 2 || rows[0].Title != "P1" || rows[1].Title != "Ada" {
		t.Fatalf("activity %v %v", rows, err)
	}
	ga, err := sqlitedb.GetUserQuery{ID: a.ID}.Run(ctx, db)
	if err != nil || ga == nil || *ga.Bio != "hi" || *ga.Score != 2.5 || string(ga.Avatar) != "\x00\xff" || *ga.Prefs != `{"k":1}` || ga.Active != 1 {
		j, _ := json.Marshal(ga)
		t.Fatalf("a: %s %v", j, err)
	}
	gb, err := sqlitedb.GetUserQuery{ID: b.ID}.Run(ctx, db)
	if err != nil || gb.Bio != nil || gb.Score != nil || gb.Avatar != nil || gb.Prefs != nil {
		j, _ := json.Marshal(gb)
		t.Fatalf("b: %s %v", j, err)
	}
	// An empty BLOB is a value, not the NULL the same column just held.
	if _, err := db.ExecContext(ctx, "update users set avatar = x'' where id = ?", b.ID); err != nil {
		t.Fatal(err)
	}
	gb, err = sqlitedb.GetUserQuery{ID: b.ID}.Run(ctx, db)
	if err != nil || gb == nil || gb.Avatar == nil || len(gb.Avatar) != 0 {
		t.Fatalf("empty avatar: %#v %v", gb, err)
	}
	list, err := sqlitedb.ListUsersQuery{}.Run(ctx, db)
	if err != nil || len(list) != 2 {
		t.Fatalf("list %v %v", list, err)
	}
	// A parameter compared with a column of its name takes the column's type, so a value read goes
	// back in.
	admins, err := sqlitedb.UsersByRoleQuery{Role: sqlitedb.UsersByRoleRoleAdmin}.Run(ctx, db)
	if err != nil || len(admins) != 1 {
		t.Fatalf("admins %v %v", admins, err)
	}
	if again, err := (sqlitedb.UsersByRoleQuery{Role: admins[0].Role}).Run(ctx, db); err != nil || len(again) != 1 {
		t.Fatalf("users by a role read %v %v", again, err)
	}
	c, err := sqlitedb.CountUsersQuery{}.Run(ctx, db)
	if err != nil || c.N != 2 {
		t.Fatalf("count %v %v", c, err)
	}
	p, err := sqlitedb.UserWithPostsQuery{ID: a.ID}.Run(ctx, db)
	// An older SQLite gives a subquery's JSON as JSON, and a newer one as text.
	if err != nil || p.Profile.Name != "Ada" || string(p.Profile.Posts) != `"[{\"id\":1,\"title\":\"P1\"}]"` && string(p.Profile.Posts) != `[{"id":1,"title":"P1"}]` {
		j, _ := json.Marshal(p)
		t.Fatalf("profile %s %v", j, err)
	}
	// A rows parameter binds as the JSON SQLite's json_each reads.
	bulkBio, bulkAvatar, admin := "bulk", []byte{0, 0xff, 0xaa}, sqlitedb.InsertUsersRowsRoleAdmin
	bulk, err := sqlitedb.InsertUsersRowsQuery{Users: []sqlitedb.InsertUsersRowsUser{{Email: "c@x", Name: "Cy", Bio: &bulkBio, Role: &admin, Avatar: bulkAvatar}, {Email: "d@x", Name: "Di"}}}.Run(ctx, db)
	if err != nil || len(bulk) != 2 || bulk[0].Role != admin || bulk[1].Role != sqlitedb.InsertUsersRowsRoleMember {
		t.Fatalf("insert rows: %v %v", bulk, err)
	}
	for email, want := range map[string][]byte{"c@x": bulkAvatar, "d@x": nil} {
		var avatar []byte
		if err := db.QueryRowContext(ctx, "select avatar from users where email = ?", email).Scan(&avatar); err != nil || !bytes.Equal(avatar, want) || (avatar == nil) != (want == nil) {
			t.Fatalf("%s's avatar was written as %x %v, want %x", email, avatar, err, want)
		}
	}
	// A ? member left out takes its column's default, which an empty one isn't.
	empty, half := []byte(nil), 0.5
	if n, err := (sqlitedb.InsertFilesQuery{Files: []sqlitedb.InsertFilesFile{{ID: 1}, {ID: 2, Body: &empty, Size: &half}}}).Run(ctx, db); err != nil || n != 2 {
		t.Fatalf("insert files: %d %v", n, err)
	}
	var files string
	if err := db.QueryRowContext(ctx, "select group_concat(quote(body) || ' ' || size, ', ' order by id) from files").Scan(&files); err != nil || files != "X'00' 1.5, X'' 0.5" {
		t.Fatalf("files %s %v", files, err)
	}
	nan := math.NaN()
	if _, err := (sqlitedb.InsertFilesQuery{Files: []sqlitedb.InsertFilesFile{{ID: 3, Size: &nan}}}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "insert_files.sql: parameter :files: row 1: member size: SQLite holds no NaN") {
		t.Fatalf("a NaN was written, %v", err)
	}
	if _, err := (sqlitedb.InsertUserQuery{Email: "a@x", Name: "dup", Role: "admin"}).Run(ctx, db); err == nil {
		t.Fatal("a duplicate email inserted")
	}
	t.Run("select all", func(t *testing.T) { selectAll(t, ctx, db) })
	t.Run("numbers", func(t *testing.T) { numbers(t, ctx, db) })
}

// orders checks a table that isn't STRICT, whose columns are read as the types they are declared.
func orders(t *testing.T, ctx context.Context, db *sql.DB, driver string) {
	quantity, gift, price, shipped, updated := int64(1)<<53+1, true, 12.5, "2026-01-02 03:04:05", "2026-01-02T03:04:05+02:00"
	id := uuid.New()
	full := sqlitedb.InsertOrderQuery{UserID: 1 << 60, Code: "A1", Quantity: &quantity, Total: 9.75, Paid: true, Gift: &gift, Label: []byte{0, 255}, Ref: id.String(), PlacedOn: "2026-01-02", ShippedAt: &shipped, UpdatedAt: &updated, Price: &price}
	a, err := full.Run(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	b, err := sqlitedb.InsertOrderQuery{Code: "B", Ref: id.String(), PlacedOn: "2026-12-29"}.Run(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	r, err := sqlitedb.GetOrderQuery{ID: a.ID}.Run(ctx, db)
	at := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	if err != nil || r.UserID != 1<<60 || r.Code != "A1" || *r.Quantity != quantity || r.Total != 9.75 || !r.Paid || !*r.Gift || string(r.Label) != "\x00\xff" || r.Ref != id || !r.PlacedOn.Equal(at.Truncate(24*time.Hour)) || !r.ShippedAt.Equal(at) || !r.UpdatedAt.Equal(at.Add(-2*time.Hour)) || *r.Price != 12.5 {
		t.Fatalf("order %+v %v", r, err)
	}
	if r, err := (sqlitedb.GetOrderQuery{ID: b.ID}).Run(ctx, db); err != nil || r.Quantity != nil || r.Paid || r.Gift != nil || r.Label != nil || r.ShippedAt != nil || r.UpdatedAt != nil || r.Price != nil {
		t.Fatalf("nulls %+v %v", r, err)
	}
	// An aggregate has no declared type, so the driver gives its text.
	if rows, err := (sqlitedb.PaidOrdersQuery{Paid: true, Code: "A1", Since: "2026-01-01"}).Run(ctx, db); err != nil || len(rows) != 1 || !rows[0].Latest.Equal(at.Truncate(24*time.Hour)) {
		t.Fatalf("paid orders %v %v", rows, err)
	}
	// A UUID may be stored as its bytes or in braces, and a real may be infinite.
	for _, ref := range []any{id[:], "{" + id.String() + "}"} {
		if _, err := db.ExecContext(ctx, "update orders set ref = ?, gift = 1, total = 9e999 where id = ?", ref, a.ID); err != nil {
			t.Fatal(err)
		}
		// An infinity is a number past float64's range in a document, both ways, and JSON has no NaN.
		for _, total := range []float64{-0.5, math.Inf(-1)} {
			if r, err := (sqlitedb.OrderTotalQuery{ID: a.ID, P: sqlitedb.OrderTotalP{Total: sqlitedb.JSONFloat(total)}}).Run(ctx, db); err != nil || !math.IsInf(float64(r.Doc.Total), 1) || *r.Back != total {
				t.Errorf("%v: %+v %v", total, r, err)
			}
		}
		if _, err := (sqlitedb.OrderTotalQuery{ID: a.ID, P: sqlitedb.OrderTotalP{Total: sqlitedb.JSONFloat(math.NaN())}}).Run(ctx, db); err == nil {
			t.Error("a NaN was sent as JSON")
		}
		if r, err := (sqlitedb.GetOrderQuery{ID: a.ID}).Run(ctx, db); err != nil || r.Ref != id || !*r.Gift || !math.IsInf(r.Total, 1) {
			t.Fatalf("ref %v: %+v %v", ref, r, err)
		}
	}
	// A value of another kind is an error that names the column.
	flags := []string{"paid = 5", "paid = -1"}
	if driver == "sqlite3" {
		// mattn/go-sqlite3 gives any number as a truth value.
		flags = nil
	}
	for _, set := range append(flags,
		"quantity = 'many'", "quantity = 1.5", "quantity = x'3432'", "total = 'free'", "total = '0x1p+4'", "total = 'NaN'", "total = x'31'", "paid = 'perhaps'", "label = 'text'",
		"ref = 'no-uuid'", "ref = 7", "ref = 'x"+id.String()+"y'", "placed_on = 'someday'", "placed_on = ''", "shipped_at = 'later'", "updated_at = 1767323045", "updated_at = '2026-01-02 m=later'",
	) {
		if _, err := db.ExecContext(ctx, "update orders set quantity = 1, total = 1, paid = 1, label = x'00', ref = ?, placed_on = '2026-01-02', shipped_at = null, updated_at = null where id = ?", id.String(), a.ID); err != nil {
			t.Fatal(err)
		}
		if _, err := db.ExecContext(ctx, "update orders set "+set+" where id = ?", a.ID); err != nil {
			t.Fatal(err)
		}
		column, _, _ := strings.Cut(set, " ")
		if r, err := (sqlitedb.GetOrderQuery{ID: a.ID}).Run(ctx, db); err == nil || !strings.HasPrefix(err.Error(), "get_order.sql: ") || !strings.Contains(err.Error(), `"`+column+`"`) {
			t.Errorf("%s: read %+v, error %v", set, r, err)
		}
	}
	// A time.Time the driver wrote its own way reads back, through an aggregate too, which has no
	// declared type for the driver to go by.
	for _, zone := range []*time.Location{time.UTC, time.FixedZone("", 2*3600), time.FixedZone("CET", 3600)} {
		at := at.In(zone)
		if _, err := db.ExecContext(ctx, "update orders set placed_on = ?, shipped_at = ?, updated_at = ? where id = ?", at, at, at, a.ID); err != nil {
			t.Fatal(err)
		}
		if r, err := (sqlitedb.GetOrderQuery{ID: a.ID}).Run(ctx, db); err != nil || !r.PlacedOn.Equal(at) || !r.ShippedAt.Equal(at) || !r.UpdatedAt.Equal(at) {
			t.Fatalf("a time the driver wrote, %v: %+v %v", at, r, err)
		}
		if rows, err := (sqlitedb.PaidOrdersQuery{Paid: true, Code: "A1", Since: "2026-01-01"}).Run(ctx, db); err != nil || len(rows) != 1 || !rows[0].Latest.Equal(at) {
			t.Fatalf("the latest of the times the driver wrote, %v: %v %v", at, rows, err)
		}
	}
}

// checkedDates checks columns a CHECK keeps to one kind of value: a date in text and a UUID in bytes are
// what they are declared still.
func checkedDates(t *testing.T, ctx context.Context, db *sql.DB) {
	token := uuid.New()
	if _, err := db.ExecContext(ctx, "delete from visits"); err != nil {
		t.Fatal(err)
	}
	if _, err := db.ExecContext(ctx, "insert into visits (day, token) values ('2026-01-02', ?), ('2026-12-29', null)", token[:]); err != nil {
		t.Fatal(err)
	}
	rows, err := sqlitedb.VisitDatesQuery{}.Run(ctx, db)
	if err != nil || len(rows) != 2 || !rows[0].Day.Equal(time.Date(2026, 1, 2, 0, 0, 0, 0, time.UTC)) || *rows[0].Token != token || rows[1].Token != nil || !rows[0].Latest.Equal(time.Date(2026, 12, 29, 0, 0, 0, 0, time.UTC)) {
		t.Fatalf("visits %+v %v", rows, err)
	}
	if _, err := db.ExecContext(ctx, "update visits set day = 'someday'"); err != nil {
		t.Fatal(err)
	}
	if rows, err := (sqlitedb.VisitDatesQuery{}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "visit_dates.sql: ") {
		t.Errorf("a day that is none: %+v %v", rows, err)
	}
}

// selectAll reads a select * on a table whose columns stand in another order than the one its code was
// generated on, with one added.
func selectAll(t *testing.T, ctx context.Context, db *sql.DB) {
	conn, err := db.Conn(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	var id int64
	var email, name string
	if err := conn.QueryRowContext(ctx, "select id, email, name from users limit 1").Scan(&id, &email, &name); err != nil {
		t.Fatal(err)
	}
	if _, err := conn.ExecContext(ctx, "create temp table users as select 1 as added, name, bio, role, score, active, avatar, created_at, prefs, email, id from main.users"); err != nil {
		t.Fatal(err)
	}
	defer conn.ExecContext(ctx, "drop table temp.users")
	r, err := (sqlitedb.GetUserQuery{ID: id}).Run(ctx, conn)
	if err != nil || r.ID != id || r.Email != email || r.Name != name {
		t.Fatalf("read %+v %v, want %d %s %s", r, err, id, email, name)
	}
	// Its table with no key has a row more than the statement can return.
	if _, err := conn.ExecContext(ctx, "insert into temp.users select * from temp.users"); err != nil {
		t.Fatal(err)
	}
	if r, err := (sqlitedb.GetUserQuery{ID: id}).Run(ctx, conn); !errors.Is(err, sqlitedb.ErrTooManyRows) {
		t.Fatalf("two rows read as %+v %v", r, err)
	}
	canceled, cancel := context.WithCancel(ctx)
	cancel()
	if _, err := (sqlitedb.CountUsersQuery{}).Run(canceled, conn); err == nil {
		t.Fatal("ran on a canceled context")
	}
}

// numbers gives a cast and a row's member to numeric what they take, an integer or a float exactly, and what SQLite
// would read as the number it begins with, which is refused by name.
func numbers(t *testing.T, ctx context.Context, db *sql.DB) {
	for given, want := range map[json.Number]string{"9223372036854775807": "integer 9223372036854775807", "-3": "integer -3", "1.0": "real 1.0", "1.5": "real 1.5", "0.1": "real 0.1", "-1.20e2": "real -120.0", "1e300": "real 1e+300", "9e999": "real 9e999", "-9.0e+999": "real -9e999", "638.46659378257107": "real 638.4665937825711", "-502010097070004992.000": "real -5.02010097070005e+17", "0.000": "real 0.0"} {
		r, err := sqlitedb.CastNumberQuery{N: given}.Run(ctx, db)
		if err != nil || r.Maybe != nil || r.Kind+" "+r.N.String() != want {
			t.Errorf("%s: %+v %v", given, r, err)
		}
		rows, err := sqlitedb.InsertPricesQuery{Prices: []sqlitedb.InsertPricesPrice{{ID: 1, Price: &given}, {ID: 2}}}.Run(ctx, db)
		if err != nil || len(rows) != 2 || rows[0].Price == nil || rows[1].Price != nil {
			t.Errorf("%s in a row: %+v %v", given, rows, err)
			continue
		}
		// The column's affinity makes a float with no fraction an integer.
		stored, _ := strconv.ParseFloat(rows[0].Price.String(), 64)
		if sent, _ := strconv.ParseFloat(given.String(), 64); stored != sent {
			t.Errorf("%s is stored as %s", given, *rows[0].Price)
		}
	}
	for given, want := range map[json.Number]string{"abc": "is no number", "10:05:20": "is no number", "": "is no number", " 1": "is no number", "0x10": "is no number", "9223372036854775808": "is past SQLite's integers", "12345678901234567890.123": "has more digits than SQLite's floats", "1e400": "has more digits than SQLite's floats", "1e-999999999999": "has more digits", "9007199254740993.0": "has more digits"} {
		if _, err := (sqlitedb.CastNumberQuery{N: given}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "cast_number.sql: parameter :n: ") || !strings.Contains(err.Error(), want) {
			t.Errorf("%q: %v", given, err)
		}
		if _, err := (sqlitedb.InsertPricesQuery{Prices: []sqlitedb.InsertPricesPrice{{ID: 1, Price: &given}}}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "parameter :prices: row 1: member price: ") || !strings.Contains(err.Error(), want) {
			t.Errorf("%q in a row: %v", given, err)
		}
	}
}

// codedOrders reads the same table as the Go types codecs.yaml names.
func codedOrders(t *testing.T, ctx context.Context, db *sql.DB) {
	id, shipped := stduuid.New(), "2026-01-02 03:04:05.5"
	o, err := sqlitecodecs.InsertOrderQuery{Code: "C", Ref: id.String(), PlacedOn: "2026-01-02", ShippedAt: &shipped}.Run(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	date := civil.Date{Year: 2026, Month: 1, Day: 2}
	r, err := sqlitecodecs.GetOrderQuery{ID: o.ID}.Run(ctx, db)
	if err != nil || r.Ref != id || r.PlacedOn != date || *r.ShippedAt != (civil.DateTime{Date: date, Time: civil.Time{Hour: 3, Minute: 4, Second: 5, Nanosecond: 5e8}}) || r.UpdatedAt != nil {
		t.Fatalf("order %+v %v", r, err)
	}
	if rows, err := (sqlitecodecs.PaidOrdersQuery{Code: "C", Since: date.String()}).Run(ctx, db); err != nil || len(rows) != 1 || rows[0].Latest != date {
		t.Fatalf("paid orders %v %v", rows, err)
	}
	// Neither type holds an offset, which the driver may have moved the time to: midnight at one is its date.
	for _, c := range []struct{ placed, shipped, wrong string }{
		{"2026-01-02 00:00:00+05:00", "2026-01-02 03:04:05Z", ""}, {"2026-01-02 19:00:00-05:00", "2026-01-02 03:04:05", `"placed_on"`}, {"2026-01-02", "2026-01-02 03:04:05+05:00", `"shipped_at"`},
	} {
		if _, err := db.ExecContext(ctx, "update orders set placed_on = ?, shipped_at = ? where id = ?", c.placed, c.shipped, o.ID); err != nil {
			t.Fatal(err)
		}
		r, err := (sqlitecodecs.GetOrderQuery{ID: o.ID}).Run(ctx, db)
		if c.wrong == "" && (err != nil || r.PlacedOn != date || r.ShippedAt.Time != (civil.Time{Hour: 3, Minute: 4, Second: 5})) || c.wrong != "" && (err == nil || !strings.Contains(err.Error(), c.wrong) || !strings.Contains(err.Error(), "at an offset from UTC")) {
			t.Errorf("%+v: %+v %v", c, r, err)
		}
	}
	if _, err := db.ExecContext(ctx, "update orders set placed_on = 'someday' where id = ?", o.ID); err != nil {
		t.Fatal(err)
	}
	if r, err := (sqlitecodecs.GetOrderQuery{ID: o.ID}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), `"placed_on"`) {
		t.Errorf("a date that is none: %+v %v", r, err)
	}
}
