package mysqlcheck

import (
	"database/sql"
	"math"
	"os"
	"testing"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqldb"
)

// TestMeters reads max, min and lag of integers, which MySQL sends as the column's type or as a BIGINT by how it runs
// the statement, at each type's limits: bound values go over its binary protocol, interpolated ones over its text one,
// and the greatest of an indexed column is read from the index alone.
func TestMeters(t *testing.T) {
	for _, params := range []string{"", "interpolateParams=true"} {
		db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), params))
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		for _, q := range []string{"delete from meters", "insert into meters values (2147483647, -32768, 4294967295, 18446744073709551615), (-2147483648, 32767, 0, 0)"} {
			if _, err := db.Exec(q); err != nil {
				t.Fatal(err)
			}
		}
		r, err := mysqldb.ReadMetersQuery{Least: math.MinInt32}.Run(t.Context(), db)
		if err != nil || r.N != 2 || *r.LastID != math.MaxInt32 || *r.FirstID != math.MinInt32 || *r.Room != 32767 || *r.Pulses != math.MaxUint32 || *r.Total != math.MaxUint64 || *r.Doc.Last != math.MaxInt32 || *r.Doc.Pulses != math.MaxUint32 {
			t.Errorf("%s: %+v %v", params, r, err)
		}
		rows, err := mysqldb.StepMetersQuery{Least: math.MinInt32}.Run(t.Context(), db)
		if err != nil || len(rows) != 2 || rows[0].BeforeID != nil || *rows[1].BeforeID != math.MinInt32 || *rows[1].BeforePulses != 0 {
			t.Errorf("%s: %+v %v", params, rows, err)
		}
		if m, err := (mysqldb.MostPulsesQuery{}).Run(t.Context(), db); err != nil || *m.Pulses != math.MaxUint32 {
			t.Errorf("%s: %+v %v", params, m, err)
		}
		if _, err := db.Exec("delete from meters"); err != nil {
			t.Fatal(err)
		}
		if r, err := (mysqldb.ReadMetersQuery{}).Run(t.Context(), db); err != nil || r.LastID != nil || r.Doc.Last != nil {
			t.Errorf("%s: of no rows, %+v %v", params, r, err)
		}
	}
}
