package mysqlcheck

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"strings"
	"testing"
	"time"

	"cloud.google.com/go/civil"
	driver "github.com/go-sql-driver/mysql"
	"github.com/shopspring/decimal"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqlcodecs"
	"github.com/reylosql/reylo/go/e2e/mysqldb"
)

func mysqlRun(t *testing.T, dsn string) {
	ctx := context.Background()
	db, err := sql.Open("mysql", dsn)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	for _, s := range []string{"set foreign_key_checks=0", "truncate posts", "truncate users", "truncate events", "set foreign_key_checks=1"} {
		if _, err := db.ExecContext(ctx, s); err != nil {
			t.Fatal(err)
		}
	}
	bio := "hello"
	n, err := mysqldb.InsertUserQuery{Email: "a@x", Name: "Ada", Bio: &bio, Role: mysqldb.InsertUserRoleAdmin, Balance: "12.50"}.Run(ctx, db)
	if err != nil || n != 1 {
		t.Fatalf("insert: %v %d", err, n)
	}
	if _, err := (mysqldb.InsertUserQuery{Email: "b@x", Name: "Bob", Role: mysqldb.InsertUserRoleMember, Balance: "-0.01"}).Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	// Edge values the statements read back.
	if _, err := db.ExecContext(ctx, `update users set tags='a,c', score=1.5, ratio=0.25, avatar=x'00ff', born='0000-01-01', created_at='2026-12-09 06:05:12.123456', seen_at='2030-01-01 00:00:00.5', wake='-838:59:59.000000', prefs='{"k":[1,null]}', joined=2155, tiny=-128, small=65535, medium=-8388608, big_un=18446744073709551615 where email='a@x'`); err != nil {
		t.Fatal(err)
	}
	if _, err := db.ExecContext(ctx, `update users set tags='' where email='b@x'`); err != nil {
		t.Fatal(err)
	}
	if _, err := db.ExecContext(ctx, `insert into posts (user_id, title, body) select id, 'P1', 'b' from users where email='a@x'`); err != nil {
		t.Fatal(err)
	}
	list, err := mysqldb.ListUsersQuery{}.Run(ctx, db)
	if err != nil || len(list) != 2 {
		t.Fatalf("list: %v %v", err, list)
	}
	// A parameter written twice binds its one value at each use.
	if rows, err := (mysqldb.UserActivityQuery{UserID: list[0].ID, Pattern: "P%"}).Run(ctx, db); err != nil || len(rows) != 2 || rows[0].Title != "P1" || rows[1].Title != "Ada" {
		t.Fatalf("activity %v %v", rows, err)
	}
	a, err := mysqldb.GetUserQuery{ID: list[0].ID}.Run(ctx, db)
	if err != nil || a == nil {
		t.Fatalf("get a: %v", err)
	}
	if a.Bio == nil || *a.Bio != "hello" || a.Role != mysqldb.GetUserRoleAdmin || len(a.Tags) != 2 || a.Tags[1] != mysqldb.GetUserTagC || a.Balance != "12.50" || *a.Score != 1.5 || *a.Ratio != 0.25 || string(a.Avatar) != "\x00\xff" || a.Born.Year() != 0 || a.CreatedAt.Nanosecond() != 123456000 || a.SeenAt.Year() != 2030 || *a.Wake != -(838*time.Hour+59*time.Minute+59*time.Second) || string(a.Prefs) != `{"k": [1, null]}` || *a.Joined != 2155 || *a.Tiny != -128 || *a.Small != 65535 || *a.Medium != -8388608 || *a.BigUn != 18446744073709551615 {
		b, _ := json.Marshal(a)
		t.Fatalf("a read back as %s", b)
	}
	b, err := mysqldb.GetUserQuery{ID: list[1].ID}.Run(ctx, db)
	if err != nil || b == nil || b.Bio != nil || b.Tags == nil || len(b.Tags) != 0 || b.Score != nil || b.Born != nil || b.SeenAt != nil || b.Wake != nil || b.Prefs != nil || b.BigUn != nil || b.Avatar != nil {
		j, _ := json.Marshal(b)
		t.Fatalf("b read back as %s (%v)", j, err)
	}
	none, err := mysqldb.GetUserQuery{ID: 999}.Run(ctx, db)
	if err != nil || none != nil {
		t.Fatalf("none: %v %v", none, err)
	}
	c, err := mysqldb.CountUsersQuery{}.Run(ctx, db)
	if err != nil || c.N != 2 {
		t.Fatalf("count: %v %v", c, err)
	}
	p, err := mysqldb.UserWithPostsQuery{ID: list[0].ID}.Run(ctx, db)
	if err != nil || p.Profile.Name != "Ada" || len(p.Profile.Posts) != 1 || p.Profile.Posts[0].Title != "P1" {
		j, _ := json.Marshal(p)
		t.Fatalf("profile: %s %v", j, err)
	}
	p2, err := mysqldb.UserWithPostsQuery{ID: list[1].ID}.Run(ctx, db)
	if err != nil || p2.Profile.Posts != nil {
		j, _ := json.Marshal(p2)
		t.Fatalf("profile b: %s %v", j, err)
	}
	// Inside a document, each value has its column's type, though MySQL before 9.5 writes a TIME's hours
	// modulo 32 there (-838:59:59 is "-06:59:59.000000").
	j, err := mysqldb.JSONValuesQuery{ID: list[0].ID}.Run(ctx, db)
	if err != nil || j.Doc.Balance != "12.50" || len(j.Doc.Tags) != 2 || j.Doc.Tags[1] != mysqldb.JSONValuesTagC || !bytes.Equal(j.Doc.Avatar, []byte{0, 255}) || *j.Doc.Score != 1.5 || j.Doc.Wake == nil || !j.Doc.Created.Equal(a.CreatedAt) {
		b, _ := json.Marshal(j)
		t.Fatalf("json values %s %v", b, err)
	}
	// An object whose CHECK admits keys it doesn't name keeps them beside its fields, KIND apart from
	// kind, and a value read and written back is the same document: a parameter has its column's type.
	var doc mysqldb.InsertEventPayload
	if err := json.Unmarshal([]byte(`{"kind": "key", "KIND": "other", "x": 7, "v": 1.0, "note": null, "at": {"y": [1, null]}, "labels": {"env": "prod", "team": "a"}}`), &doc); err != nil {
		t.Fatal(err)
	}
	for id := uint64(1); id <= 2; id++ {
		if n, err := (mysqldb.InsertEventQuery{Payload: doc}).Run(ctx, db); err != nil || n != 1 {
			t.Fatalf("insert event: %d %v", n, err)
		}
		e, err := mysqldb.EventPayloadQuery{ID: id}.Run(ctx, db)
		if err != nil || e == nil {
			t.Fatalf("event %d: %v", id, err)
		}
		if o := e.Payload.AdditionalProperties; e.Payload.Kind != mysqldb.EventPayloadKindKey || *e.Payload.X != 7 || *e.Payload.V != 1 || !e.Payload.Note.Null || e.Payload.Memo != (mysqldb.JSONOptional[string]{}) || len(o) != 2 || string(o["KIND"]) != `"other"` || e.Payload.Labels.Env != "prod" || len(e.Payload.Labels.AdditionalProperties) != 1 || e.Payload.Labels.AdditionalProperties["team"] != "a" {
			t.Fatalf("event %d read as %+v", id, e.Payload)
		}
		doc = e.Payload
	}
	// And as a row's member, which has the column's own type.
	if e, err := (mysqldb.EventPayloadQuery{ID: 1}).Run(ctx, db); err != nil {
		t.Fatal(err)
	} else if n, err := (mysqldb.InsertEventsQuery{Events: []mysqldb.InsertEventsEvent{{Payload: e.Payload}}}).Run(ctx, db); err != nil || n != 1 {
		t.Fatalf("insert events: %d %v", n, err)
	}
	// The column's CHECK types a member that writes no schema of its own.
	if n, err := (mysqldb.InsertEventsCheckedQuery{Events: []mysqldb.InsertEventsCheckedEvent{{Payload: doc}}}).Run(ctx, db); err != nil || n != 1 {
		t.Fatalf("insert events by the column's schema: %d %v", n, err)
	}
	// A key with a field of its own is given there or nowhere, whether or not the field is set.
	twice := mysqldb.InsertEventsEvent{}
	twice.Payload.Kind, twice.Payload.AdditionalProperties = mysqldb.EventPayloadKindKey, map[string]json.RawMessage{"x": json.RawMessage(`"seven"`)}
	if _, err := (mysqldb.InsertEventsQuery{Events: []mysqldb.InsertEventsEvent{twice}}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), `AdditionalProperties holds the key "x", which has a field of its own`) {
		t.Fatalf("a key given beside its field: %v", err)
	}
	var same bool
	if err := db.QueryRowContext(ctx, "select a.payload = b.payload and a.payload = c.payload and a.payload = d.payload from events a, events b, events c, events d where a.id = 1 and b.id = 2 and c.id = 3 and d.id = 4").Scan(&same); err != nil || !same {
		t.Fatalf("written back as %+v (%v)", doc, err)
	}
	// A date given in a zone east of UTC is its own day, not UTC's.
	if _, err := db.ExecContext(ctx, `update users set born = '1990-05-01' where email = 'b@x'`); err != nil {
		t.Fatal(err)
	}
	born, err := mysqldb.UsersBornQuery{Born: time.Date(1990, 5, 1, 0, 0, 0, 0, time.FixedZone("", 3600))}.Run(ctx, db)
	if err != nil || len(born) != 1 || born[0].ID != list[1].ID {
		t.Fatalf("born %v %v", born, err)
	}
	// A rows parameter binds as the JSON MySQL's JSON_TABLE reads.
	bulkBio, bulkAvatar := "bulk", []byte{0, 0xff, 0xaa}
	if n, err := (mysqldb.InsertUsersRowsQuery{Users: []mysqldb.InsertUsersRowsUser{{Email: "c@x", Name: "Cy", Bio: &bulkBio, Avatar: bulkAvatar, Role: "admin"}, {Email: "d@x", Name: "Di", Role: "member"}}}).Run(ctx, db); err != nil || n != 2 {
		t.Fatalf("insert rows: %d %v", n, err)
	}
	for email, want := range map[string][]byte{"c@x": bulkAvatar, "d@x": nil} {
		var avatar []byte
		if err := db.QueryRowContext(ctx, "select avatar from users where email = ?", email).Scan(&avatar); err != nil || !bytes.Equal(avatar, want) || (avatar == nil) != (want == nil) {
			t.Fatalf("%s's avatar was written as %x %v, want %x", email, avatar, err, want)
		}
	}
	// An upsert stores the bytes of the row it was given over the ones there.
	other := []byte{0xff, 0, 0x10}
	if _, err := (mysqldb.UpsertUsersRowsQuery{Users: []mysqldb.UpsertUsersRowsUser{{Email: "c@x", Name: "Cy", Avatar: other}, {Email: "d@x", Name: "Di", Avatar: bulkAvatar}}}).Run(ctx, db); err != nil {
		t.Fatalf("upsert rows: %v", err)
	}
	for email, want := range map[string][]byte{"c@x": other, "d@x": bulkAvatar} {
		var avatar []byte
		if err := db.QueryRowContext(ctx, "select avatar from users where email = ?", email).Scan(&avatar); err != nil || !bytes.Equal(avatar, want) {
			t.Fatalf("%s's avatar was updated to %x %v, want %x", email, avatar, err, want)
		}
	}
	// A SET member takes a slice of its labels, as a column gives them, and refuses one it doesn't have.
	type tags = []mysqldb.InsertUsersRowsTag
	for i, c := range []struct {
		tags tags
		want any
	}{{tags{"c", mysqldb.InsertUsersRowsTagA}, "a,c"}, {tags{}, ""}, {nil, nil}, {tags{"a", "z"}, "z"}, {tags{"1"}, "1"}, {tags{"a,b"}, "a,b"}} {
		email := fmt.Sprintf("tags%d@x", i)
		n, err := mysqldb.InsertUsersRowsQuery{Users: []mysqldb.InsertUsersRowsUser{{Email: email, Name: "T", Tags: c.tags, Role: "member"}}}.Run(ctx, db)
		if i > 2 {
			if err == nil || !strings.Contains(err.Error(), fmt.Sprintf("%q", c.want)) {
				t.Errorf("tags %q: %d %v", c.tags, n, err)
			}
			continue
		}
		var stored any
		if err := errors.Join(err, db.QueryRowContext(ctx, "select cast(tags as char) from users where email = ?", email).Scan(&stored)); err != nil {
			t.Fatal(err)
		}
		if b, ok := stored.([]byte); ok {
			stored = string(b)
		}
		if stored != c.want {
			t.Errorf("tags %d were stored as %v, want %v", i, stored, c.want)
		}
		if _, err := db.ExecContext(ctx, "delete from users where email = ?", email); err != nil {
			t.Fatal(err)
		}
	}
	// And so does an ENUM's, which MySQL would read a number for as the label at its place.
	for _, role := range []mysqldb.InsertUsersRowsRole{"1", "", "owner"} {
		if n, err := (mysqldb.InsertUsersRowsQuery{Users: []mysqldb.InsertUsersRowsUser{{Email: "r@x", Name: "R", Role: role}}}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), fmt.Sprintf("member role: the ENUM has no label %q", role)) {
			t.Errorf("%d users inserted as %q, %v", n, role, err)
		}
		if n, err := (mysqldb.InsertUserQuery{Email: "r@x", Name: "R", Role: mysqldb.InsertUserRole(role)}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "the ENUM has no label") {
			t.Errorf("%d users inserted as %q, %v", n, role, err)
		}
	}
	if _, err := (mysqldb.InsertUsersRowsQuery{Users: []mysqldb.InsertUsersRowsUser{{Email: "r@x", Name: "a\xffb", Role: "admin"}}}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "member name: text that isn't valid UTF-8") {
		t.Errorf("text that isn't UTF-8 was written, %v", err)
	}
	if n, err := (mysqldb.InsertUsersRowsQuery{}).Run(ctx, db); err != nil || n != 0 {
		t.Fatalf("insert no rows: %d %v", n, err)
	}
	if _, err := db.ExecContext(ctx, "delete from users where email in ('c@x', 'd@x')"); err != nil {
		t.Fatal(err)
	}
	var seen int
	for r, err := range (mysqldb.UsersByRoleQuery{Role: mysqldb.UsersByRoleRoleAdmin, Since: time.Date(2000, 1, 1, 0, 0, 0, 0, time.UTC)}).All(ctx, db) {
		if err != nil {
			t.Fatal(err)
		}
		seen++
		if len(r.Tags) != 2 {
			t.Fatalf("tags %v", r.Tags)
		}
	}
	if seen != 1 {
		t.Fatalf("by role: %d rows", seen)
	}
}

