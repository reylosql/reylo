package pgcheck

import (
	"context"
	"os"
	"testing"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/reylosql/reylo/go/e2e/pgdb"
)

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
	ids, err := pgdb.InsertUsersQuery{Users: []pgdb.InsertUsersUser{{Email: "a@x", Name: "Ada", Bio: &bio}, {Email: "b@x", Name: "Bob"}}}.Run(ctx, pool)
	if err != nil || len(ids) != 2 {
		t.Fatalf("insert %v %v", ids, err)
	}
	if _, err := pool.Exec(ctx, `insert into posts (user_id, title, status, published_at) values ($1, 'P1', 'published', now())`, ids[0].ID); err != nil {
		t.Fatal(err)
	}
	u, err := pgdb.GetUserQuery{ID: ids[0].ID}.Run(ctx, pool)
	if err != nil || u == nil || *u.Bio != "hi" || u.Role != pgdb.UserRoleMember {
		t.Fatalf("get %v %v", u, err)
	}
	if n, err := (pgdb.SetRoleQuery{Role: pgdb.UserRoleAdmin, ID: ids[0].ID}).Run(ctx, pool); err != nil || n != 1 {
		t.Fatalf("set role %d %v", n, err)
	}
	w, err := pgdb.UserWithPostsQuery{Email: "a@x"}.Run(ctx, pool)
	if err != nil || w.Profile.Role != pgdb.UserRoleAdmin || len(w.Posts) != 1 || w.Posts[0].PublishedAt == nil {
		t.Fatalf("with posts %+v %v", w, err)
	}
	d, err := pgdb.DatesInJSONQuery{}.Run(ctx, pool)
	if err != nil || d.Doc.D != "2026-12-09" || d.Doc.Ts != "2026-12-09T06:05:12.5" || d.Doc.Tz.Nanosecond() != 500000000 {
		t.Fatalf("dates %+v %v", d, err)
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
}
