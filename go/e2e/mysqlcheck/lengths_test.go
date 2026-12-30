package mysqlcheck

import (
	"database/sql"
	"os"
	"strings"
	"testing"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqldb"
)

// TestLengths gives a row's members and casts text and bytes one past what their types hold, a space among them, which
// MySQL would cut and say nothing of, and a binary(2) one byte, which a column would add a zero to.
func TestLengths(t *testing.T) {
	ptr := func(s string) *string { return &s }
	for _, params := range []string{"", "interpolateParams=true"} {
		db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), params))
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		q := mysqldb.CastLengthsQuery{Code: "日本é ", Pad: "ab", Data: []byte{0}, Hash: []byte{0, 1}, Any: []byte{1, 2, 3}}
		r, err := q.Run(t.Context(), db)
		if err != nil || *r.Code != "日本é " || *r.Pad != "ab" || string(r.Data) != "\x00" || string(r.Hash) != "\x00\x01" || string(r.AnyBytes) != "\x01\x02\x03" {
			t.Errorf("%s: read %+v, %v", params, r, err)
		}
		for want, change := range map[string]func(*mysqldb.CastLengthsQuery){
			"code: it has 5 characters, and its type takes at most 4": func(q *mysqldb.CastLengthsQuery) { q.Code = "abcd " },
			"pad: it has 5 characters, and its type takes at most 4":  func(q *mysqldb.CastLengthsQuery) { q.Pad = "abcd " },
			"data: it has 3 bytes, and its type takes at most 2":      func(q *mysqldb.CastLengthsQuery) { q.Data = []byte{1, 2, 0} },
			"hash: it has 1 byte, and its type takes exactly 2":       func(q *mysqldb.CastLengthsQuery) { q.Hash = []byte{1} },
		} {
			bad := q
			change(&bad)
			if r, err := bad.Run(t.Context(), db); err == nil || !strings.Contains(err.Error(), "cast_lengths.sql: parameter :"+want) {
				t.Errorf("%s: want %s: %+v, %v", params, want, r, err)
			}
		}
		full := mysqldb.TagRowsTagged{ID: 1, Tag: "🎉🎉🎉 ", Pad: ptr("ab"), Data: []byte{0}, Hash: []byte{0, 1}}
		rows, err := mysqldb.TagRowsQuery{Tagged: []mysqldb.TagRowsTagged{full, {ID: 2}}}.Run(t.Context(), db)
		if err != nil || len(rows) != 2 || *rows[0].Tag != full.Tag || *rows[0].Pad != "ab" || string(rows[0].Data) != "\x00" || string(rows[0].Hash) != "\x00\x01" || rows[1].Data != nil {
			t.Errorf("%s: read %+v, %v", params, rows, err)
		}
		for want, change := range map[string]func(*mysqldb.TagRowsTagged){
			"member tag: it has 5 characters, and its type takes at most 4": func(r *mysqldb.TagRowsTagged) { r.Tag = "ABCD " },
			"member pad: it has 5 characters, and its type takes at most 4": func(r *mysqldb.TagRowsTagged) { r.Pad = ptr("ABCD ") },
			"member note: it has 256 bytes, and its type takes at most 255": func(r *mysqldb.TagRowsTagged) { r.Note = ptr(strings.Repeat("a", 255) + " ") },
			"member data: it has 3 bytes, and its type takes at most 2":     func(r *mysqldb.TagRowsTagged) { r.Data = []byte{1, 2, 3} },
			"member hash: it has 1 byte, and its type takes exactly 2":      func(r *mysqldb.TagRowsTagged) { r.Hash = []byte{1} },
		} {
			bad := full
			change(&bad)
			if rows, err := (mysqldb.TagRowsQuery{Tagged: []mysqldb.TagRowsTagged{full, bad}}).Run(t.Context(), db); err == nil || !strings.Contains(err.Error(), "tag_rows.sql: parameter :tagged: row 2: "+want) {
				t.Errorf("%s: want %s: %+v, %v", params, want, rows, err)
			}
		}
	}
}