// The driver gives a DATETIME as text unless the DSN sets parseTime: both work.
func TestMySQL(t *testing.T) { mysqlRun(t, dsn.MySQL(os.Getenv("MYSQL_URL"), "")) }
func TestMySQLParseTime(t *testing.T) {
	mysqlRun(t, dsn.MySQL(os.Getenv("MYSQL_URL"), "parseTime=true"))
}

// Writing the parameters into the statement's text, as a program behind a proxy that prepares nothing does.
func TestMySQLInterpolated(t *testing.T) {
	mysqlRun(t, dsn.MySQL(os.Getenv("MYSQL_URL"), "interpolateParams=true"))
}

// TestErrors is the errors a program tells apart: a row more than a statement can return, the database's own, and
// a context's.
func TestErrors(t *testing.T) {
	ctx := t.Context()
	db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), ""))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	conn, err := db.Conn(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if _, err := (mysqldb.InsertUserQuery{Email: "e@x", Name: "E", Role: mysqldb.InsertUserRoleAdmin, Balance: "1"}).Run(ctx, conn); err != nil {
		t.Fatal(err)
	}
	defer db.Exec("delete from users where email = 'e@x'")
	list, err := mysqldb.ListUsersQuery{}.Run(ctx, conn)
	if err != nil || len(list) == 0 {
		t.Fatal(list, err)
	}
	_, err = mysqldb.InsertUserQuery{Email: "e@x", Name: "E", Role: mysqldb.InsertUserRoleAdmin, Balance: "1"}.Run(ctx, conn)
	if own := (*driver.MySQLError)(nil); !errors.As(err, &own) || own.Number != 1062 {
		t.Errorf("an email twice: %v", err)
	}
	// A TINYINT(1) holds any number of its width, and only 1 and 0 are truth values.
	if _, err := conn.ExecContext(ctx, "update users set active = 5 where id = ?", list[0].ID); err != nil {
		t.Fatal(err)
	}
	if r, err := (mysqldb.GetUserQuery{ID: list[0].ID}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), `"active"`) {
		t.Errorf("an active of 5 read as %+v %v", r, err)
	}
	if _, err := conn.ExecContext(ctx, "update users set active = 1 where id = ?", list[0].ID); err != nil {
		t.Fatal(err)
	}
	// A temporary table hides the one of its name, and has no key.
	if _, err := conn.ExecContext(ctx, "create temporary table users as select u.* from users u, (select 1 union all select 2) twice"); err != nil {
		t.Fatal(err)
	}
	if r, err := (mysqldb.GetUserQuery{ID: list[0].ID}).Run(ctx, conn); !errors.Is(err, mysqldb.ErrTooManyRows) {
		t.Errorf("two rows read as %+v %v", r, err)
	}
	canceled, cancel := context.WithCancel(ctx)
	cancel()
	if _, err := (mysqldb.CountUsersQuery{}).Run(canceled, conn); !errors.Is(err, context.Canceled) {
		t.Errorf("canceled: %v", err)
	}
}

