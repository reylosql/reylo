package mssqlcheck

import (
	"strings"
	"testing"

	"github.com/reylosql/reylo/go/e2e/mssqldb"
)

// TestCastLengths gives a cast text and bytes one past what its type holds, a space among them, which SQL Server would
// cut and say nothing of, and a binary(2) one byte, which it would add a zero to.
func TestCastLengths(t *testing.T) {
	ctx, db := t.Context(), open(t)
	q := mssqldb.CastLengthsQuery{Code: "é€ ", Name: "日本é ", Fixed: "ab", Hash: []byte{0, 1}, Blob: []byte{1}}
	r, err := q.Run(ctx, db)
	if err != nil || *r.Code != "é€ " || *r.Name != "日本é " || *r.Fixed != "ab  " || string(r.Hash) != "\x00\x01" || string(r.Blob) != "\x01" {
		t.Errorf("read %+v, %v", r, err)
	}
	for want, change := range map[string]func(*mssqldb.CastLengthsQuery){
		"code: it has 5 characters, and its type takes at most 4":                                                     func(q *mssqldb.CastLengthsQuery) { q.Code = "abcd " },
		"name: it has 6 UTF-16 units, and its type takes at most 4":                                                   func(q *mssqldb.CastLengthsQuery) { q.Name = "🎉🎉🎉" },
		"fixed: it has 5 characters, and its type takes at most 4":                                                    func(q *mssqldb.CastLengthsQuery) { q.Fixed = "abcd " },
		"code: it has the character 李, which a varchar may not have in the database's code page: cast it as nvarchar": func(q *mssqldb.CastLengthsQuery) { q.Code = "李" },
		"hash: it has 0 bytes, and its type takes exactly 2":                                                          func(q *mssqldb.CastLengthsQuery) { q.Hash = nil },
		"hash: it has 1 byte, and its type takes exactly 2":                                                           func(q *mssqldb.CastLengthsQuery) { q.Hash = []byte{1} },
		"blob: it has 3 bytes, and its type takes at most 2":                                                          func(q *mssqldb.CastLengthsQuery) { q.Blob = []byte{1, 2, 0} },
	} {
		bad := q
		change(&bad)
		if r, err := bad.Run(ctx, db); err == nil || !strings.Contains(err.Error(), "cast_lengths.sql: parameter :"+want) {
			t.Errorf("want %s: %+v, %v", want, r, err)
		}
	}
}
