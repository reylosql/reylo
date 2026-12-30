package mysqlcheck

import (
	"database/sql"
	"encoding/json"
	"os"
	"reflect"
	"strings"
	"testing"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqldb"
)

// TestChecks holds a JSON parameter to the schema its cast writes, which the database doesn't check, and fills in the
// schema's defaults.
func TestChecks(t *testing.T) {
	for _, options := range []string{"", "interpolateParams=true"} {
		t.Run(options, func(t *testing.T) {
			ctx := t.Context()
			conn, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), options))
			if err != nil {
				t.Fatal(err)
			}
			defer conn.Close()
			size := func(n mysqldb.JSONInt) *mysqldb.JSONInt { return &n }
			for want, limits := range map[string]mysqldb.CheckLimitsLimits{`{"tag":"ab","size":20}`: {Tag: "ab"}, `{"tag":"z","size":100}`: {Tag: "z", Size: size(100)}} {
				r, err := mysqldb.CheckLimitsQuery{Limits: limits}.Run(ctx, conn)
				if err != nil || !sameJSON(string(r.Limits), want) {
					t.Errorf("read %s %v, not %s", r.Limits, err, want)
				}
				rows, err := mysqldb.CheckDocsQuery{Docs: []mysqldb.CheckDocsDoc{{ID: 1, Doc: mysqldb.CheckDocsDoc2(limits)}, {ID: 2, Doc: mysqldb.CheckDocsDoc2(limits), Note: ptr("éàü")}}}.Run(ctx, conn)
				if err != nil || len(rows) != 2 || !sameJSON(string(rows[1].Doc), want) {
					t.Errorf("read %+v %v, not %s twice", rows, err, want)
				}
			}
			for _, limits := range []mysqldb.CheckLimitsLimits{{Tag: "AB"}, {}, {Tag: "a", Size: size(0)}, {Tag: "a", Size: size(101)}} {
				want := "/tag must match the pattern ^[a-z]+$"
				if limits.Size != nil && *limits.Size == 0 {
					want = "/size must be at least 1"
				} else if limits.Size != nil {
					want = "/size must be at most 100"
				}
				if _, err := (mysqldb.CheckLimitsQuery{Limits: limits}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "check_limits.sql: parameter :limits: "+want) {
					t.Errorf("%+v ran with %v, want %s", limits, err, want)
				}
				docs := []mysqldb.CheckDocsDoc{{ID: 1, Doc: mysqldb.CheckDocsDoc2{Tag: "a"}}, {ID: 2, Doc: mysqldb.CheckDocsDoc2(limits)}}
				if _, err := (mysqldb.CheckDocsQuery{Docs: docs}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "check_docs.sql: parameter :docs: row 2: member doc: "+want) {
					t.Errorf("%+v ran with %v, want %s", docs, err, want)
				}
			}
			// A nil list or map is an empty one, and a parameter left out has its schema's default.
			r, err := mysqldb.CheckListsQuery{}.Run(ctx, conn)
			if err != nil || !sameJSON(string(r.Lists), `{"tags":[],"meta":{}}`) || string(r.Mode) != `"all"` {
				t.Errorf("read %s %s %v", r.Lists, r.Mode, err)
			}
			if r, err := (mysqldb.CheckListsQuery{Mode: ptr("one"), Lists: mysqldb.CheckListsLists{Tags: []string{"a"}}}).Run(ctx, conn); err != nil || !sameJSON(string(r.Lists), `{"tags":["a"],"meta":{}}`) || string(r.Mode) != `"one"` {
				t.Errorf("read %s %s %v", r.Lists, r.Mode, err)
			}
			long := mysqldb.CheckDocsDoc{ID: 1, Doc: mysqldb.CheckDocsDoc2{Tag: "a"}, Note: ptr("long")}
			if _, err := (mysqldb.CheckDocsQuery{Docs: []mysqldb.CheckDocsDoc{long}}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "row 1: member note: ") {
				t.Errorf("a long note ran with %v", err)
			}
		})
	}
}

func sameJSON(a, b string) bool {
	var x, y map[string]any
	if json.Unmarshal([]byte(a), &x) != nil || json.Unmarshal([]byte(b), &y) != nil || len(x) != len(y) {
		return false
	}
	return reflect.DeepEqual(x, y)
}
