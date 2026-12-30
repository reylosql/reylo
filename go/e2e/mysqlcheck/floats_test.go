package mysqlcheck

import (
	"database/sql"
	"math"
	"math/rand/v2"
	"os"
	"strings"
	"testing"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqldb"
)

// TestFloats sends floats of 16 and 17 digits in rows, of which MySQL reads one in ten from a JSON number as another.
func TestFloats(t *testing.T) {
	random := rand.New(rand.NewPCG(1, 2))
	rows := []mysqldb.EchoFloatsFloat{{X: 0.9073038322028689}, {X: math.MaxFloat64}, {X: math.SmallestNonzeroFloat64 * (1 << 52)}, {X: math.Copysign(0, -1)}}
	for i := range 2000 {
		y := random.Float32()
		rows = append(rows, mysqldb.EchoFloatsFloat{X: random.NormFloat64() * math.Pow10(i%40-20), Y: &y})
	}
	for i := range rows {
		rows[i].ID = int32(i)
	}
	// Over the driver's text protocol MySQL writes a FLOAT with six digits, so its floats are read over the binary one.
	for _, params := range []string{"", "interpolateParams=true"} {
		db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), params))
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		got, err := mysqldb.EchoFloatsQuery{Floats: rows}.Run(t.Context(), db)
		if err != nil || len(got) != len(rows) {
			t.Fatalf("%s: %d rows, %v", params, len(got), err)
		}
		wrong := 0
		for i, r := range got {
			if x := *r.X; math.Float64bits(x) != math.Float64bits(rows[i].X) || params == "" && r.Y != nil && *r.Y != *rows[i].Y {
				wrong++
			}
		}
		if wrong > 0 {
			t.Errorf("%s: %d of %d floats came back as another", params, wrong, len(rows))
		}
		if _, err := (mysqldb.EchoFloatsQuery{Floats: []mysqldb.EchoFloatsFloat{{X: math.Inf(1)}}}).Run(t.Context(), db); err == nil || !strings.Contains(err.Error(), "member x: MySQL holds no +Inf") {
			t.Error(err)
		}
	}
}