// TestJSONInt reads each form a JSON document writes an integer in, and refuses a number that is none.
func TestJSONInt(t *testing.T) {
	for text, want := range map[string]int64{"0": 0, "-0": 0, "12": 12, "1.0": 1, "-30.000": -30, "1.5e1": 15, "1E+3": 1000, "120e-1": 12, "0.0": 0, "9223372036854775807.0": math.MaxInt64, "-9223372036854775808": math.MinInt64} {
		var got struct{ N mysqldb.JSONInt }
		if err := json.Unmarshal([]byte(`{"N": `+text+`}`), &got); err != nil || int64(got.N) != want {
			t.Errorf("%s: read %d %v", text, got.N, err)
		}
	}
	for _, text := range []string{"1.5", "1e-1", "9223372036854775808", "1e19", "1e400", "1e99999999999999999999", `"1"`, "true", "[1]"} {
		var got struct{ N mysqldb.JSONInt }
		if err := json.Unmarshal([]byte(`{"N": `+text+`}`), &got); err == nil {
			t.Errorf("%s: read %d", text, got.N)
		}
	}
}

func ptr[T any](v T) *T { return &v }

// TestZones writes a time given in another zone than the DSN's as the instant it is, in a TIMESTAMP and a
// DATETIME, and reads each back, and a day at a midnight that zone skips.
func TestZones(t *testing.T) {
	ctx := t.Context()
	at := time.Date(2026, 6, 1, 23, 30, 0, 999999999, time.FixedZone("", -4*3600))
	for options, stored := range map[string]string{
		"time_zone=%27%2B00:00%27":                                     "2026-06-02 03:30:00.999999",
		"time_zone=%27%2B00:00%27&parseTime=true":                      "2026-06-02 03:30:00.999999",
		"time_zone=%27-04:00%27&parseTime=true&loc=America%2FNew_York": "2026-06-01 23:30:00.999999",
	} {
		db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), options))
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		if _, err := db.ExecContext(ctx, "truncate invoices"); err != nil {
			t.Fatal(err)
		}
		// 7 September 2025 starts at 1:00 in Santiago.
		one := mysqldb.InsertInvoiceQuery{ID: 1, Total: "1.50", Due: time.Date(2025, 9, 7, 23, 0, 0, 0, at.Location()), SentAt: at, SeenAt: at}
		if _, err := one.Run(ctx, db); err != nil {
			t.Fatal(err)
		}
		r, err := mysqldb.GetInvoiceQuery{ID: 1}.Run(ctx, db)
		if err != nil || !r.SentAt.Equal(at.Truncate(time.Microsecond)) || !r.SeenAt.Equal(at.Truncate(time.Microsecond)) || !r.Due.Equal(time.Date(2025, 9, 7, 0, 0, 0, 0, time.UTC)) {
			t.Errorf("%s: read %+v %v", options, r, err)
		}
		var text string
		if err := db.QueryRowContext(ctx, "select concat(cast(sent_at as char), ' ', cast(seen_at as char), ' ', cast(due as char)) from invoices").Scan(&text); err != nil || text != stored+" "+stored+" 2025-09-07" {
			t.Errorf("%s: stored %s %v", options, text, err)
		}
		// What is read goes back in as it is.
		again := mysqldb.InsertInvoiceQuery{ID: 2, Total: r.Total, Due: r.Due, SentAt: r.SentAt, SeenAt: r.SeenAt}
		if _, err := again.Run(ctx, db); err != nil {
			t.Fatal(err)
		}
		var same bool
		if err := db.QueryRowContext(ctx, "select a.sent_at = b.sent_at and a.seen_at = b.seen_at and a.due = b.due from invoices a, invoices b where a.id = 1 and b.id = 2").Scan(&same); err != nil || !same {
			t.Errorf("%s: written back otherwise %v", options, err)
		}
	}
	db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), "parseTime=true&loc=America%2FSantiago"))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if r, err := (mysqldb.GetInvoiceQuery{ID: 1}).Run(ctx, db); err != nil || r.Due.Format(time.DateOnly) != "2025-09-07" {
		t.Errorf("a day whose midnight is skipped was read as %+v %v", r, err)
	}
	if r, err := (mysqlcodecs.GetInvoiceQuery{ID: 1}).Run(ctx, db); err != nil || r.Due.String() != "2025-09-07" {
		t.Errorf("a day whose midnight is skipped was read as %+v %v", r, err)
	}
}

