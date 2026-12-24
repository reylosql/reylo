package mssqlcheck

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"os"
	"strings"
	"testing"
	"time"

	mssql "github.com/microsoft/go-mssqldb"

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
	// A decimal is compared as the number it is, one finer than the column or past its largest included.
	for _, c := range []struct {
		exact, low, high string
		want             int
	}{{"12.5", "1", "2", 1}, {"12.504", "1", "2", 0}, {" 12.504 ", "1", "2", 0}, {"12.496", "1", "2", 0}, {"99999999999", "1", "2", 0}, {"1", "12.50", "12.504", 1}, {"1", "12.504", "12.51", 0}, {"1", "-0.011", "12.499", 1}, {"1", "-0.01", "123456789012345678901", 2}} {
		if rows, err := (mssqldb.UsersByBalanceQuery{Exact: c.exact, Low: c.low, High: c.high}).Run(ctx, db); err != nil || len(rows) != c.want {
			t.Errorf("balance %s or from %s to %s: %+v %v, want %d", c.exact, c.low, c.high, rows, err, c.want)
		}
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

// TestDeclaredTypes binds each value as the type its statement gives it, where go-mssqldb's own choice for
// a Go value finds other rows, cuts text short, or is refused.
func TestDeclaredTypes(t *testing.T) {
	ctx := context.Background()
	db, err := sql.Open("sqlserver", dsn.SQLServer(os.Getenv("SQLSERVER_URL")))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.ExecContext(ctx, "delete from codes"); err != nil {
		t.Fatal(err)
	}
	day := func(clock time.Duration) *time.Time {
		at := time.Date(2024, 5, 1, 0, 0, 0, 0, time.UTC).Add(clock)
		return &at
	}
	text := func(s string) *string { return &s }
	insert := func(q mssqldb.InsertCodeQuery) int32 {
		t.Helper()
		r, err := q.Run(ctx, db)
		if err != nil {
			t.Fatalf("insert %q: %v", q.Code, err)
		}
		return r.ID
	}
	noon := 12 * time.Hour
	ss := insert(mssqldb.InsertCodeQuery{Code: "ss", Tag: text("ab"), Body: text(strings.Repeat("q", 6000)), Born: day(0), At: day(noon + 3*time.Millisecond), Minute: day(noon), Hash: []byte{0, 1, 2, 3}, Blob: []byte{4}})
	sz := insert(mssqldb.InsertCodeQuery{Code: "ß", Place: text("Привет, 日本"), At: day(noon + 7*time.Millisecond)})
	cafe := insert(mssqldb.InsertCodeQuery{Code: "café"})

	// The column's own rules keep ss apart from ß, where an nvarchar equals both.
	for code, id := range map[string]int32{"ss": ss, "café": cafe} {
		r, err := mssqldb.CodeByCodeQuery{Code: code}.Run(ctx, db)
		if err != nil || r == nil || r.ID != id || r.Code != code {
			t.Errorf("code %q: %+v %v, want id %d", code, r, err, id)
		}
	}
	// Text the database's code page can't write reaches a column that holds it.
	var place string
	if err := db.QueryRowContext(ctx, "select place from codes where id = @p1", sz).Scan(&place); err != nil || place != "Привет, 日本" {
		t.Errorf("place %q %v", place, err)
	}
	// Text the database's code page doesn't have is sent as it is, to a column of that page and to a UTF-8 one.
	insert(mssqldb.InsertCodeQuery{Code: "?"})
	insert(mssqldb.InsertCodeQuery{Code: "place", Place: text("?")})
	for held, want := range map[string]int{"?": 2, "日": 0} {
		if rows, err := (mssqldb.CodesHoldingQuery{Code: held, Place: held}).Run(ctx, db); err != nil || len(rows) != want {
			t.Errorf("codes holding %q: %+v %v, want %d", held, rows, err, want)
		}
		if rows, err := (mssqldb.ClearCodesQuery{Code: held, Place: held}).Run(ctx, db); err != nil || len(rows) != want {
			t.Errorf("codes cleared by %q: %+v %v, want %d", held, rows, err, want)
		}
	}
	// Text longer than its column matches none of its values and is refused by a write, not cut to fit.
	insert(mssqldb.InsertCodeQuery{Code: "abcdefghij"})
	if r, err := (mssqldb.CodeByCodeQuery{Code: "abcdefghijk"}).Run(ctx, db); err != nil || r != nil {
		t.Errorf("a longer code found %+v %v", r, err)
	}
	_, err = mssqldb.InsertCodeQuery{Code: "abcdefghijkl"}.Run(ctx, db)
	var refused mssql.Error
	if !errors.As(err, &refused) || refused.Number != 2628 {
		t.Errorf("a longer code was written: %v", err)
	}

	// A page after a datetime just read starts past its row; one from a time a datetime can't hold, at the first.
	first, err := mssqldb.CodesAfterQuery{}.Run(ctx, db)
	if err != nil || len(first) != 2 || first[0].ID != ss {
		t.Fatalf("codes from the zero time: %+v %v", first, err)
	}
	if next, err := (mssqldb.CodesAfterQuery{At: first[0].At}).Run(ctx, db); err != nil || len(next) != 1 || next[0].ID != sz {
		t.Errorf("codes after the first: %+v %v", next, err)
	}
	if between, err := (mssqldb.CodesAfterQuery{At: first[0].At.Add(time.Millisecond)}).Run(ctx, db); err != nil || len(between) != 1 || between[0].ID != sz {
		t.Errorf("codes after a time between two ticks: %+v %v", between, err)
	}
	// A char's padding is no part of a pattern.
	for minute, want := range map[time.Duration]int{noon: 1, noon + 20*time.Second: 0} {
		if tagged, err := (mssqldb.CodesTaggedQuery{Tag: "%b", Born: *day(0), Minute: *day(minute)}).Run(ctx, db); err != nil || len(tagged) != want {
			t.Errorf("tagged from %v: %+v %v, want %d", minute, tagged, err, want)
		}
	}
	// A varchar(8000) keeps what is past an nvarchar's 4000 characters, and refuses more than its own.
	if n, err := (mssqldb.AppendBodyQuery{More: "END", ID: ss}).Run(ctx, db); err != nil || n != 1 {
		t.Fatalf("append: %d %v", n, err)
	}
	if _, err := (mssqldb.AppendBodyQuery{More: strings.Repeat("z", 5000), ID: ss}).Run(ctx, db); !errors.As(err, &refused) || refused.Number != 2628 {
		t.Errorf("an append past the column was written: %v", err)
	}
	var length int
	if err := db.QueryRowContext(ctx, "select len(body) from codes where id = @p1 and body like '%END'", ss).Scan(&length); err != nil || length != 6003 {
		t.Errorf("the appended body holds %d characters: %v", length, err)
	}
}
