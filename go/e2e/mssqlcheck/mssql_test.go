package mssqlcheck

import (
	"context"
	"database/sql"
	"encoding/json"
	"os"
	"strings"
	"testing"
	"time"

	_ "github.com/microsoft/go-mssqldb"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mssqldb"
)

func TestSQLServer(t *testing.T) {
	ctx := context.Background()
	db, err := sql.Open("sqlserver", dsn.SQLServer(os.Getenv("SQLSERVER_URL")))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	for _, s := range []string{"delete from posts", "delete from users"} {
		if _, err := db.ExecContext(ctx, s); err != nil {
			t.Fatal(err)
		}
	}
	bio := "hi"
	seen := time.Date(2026, 12, 9, 6, 5, 12, 123000000, time.FixedZone("", 5*3600+1800))
	a, err := mssqldb.InsertUserQuery{Email: "a@x", Name: "Ada", Bio: &bio, Balance: "12.50", SeenAt: &seen}.Run(ctx, db)
	if err != nil {
		t.Fatalf("insert a: %v", err)
	}
	b, err := mssqldb.InsertUserQuery{Email: "b@x", Name: "Bob", Balance: "-0.01"}.Run(ctx, db)
	if err != nil {
		t.Fatalf("insert b: %v", err)
	}
	// The UUID read from the driver's bytes is the one SQL Server writes as text.
	var text string
	if err := db.QueryRowContext(ctx, "select convert(nvarchar(36), uid) from users where id = @p1", a.ID).Scan(&text); err != nil {
		t.Fatal(err)
	}
	if !strings.EqualFold(text, a.UID.String()) {
		t.Fatalf("uid read as %s, SQL Server writes %s", a.UID, text)
	}
	if _, err := db.ExecContext(ctx, `update users set wallet = 922337203685477.5807, score = 1.5, ratio = 0.25, tiny = 255, small = -32768, big = -9223372036854775808, avatar = 0x00ff, born = '0001-01-01', legacy = '1753-01-01 00:00:00.003' where id = @p1`, a.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := db.ExecContext(ctx, `insert into posts (user_id, title) values (@p1, N'P1'), (@p1, N'P2')`, a.ID); err != nil {
		t.Fatal(err)
	}
	ga, err := mssqldb.GetUserQuery{ID: a.ID}.Run(ctx, db)
	if err != nil || ga == nil || ga.UID != a.UID || *ga.Bio != "hi" || !ga.Active || ga.Balance != "12.50" || *ga.Wallet != "922337203685477.5807" || *ga.Score != 1.5 || *ga.Ratio != 0.25 || *ga.Tiny != 255 || *ga.Small != -32768 || *ga.Big != -9223372036854775808 || string(ga.Avatar) != "\x00\xff" || ga.Born.Year() != 1 || ga.CreatedAt.IsZero() || !ga.SeenAt.Equal(seen) || ga.SeenAt.Format("-07:00") != "+05:30" || ga.Legacy.Year() != 1753 {
		j, _ := json.Marshal(ga)
		t.Fatalf("a read back as %s (%v)", j, err)
	}
	gb, err := mssqldb.GetUserQuery{ID: b.ID}.Run(ctx, db)
	if err != nil || gb.Bio != nil || gb.Wallet != nil || gb.Score != nil || gb.Tiny != nil || gb.Avatar != nil || gb.Born != nil || gb.SeenAt != nil || gb.Legacy != nil || gb.Balance != "-0.01" {
		j, _ := json.Marshal(gb)
		t.Fatalf("b read back as %s (%v)", j, err)
	}
	if none, err := (mssqldb.GetUserQuery{ID: -1}).Run(ctx, db); err != nil || none != nil {
		t.Fatalf("none: %v %v", none, err)
	}
	list, err := mssqldb.ListUsersQuery{}.Run(ctx, db)
	if err != nil || len(list) != 2 || list[1].UID != b.UID {
		t.Fatalf("list %v %v", list, err)
	}
	c, err := mssqldb.CountUsersQuery{}.Run(ctx, db)
	if err != nil || c.N != 2 {
		t.Fatalf("count %v %v", c, err)
	}
	var found []string
	for r, err := range (mssqldb.UserByUIDQuery{UID: b.UID}).All(ctx, db) {
		if err != nil {
			t.Fatal(err)
		}
		found = append(found, r.Name)
	}
	if len(found) != 1 || found[0] != "Bob" {
		t.Fatalf("by uid %v", found)
	}
	// A nil UUID binds as NULL, and decimals inside a document read exactly.
	if _, err := (mssqldb.SetRefQuery{ID: a.ID}).Run(ctx, db); err != nil {
		t.Fatalf("set nil ref: %v", err)
	}
	if _, err := (mssqldb.SetRefQuery{Ref: &a.UID, ID: a.ID}).Run(ctx, db); err != nil {
		t.Fatalf("set ref: %v", err)
	}
	jv, err := mssqldb.JSONValuesQuery{ID: a.ID}.Run(ctx, db)
	// A datetimeoffset inside a document is a time.Time, read from RFC 3339's text with its offset.
	if err != nil || len(jv.Doc) != 1 || jv.Doc[0].Balance != "12.50" || *jv.Doc[0].Wallet != "922337203685477.5807" || !jv.Doc[0].SeenAt.Equal(seen) || jv.Doc[0].SeenAt.Format("-07:00") != "+05:30" {
		j, _ := json.Marshal(jv)
		t.Fatalf("json values %s %v", j, err)
	}
	pa, err := mssqldb.UserWithPostsQuery{ID: a.ID}.Run(ctx, db)
	if err != nil || len(pa.Posts) != 2 || pa.Posts[1].Title != "P2" {
		t.Fatalf("posts a %+v %v", pa, err)
	}
	pb, err := mssqldb.UserWithPostsQuery{ID: b.ID}.Run(ctx, db)
	if err != nil || pb.Posts != nil {
		t.Fatalf("posts b %+v %v", pb, err)
	}
}