// TestRowMembers writes a decimal of more digits than a float64 holds, which MySQL reads a JSON number as.
func TestRowMembers(t *testing.T) {
	ctx := t.Context()
	db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), ""))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.ExecContext(ctx, "truncate invoices"); err != nil {
		t.Fatal(err)
	}
	day := time.Date(2026, 12, 29, 0, 0, 0, 0, time.UTC)
	rows := []mysqldb.InsertInvoicesInvoice{{ID: 1, Total: "123456789012345678.91", Due: day, SentAt: "2026-12-29 12:00:00", SeenAt: "2026-12-29 12:00:00.123456"}}
	if _, err := (mysqldb.InsertInvoicesQuery{Invoices: rows}).Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	if r, err := (mysqldb.GetInvoiceQuery{ID: 1}).Run(ctx, db); err != nil || r.Total != rows[0].Total || !r.Due.Equal(day) || r.Discount != nil || !r.SeenAt.Equal(day.Add(12*time.Hour+123456*time.Microsecond)) {
		t.Errorf("read %+v %v", r, err)
	}
	// The same of shopspring's decimals in a program that has them marshal as JSON numbers.
	decimal.MarshalJSONWithoutQuotes = true
	defer func() { decimal.MarshalJSONWithoutQuotes = false }()
	total := decimal.RequireFromString(rows[0].Total)
	coded := mysqlcodecs.InsertInvoicesInvoice{ID: 2, Total: total, Discount: &total, Due: civil.DateOf(day), SentAt: civil.DateTimeOf(day), SeenAt: civil.DateTimeOf(day)}
	if _, err := (mysqlcodecs.InsertInvoicesQuery{Invoices: []mysqlcodecs.InsertInvoicesInvoice{coded}}).Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	if r, err := (mysqlcodecs.GetInvoiceQuery{ID: 2}).Run(ctx, db); err != nil || !r.Total.Equal(total) || !r.Discount.Equal(total) {
		t.Errorf("read %+v %v", r, err)
	}
}

