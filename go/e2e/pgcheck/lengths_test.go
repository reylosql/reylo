package pgcheck

import (
	"strings"
	"testing"

	"github.com/reylosql/reylo/go/e2e/pgdb"
)

// TestMemberLengths gives a row's members text one character past what their own types hold, a space among them, which
// Postgres would cut and say nothing of: under a domain, in an array and in a composite too.
func TestMemberLengths(t *testing.T) {
	ctx, conn := t.Context(), connect(t)
	ptr := func(s string) *string { return &s }
	long := strings.Repeat("é", 31) + "a"
	full := pgdb.TagShelvesShelve{ID: 1, Tag: "日本é ", Pad: ptr("ab"), Nick: ptr("abc "), Label: &long, Flag: ptr("x"), Tags: []string{"🎉🎉🎉🎉", ""}, Shelf: &pgdb.Shelf{Spot: ptr("a  b"), Codes: []*string{ptr("ABCD"), nil}}}
	rows, err := pgdb.TagShelvesQuery{Shelves: []pgdb.TagShelvesShelve{full}}.Run(ctx, conn)
	if err != nil || len(rows) != 1 {
		t.Fatal(rows, err)
	}
	if r := rows[0]; r.Tag != full.Tag || *r.Pad != "ab  " || *r.Nick != "abc " || *r.Label != long || *r.Flag != "x" || *r.Tags[0] != "🎉🎉🎉🎉" || *r.Shelf.Spot != "a  b" || *r.Shelf.Codes[0] != "ABCD" {
		t.Errorf("read %+v", r)
	}
	octal := full
	octal.Flag = ptr(`\200`)
	if rows, err := (pgdb.TagShelvesQuery{Shelves: []pgdb.TagShelvesShelve{octal}}).Run(ctx, conn); err != nil || *rows[0].Flag != `\200` {
		t.Error(rows, err)
	}
	for want, change := range map[string]func(*pgdb.TagShelvesShelve){
		"member tag: it has 5 characters, and its type takes at most 4":                            func(r *pgdb.TagShelvesShelve) { r.Tag = "ABCD " },
		"member pad: it has 5 characters, and its type takes at most 4":                            func(r *pgdb.TagShelvesShelve) { r.Pad = ptr("ABCD ") },
		"member nick: it has 5 characters, and its type takes at most 4":                           func(r *pgdb.TagShelvesShelve) { r.Nick = ptr("ABCDE") },
		"member label: it has 64 bytes, and its type takes at most 63":                             func(r *pgdb.TagShelvesShelve) { r.Label = ptr(long + "b") },
		"member flag: it has 2 bytes, and its type takes at most 1":                                func(r *pgdb.TagShelvesShelve) { r.Flag = ptr("ab") },
		"member tags: element 2: it has 5 characters, and its type takes at most 4":                func(r *pgdb.TagShelvesShelve) { r.Tags = []string{"", "    ."} },
		"member shelf: member spot: it has 5 characters, and its type takes at most 4":             func(r *pgdb.TagShelvesShelve) { r.Shelf = &pgdb.Shelf{Spot: ptr("a    ")} },
		"member shelf: member codes: element 1: it has 5 characters, and its type takes at most 4": func(r *pgdb.TagShelvesShelve) { r.Shelf = &pgdb.Shelf{Codes: []*string{ptr("ABCD ")}} },
	} {
		bad := full
		change(&bad)
		if rows, err := (pgdb.TagShelvesQuery{Shelves: []pgdb.TagShelvesShelve{full, bad}}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "tag_shelves.sql: parameter :shelves: row 2: "+want) {
			t.Errorf("want %s: %+v, %v", want, rows, err)
		}
	}
}
