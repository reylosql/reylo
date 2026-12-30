package sqlitecheck

import (
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"reflect"
	"strings"
	"testing"

	"github.com/reylosql/reylo/go/e2e/sqlitedb"
)

func ptr[T any](v T) *T { return &v }

// asText is a value of no type of its own as a driver gives it, its text or its bytes.
func asText(v any) string {
	if b, ok := v.([]byte); ok {
		return string(b)
	}
	return fmt.Sprint(v)
}

// checks holds a JSON parameter to the schema its cast writes, which the database doesn't check, and fills in the
// schema's defaults.
func checks(t *testing.T, ctx context.Context, db *sql.DB) {
	size := func(n sqlitedb.JSONInt) *sqlitedb.JSONInt { return &n }
	for want, limits := range map[string]sqlitedb.CheckLimitsLimits{`{"tag":"ab","size":20}`: {Tag: "ab"}, `{"tag":"z","size":100}`: {Tag: "z", Size: size(100)}} {
		r, err := sqlitedb.CheckLimitsQuery{Limits: limits}.Run(ctx, db)
		if err != nil || !sameJSON(asText(r.Limits), want) {
			t.Errorf("read %s %v, not %s", r.Limits, err, want)
		}
		rows, err := sqlitedb.CheckDocsQuery{Docs: []sqlitedb.CheckDocsDoc{{ID: 1, Doc: sqlitedb.CheckDocsDoc2(limits)}, {ID: 2, Doc: sqlitedb.CheckDocsDoc2(limits), Note: ptr("éàü")}}}.Run(ctx, db)
		if err != nil || len(rows) != 2 || !sameJSON(asText(rows[1].Doc), want) {
			t.Errorf("read %+v %v, not %s twice", rows, err, want)
		}
	}
	for _, limits := range []sqlitedb.CheckLimitsLimits{{Tag: "AB"}, {}, {Tag: "a", Size: size(0)}, {Tag: "a", Size: size(101)}} {
		want := "/tag must match the pattern ^[a-z]+$"
		if limits.Size != nil && *limits.Size == 0 {
			want = "/size must be at least 1"
		} else if limits.Size != nil {
			want = "/size must be at most 100"
		}
		if _, err := (sqlitedb.CheckLimitsQuery{Limits: limits}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "check_limits.sql: parameter :limits: "+want) {
			t.Errorf("%+v ran with %v, want %s", limits, err, want)
		}
		docs := []sqlitedb.CheckDocsDoc{{ID: 1, Doc: sqlitedb.CheckDocsDoc2{Tag: "a"}}, {ID: 2, Doc: sqlitedb.CheckDocsDoc2(limits)}}
		if _, err := (sqlitedb.CheckDocsQuery{Docs: docs}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "check_docs.sql: parameter :docs: row 2: member doc: "+want) {
			t.Errorf("%+v ran with %v, want %s", docs, err, want)
		}
	}
	// A nil list or map is an empty one, and a parameter left out has its schema's default.
	r, err := sqlitedb.CheckListsQuery{}.Run(ctx, db)
	if err != nil || !sameJSON(asText(r.Lists), `{"tags":[],"meta":{}}`) || asText(r.Mode) != `"all"` {
		t.Errorf("read %s %s %v", r.Lists, r.Mode, err)
	}
	if r, err := (sqlitedb.CheckListsQuery{Mode: ptr("one"), Lists: sqlitedb.CheckListsLists{Tags: []string{"a"}}}).Run(ctx, db); err != nil || !sameJSON(asText(r.Lists), `{"tags":["a"],"meta":{}}`) || asText(r.Mode) != `"one"` {
		t.Errorf("read %s %s %v", r.Lists, r.Mode, err)
	}
	long := sqlitedb.CheckDocsDoc{ID: 1, Doc: sqlitedb.CheckDocsDoc2{Tag: "a"}, Note: ptr("long")}
	if _, err := (sqlitedb.CheckDocsQuery{Docs: []sqlitedb.CheckDocsDoc{long}}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "row 1: member note: ") {
		t.Errorf("a long note ran with %v", err)
	}
}

func sameJSON(a, b string) bool {
	var x, y map[string]any
	if json.Unmarshal([]byte(a), &x) != nil || json.Unmarshal([]byte(b), &y) != nil || len(x) != len(y) {
		return false
	}
	return reflect.DeepEqual(x, y)
}