// TestSpans writes a duration finer than a TIME holds, which is cut to the microsecond and never rounded up.
func TestSpans(t *testing.T) {
	ctx := t.Context()
	db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), ""))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.ExecContext(ctx, "insert into users (email, name, wake) values ('span@x', 'S', '00:00:01')"); err != nil {
		t.Fatal(err)
	}
	defer db.ExecContext(context.Background(), "delete from users where email = 'span@x'")
	for span, want := range map[time.Duration]int{time.Second - 1: 0, time.Second: 1, time.Second + 1: 1} {
		if rows, err := (mysqldb.UsersAwakeQuery{Span: span}).Run(ctx, db); err != nil || len(rows) != want {
			t.Errorf("%v: %v %v, want %d", span, rows, err, want)
		}
	}
}

// TestBits writes and reads a BIT as the integer its bits make, and a BIT(1) as a truth value.
func TestBits(t *testing.T) {
	ctx := t.Context()
	for _, options := range []string{"", "interpolateParams=true"} {
		db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), options))
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		if _, err := db.ExecContext(ctx, "truncate switches"); err != nil {
			t.Fatal(err)
		}
		for i, q := range []mysqldb.InsertSwitchQuery{{Lit: true, Mask: ptr(uint64(0xaaa)), Full: math.MaxUint64}, {Full: 1}, {Lit: true, Mask: ptr(uint64(0)), Full: 1 << 63}} {
			q.ID = int32(i)
			if _, err := q.Run(ctx, db); err != nil {
				t.Fatal(err)
			}
			r, err := mysqldb.GetSwitchQuery{ID: q.ID}.Run(ctx, db)
			if err != nil || r.Lit != q.Lit || (r.Mask == nil) != (q.Mask == nil) || r.Mask != nil && *r.Mask != *q.Mask || r.Full != q.Full {
				t.Fatalf("read %+v %v", r, err)
			}
			if _, err := (mysqldb.InsertSwitchesQuery{Switches: []mysqldb.InsertSwitchesSwitch{{ID: r.ID + 10, Lit: r.Lit, Mask: r.Mask, Full: r.Full}}}).Run(ctx, db); err != nil {
				t.Fatal(err)
			}
			var same bool
			if err := db.QueryRowContext(ctx, "select (a.lit, a.full) = (b.lit, b.full) and a.mask <=> b.mask from switches a, switches b where a.id = ? and b.id = a.id + 10", r.ID).Scan(&same); err != nil || !same {
				t.Errorf("%+v was stored otherwise as a row's member %v", r, err)
			}
		}
		// The largest of a BIT is a number once the statement makes the column one.
		if r, err := (mysqldb.SwitchesMostQuery{}).Run(ctx, db); err != nil || *r.Lit != 1 || r.Mask != 0xaaa || *r.Most != 0xaaa {
			t.Errorf("read %+v %v", r, err)
		}
	}
}

