package pgcheck

import (
	"context"
	"encoding/json"
	"errors"
	"math"
	"net/netip"
	"os"
	"strings"
	"testing"
	"time"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgtype"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/reylosql/reylo/go/e2e/pgdb"
)

// TestErrors is the errors a program tells apart: a row more than a statement can return, the database's own, and
// a context's.
func TestErrors(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	tx, err := conn.Begin(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback(ctx)
	// A table of the same name first in the search path, with no key.
	if _, err := tx.Exec(ctx, "create temp table users as select 1::bigint as id, 'a@b' as email, 'A' as name, null::text as bio, 'admin'::public.user_role as role, now() as created_at from generate_series(1, 2)"); err != nil {
		t.Fatal(err)
	}
	if r, err := (pgdb.GetUserQuery{ID: 1}).Run(ctx, tx); !errors.Is(err, pgx.ErrTooManyRows) {
		t.Errorf("two rows read as %+v %v", r, err)
	}
	var db *pgconn.PgError
	if _, err := (pgdb.SetRoleQuery{ID: 1, Role: "owner"}).Run(ctx, conn); !errors.As(err, &db) || db.Code != "22P02" {
		t.Errorf("an unknown role: %v", err)
	}
	canceled, cancel := context.WithCancel(ctx)
	cancel()
	if _, err := (pgdb.CountUsersQuery{}).Run(canceled, conn); !errors.Is(err, context.Canceled) {
		t.Errorf("canceled: %v", err)
	}
}

func TestPgx(t *testing.T) {
	ctx := context.Background()
	pool, err := pgxpool.New(ctx, os.Getenv("PG_URL"))
	if err != nil {
		t.Fatal(err)
	}
	defer pool.Close()
	if _, err := pool.Exec(ctx, "truncate posts, users restart identity"); err != nil {
		t.Fatal(err)
	}
	bio := "hi"
	avatar := []byte{0x00, 0xff, '\\', '0'}
	admin := pgdb.UserRoleAdmin
	// A timestamptz member is written in UTC, so an offset with seconds keeps its instant, and to the
	// microsecond, as pgx binds a parameter.
	monrovia, err := time.LoadLocation("Africa/Monrovia")
	if err != nil {
		t.Fatal(err)
	}
	created := time.Date(1950, 1, 1, 0, 0, 0, 123456789, monrovia)
	ids, err := pgdb.InsertUsersQuery{Users: []pgdb.InsertUsersUser{{Email: "a@x", Name: "Ada", Bio: &bio, Avatar: avatar, Role: &admin, Tags: &[]string{}, CreatedAt: &created}, {Email: "b@x", Name: "Bob"}}}.Run(ctx, pool)
	if err != nil || len(ids) != 2 {
		t.Fatalf("insert %v %v", ids, err)
	}
	// A ? member left out takes its column's default, and an empty array is an empty array.
	for i, want := range []string{"{}", "{new}"} {
		var tags string
		if err := pool.QueryRow(ctx, "select tags::text from users where id = $1", ids[i].ID).Scan(&tags); err != nil || tags != want {
			t.Fatalf("user %d's tags %q %v, want %q", i, tags, err, want)
		}
	}
	// A rows parameter's bytea travels as the text Postgres reads, and a nil one inserts nothing.
	if a, err := (pgdb.UserAvatarQuery{ID: ids[0].ID}).Run(ctx, pool); err != nil || string(a.Avatar) != "\x00\xff\\0" {
		t.Fatalf("avatar %v %v", a, err)
	}
	for want, user := range map[string]pgdb.InsertUsersUser{"member name: text that isn't valid UTF-8": {Email: "u@x", Name: "\xff"}, "member tags: text that isn't valid UTF-8": {Email: "u@x", Tags: &[]string{"\xff"}}} {
		if _, err := (pgdb.InsertUsersQuery{Users: []pgdb.InsertUsersUser{{Email: "\ufffd@x"}, user}}).Run(ctx, pool); err == nil || !strings.Contains(err.Error(), "insert_users.sql: parameter :users: row 2: "+want) {
			t.Errorf("%+v was written, %v", user, err)
		}
	}
	if none, err := (pgdb.InsertUsersQuery{}).Run(ctx, pool); err != nil || len(none) != 0 {
		t.Fatalf("insert none %v %v", none, err)
	}
	// Inside a document, each value has its column's type.
	j, err := pgdb.JSONValuesQuery{Label: `{"admin":true}`, ID: ids[0].ID}.Run(ctx, pool)
	if err != nil || !math.IsNaN(j.Doc.N) || !math.IsInf(j.Doc.I, -1) || j.Doc.F != 1.5 || string(j.Doc.B) != "\x00\xff\\a" || j.Doc.Iv != (pgtype.Interval{Days: 1, Microseconds: 2 * 3600e6, Valid: true}) || j.Doc.IP != netip.MustParsePrefix("10.0.0.1/32") || j.Doc.T != "Ada" || j.Name != "Ada" || string(j.Label) != `"{\"admin\":true}"` {
		t.Fatalf("json values %+v %v", j, err)
	}
	if v, err := j.Doc.Amount.Value(); err != nil || v != "12.50" {
		t.Fatalf("amount %v %v", v, err)
	}
	// A member written to a column its check lists takes the column's strings.
	at := time.Now()
	if wrote, err := (pgdb.InsertPostsQuery{Posts: []pgdb.InsertPostsPost{{UserID: ids[0].ID, Title: "P1", Status: pgdb.InsertPostsStatusPublished, PublishedAt: &at}}}).Run(ctx, pool); err != nil || len(wrote) != 1 || wrote[0].Status != pgdb.InsertPostsStatusPublished {
		t.Fatalf("insert posts %v %v", wrote, err)
	}
	// A `?` member a row leaves out takes its column's default.
	if b, err := (pgdb.GetUserQuery{ID: ids[1].ID}).Run(ctx, pool); err != nil || b.Role != pgdb.UserRoleMember {
		t.Fatalf("default role %v %v", b, err)
	}
	u, err := pgdb.GetUserQuery{ID: ids[0].ID}.Run(ctx, pool)
	if err != nil || u == nil || *u.Bio != "hi" || u.Role != pgdb.UserRoleAdmin || !u.CreatedAt.Equal(created.Truncate(time.Microsecond)) {
		t.Fatalf("get %v %v", u, err)
	}
	if n, err := (pgdb.SetRoleQuery{Role: pgdb.UserRoleAdmin, ID: ids[0].ID}).Run(ctx, pool); err != nil || n != 1 {
		t.Fatalf("set role %d %v", n, err)
	}
	// A parameter written twice binds its one value at each use.
	if rows, err := (pgdb.UserActivityQuery{UserID: ids[0].ID, Pattern: "P%"}).Run(ctx, pool); err != nil || len(rows) != 2 || rows[0].Title != "P1" || rows[1].Title != "Ada" {
		t.Fatalf("activity %v %v", rows, err)
	}
	w, err := pgdb.UserWithPostsQuery{Email: "a@x"}.Run(ctx, pool)
	// An enum inside a document is typed by its values, which its JSON Schema lists, named by its place.
	if err != nil || w.Profile.Role != pgdb.UserRoleAdmin || len(w.Posts) != 1 || w.Posts[0].PublishedAt == nil {
		t.Fatalf("with posts %+v %v", w, err)
	}
	// A parameter compared with a column of its name takes the column's type, so a value read goes
	// back in, alone or in a list.
	posts, err := pgdb.PostsByStatusQuery{Status: pgdb.PostsByStatusStatusPublished}.Run(ctx, pool)
	if err != nil || len(posts) != 1 {
		t.Fatalf("posts by status %v %v", posts, err)
	}
	if again, err := (pgdb.PostsByStatusQuery{Status: posts[0].Status}).Run(ctx, pool); err != nil || len(again) != 1 {
		t.Fatalf("posts by a status read %v %v", again, err)
	}
	published := pgdb.PostsInStatusesStatusPublished
	in, err := pgdb.PostsInStatusesQuery{Statuses: []pgdb.PostsInStatusesStatus{pgdb.PostsInStatusesStatusDraft, published}}.Run(ctx, pool)
	if err != nil || len(in) != 1 || in[0].Status != published {
		t.Fatalf("posts in statuses %v %v", in, err)
	}
	// The statuses of two statements are one type.
	if one, err := (pgdb.PostsByStatusQuery{Status: in[0].Status}).Run(ctx, pool); err != nil || len(one) != 1 {
		t.Fatalf("posts by another statement's status %v %v", one, err)
	}
	// A key a document leaves out where its value is null is nil, and left out again when written.
	for i, want := range []string{`{"name":"Ada","bio":"hi","latest":{"title":"P1"}}`, `{"name":"Bob"}`} {
		p, err := pgdb.UserProfileQuery{ID: ids[i].ID}.Run(ctx, pool)
		if err != nil || (p.Profile.Bio == nil) != (i == 1) || (p.Profile.Latest == nil) != (i == 1) {
			t.Fatalf("profile %+v %v", p, err)
		}
		if written, err := json.Marshal(p.Profile); err != nil || string(written) != want {
			t.Fatalf("profile %s %v, want %s", written, err, want)
		}
	}
	// A timestamptz inside a document is its instant, in any session time zone, where Postgres
	// writes an offset with seconds for a time before the zone's standard time; a date and a
	// timestamp, which have no offset, are in UTC, as their columns are.
	for _, zone := range []string{"UTC", "Africa/Monrovia", "America/New_York"} {
		config, err := pgx.ParseConfig(os.Getenv("PG_URL"))
		if err != nil {
			t.Fatal(err)
		}
		config.RuntimeParams["timezone"] = zone
		conn, err := pgx.ConnectConfig(ctx, config)
		if err != nil {
			t.Fatal(err)
		}
		d, err := pgdb.DatesInJSONQuery{}.Run(ctx, conn)
		conn.Close(ctx)
		if os.Getenv("REYLO_GO_OLDEST") != "" {
			// pgx reads a year past 9999 from text only from v5.11 on, and before it the key is refused.
			if err == nil || !strings.Contains(err.Error(), `key "far"`) {
				t.Fatalf("a date in %s that this pgx reads none of: %v", zone, err)
			}
			break
		}
		if err != nil || d.Doc.D != time.Date(2026, 12, 9, 0, 0, 0, 0, time.UTC) || d.Doc.Ts != time.Date(2026, 12, 9, 6, 5, 12, 500000000, time.UTC) || !d.Doc.Tz.Equal(time.Date(2026, 12, 9, 6, 5, 12, 500000000, time.UTC)) ||
			!d.Doc.Old.Equal(time.Date(1850, 6, 1, 0, 0, 0, 0, time.UTC)) || !d.Doc.Bc.Equal(time.Date(-43, 3, 15, 12, 0, 0, 0, time.UTC)) || !d.Doc.Far.Equal(time.Date(12026, 1, 1, 0, 0, 0, 0, time.UTC)) {
			t.Fatalf("dates in %s: %+v %v", zone, d, err)
		}
	}
	// One batch: a write, a read and a count, each typed.
	var b pgx.Batch
	set := pgdb.SetRoleQuery{Role: pgdb.UserRoleMember, ID: ids[1].ID}.Queue(&b)
	get := pgdb.GetUserQuery{ID: ids[1].ID}.Queue(&b)
	count := pgdb.CountUsersQuery{}.Queue(&b)
	if err := pool.SendBatch(ctx, &b).Close(); err != nil {
		t.Fatal(err)
	}
	if n, err := set.Result(); err != nil || n != 1 {
		t.Fatalf("batch set %d %v", n, err)
	}
	if g, err := get.Result(); err != nil || g.Name != "Bob" || g.Bio != nil {
		t.Fatalf("batch get %v %v", g, err)
	}
	if c, err := count.Result(); err != nil || c.Total != 2 {
		t.Fatalf("batch count %v %v", c, err)
	}
	var names []string
	for r, err := range (pgdb.UsersByIDsQuery{IDs: []int64{ids[0].ID, ids[1].ID}}).All(ctx, pool) {
		if err != nil {
			t.Fatal(err)
		}
		names = append(names, r.Name)
	}
	if len(names) != 2 {
		t.Fatalf("by ids %v", names)
	}
	// JSON has no NaN, which the cast's schema admits none of.
	for rate, want := range map[float64]string{1.5: `{"rate": 1.5, "marks": [2]}`, math.Inf(1): "", math.NaN(): ""} {
		r, err := pgdb.JSONRateQuery{P: pgdb.JSONRateP{Rate: rate, Marks: []float64{2}}}.Run(ctx, pool)
		if want == "" && (err == nil || !strings.Contains(err.Error(), "unsupported value")) || want != "" && (err != nil || string(r.V) != want) {
			t.Errorf("%v was sent as %s %v", rate, r.V, err)
		}
	}
	// A member before the year 1 is written with BC, and one past 9999 with its five digits.
	bc, far := time.Date(-43, 3, 15, 12, 0, 0, 0, time.UTC), time.Date(12026, 1, 1, 0, 0, 0, 0, time.UTC)
	more, err := pgdb.InsertUsersQuery{Users: []pgdb.InsertUsersUser{{Email: "c@x", Name: "Cy", CreatedAt: &bc}, {Email: "d@x", Name: "Di", CreatedAt: &far}}}.Run(ctx, pool)
	if err != nil || len(more) != 2 {
		t.Fatalf("insert bc and far %v %v", more, err)
	}
	for i, want := range []time.Time{bc, far} {
		if u, err := (pgdb.GetUserQuery{ID: more[i].ID}).Run(ctx, pool); err != nil || u == nil || !u.CreatedAt.Equal(want) {
			t.Fatalf("user %d's created_at %v %v, want %v", i, u, err, want)
		}
	}
	// A value the row's type can't hold is an error that names the statement, and the column where pgx does.
	if _, err := pool.Exec(ctx, "update users set created_at = 'infinity' where id = $1", more[0].ID); err != nil {
		t.Fatal(err)
	}
	if _, err := (pgdb.GetUserQuery{ID: more[0].ID}).Run(ctx, pool); err == nil || !strings.HasPrefix(err.Error(), "get_user.sql: ") || !strings.Contains(err.Error(), "created_at") && !strings.Contains(err.Error(), "dest[5]: ") {
		t.Fatalf("an infinite created_at %v", err)
	}
}