// TestGeometry writes and reads geometries as MySQL's own bytes, their SRID and their WKB.
func TestGeometry(t *testing.T) {
	ctx := t.Context()
	db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), ""))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.ExecContext(ctx, "truncate places"); err != nil {
		t.Fatal(err)
	}
	if _, err := db.ExecContext(ctx, "insert into places values (1, st_geomfromtext('POINT(52.5 13.4)', 4326), st_geomfromtext('POLYGON((0 0,1 0,1 1,0 0))'))"); err != nil {
		t.Fatal(err)
	}
	r, err := mysqldb.GetPlaceQuery{ID: 1}.Run(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := (mysqldb.InsertPlaceQuery{ID: 2, Spot: r.Spot, Area: r.Area}).Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	if _, err := (mysqldb.InsertPlacesQuery{Places: []mysqldb.InsertPlacesPlace{{ID: 3, Spot: r.Spot, Area: r.Area}, {ID: 4, Spot: r.Spot}}}).Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	var spots, areas, none int
	if err := db.QueryRowContext(ctx, "select sum(st_astext(spot) = 'POINT(52.5 13.4)' and st_srid(spot) = 4326), sum(area = st_geomfromtext('POLYGON((0 0,1 0,1 1,0 0))')), sum(area is null) from places").Scan(&spots, &areas, &none); err != nil || spots != 4 || areas != 3 || none != 1 {
		t.Errorf("%d spots, %d areas and %d with none %v", spots, areas, none, err)
	}
	if r, err := (mysqldb.GetPlaceQuery{ID: 4}).Run(ctx, db); err != nil || r.Area != nil {
		t.Errorf("read %+v %v", r, err)
	}
	// Bytes that are no geometry, and nil, are errors.
	for _, spot := range [][]byte{{1, 2}, nil} {
		if _, err := (mysqldb.InsertPlaceQuery{ID: 5, Spot: spot}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "Cannot get geometry object") {
			t.Errorf("%x: %v", spot, err)
		}
	}
}
