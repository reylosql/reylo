package mysqlcheck

import (
	"database/sql"
	"math"
	"os"
	"reflect"
	"strings"
	"testing"

	"github.com/twpayne/go-geom"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqlcodecs"
	"github.com/reylosql/reylo/go/e2e/mysqldb"
	"github.com/reylosql/reylo/go/e2e/mysqlplain"
)

// TestPlain writes and reads decimals as float64, and dates and times as their text, whether the driver parses
// them or not.
func TestPlain(t *testing.T) {
	for _, params := range []string{"", "parseTime=true", "parseTime=true&loc=America%2FNew_York", "interpolateParams=true"} {
		t.Run(params, func(t *testing.T) {
			ctx := t.Context()
			db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), params))
			if err != nil {
				t.Fatal(err)
			}
			defer db.Close()
			if _, err := db.ExecContext(ctx, "truncate invoices"); err != nil {
				t.Fatal(err)
			}
			discount, paid, opened := 0.1, "2026-12-30", "2026-03-08 02:30:00.5"
			q := mysqlplain.InsertInvoiceQuery{ID: 1, Total: 1234.5, Discount: &discount, Due: "1000-01-01", Paid: &paid, SentAt: "2026-12-29 10:11:12.345678", OpenedAt: &opened, SeenAt: "2026-12-29 10:11:12"}
			if _, err := q.Run(ctx, db); err != nil {
				t.Fatal(err)
			}
			read := func(id int64) mysqlplain.InsertInvoiceQuery {
				t.Helper()
				r, err := mysqlplain.GetInvoiceQuery{ID: id}.Run(ctx, db)
				if err != nil || r == nil {
					t.Fatalf("%d: %v %v", id, r, err)
				}
				if r.Doc.Total != r.Total || r.Doc.Due != r.Due {
					t.Errorf("document %+v", r.Doc)
				}
				return mysqlplain.InsertInvoiceQuery{ID: 1, Total: r.Total, Discount: r.Discount, Due: r.Due, Paid: r.Paid, SentAt: r.SentAt, OpenedAt: r.OpenedAt, SeenAt: r.SeenAt}
			}
			if strings.Contains(params, "loc=") {
				// The driver has no 2:30 on the day New York skips it, and says so nowhere.
				q.OpenedAt = nil
				if _, err := db.ExecContext(ctx, "update invoices set opened_at = null"); err != nil {
					t.Fatal(err)
				}
			}
			if r := read(1); !reflect.DeepEqual(r, q) {
				t.Errorf("read %+v\nwrote %+v", r, q)
			}
			rows := []mysqlplain.InsertInvoicesInvoice{{ID: 2, Total: q.Total, Discount: q.Discount, Due: q.Due, SentAt: q.SentAt, SeenAt: q.SeenAt}}
			if _, err := (mysqlplain.InsertInvoicesQuery{Invoices: rows}).Run(ctx, db); err != nil {
				t.Fatal(err)
			}
			q.Paid, q.OpenedAt = nil, nil
			if r := read(2); !reflect.DeepEqual(r, q) {
				t.Errorf("read %+v\nwrote %+v", r, q)
			}
			// MySQL would read either as 0, and the times below as others.
			for want, change := range map[string]func(q *mysqlplain.InsertInvoiceQuery){
				`"Infinity" is no number`:                           func(q *mysqlplain.InsertInvoiceQuery) { q.Total = math.Inf(1) },
				`"2026-12-29T10:11:12+02:00" is no datetime's text`: func(q *mysqlplain.InsertInvoiceQuery) { q.SeenAt = "2026-12-29T10:11:12+02:00" },
				`"2026-12-29 10:11:12" is no date's text`:           func(q *mysqlplain.InsertInvoiceQuery) { q.Due = "2026-12-29 10:11:12" },
			} {
				bad := q
				change(&bad)
				if _, err := bad.Run(ctx, db); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%s: %v", want, err)
				}
			}
			member := rows[0]
			member.ID, member.SentAt = 3, "2026-12-31 23:59:59.9999999"
			if _, err := (mysqlplain.InsertInvoicesQuery{Invoices: []mysqlplain.InsertInvoicesInvoice{member}}).Run(ctx, db); err != nil {
				t.Fatal(err)
			}
			if r := read(3); r.SentAt != "2026-12-31 23:59:59.999999" {
				t.Errorf("read %+v", r)
			}
			// A decimal no float64 is, is an error and never the nearest one.
			if _, err := db.ExecContext(ctx, "update invoices set total = 123456789012345678.91 where id = 1"); err != nil {
				t.Fatal(err)
			}
			if r, err := (mysqlplain.GetInvoiceQuery{ID: 1}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "a float64 can't hold 123456789012345678.91 exactly") {
				t.Errorf("read %+v %v", r, err)
			}
		})
	}
}

// TestSkippedMidnight reads a date as its text where the driver's zone skips its midnight.
func TestSkippedMidnight(t *testing.T) {
	ctx := t.Context()
	db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), "parseTime=true&loc=America%2FHavana"))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.ExecContext(ctx, "truncate invoices"); err != nil {
		t.Fatal(err)
	}
	if _, err := (mysqlplain.InsertInvoiceQuery{ID: 1, Due: "2026-03-08", SentAt: "2026-12-29", SeenAt: "2026-12-29 10:11"}).Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	if r, err := (mysqlplain.GetInvoiceQuery{ID: 1}).Run(ctx, db); err != nil || r.Due != "2026-03-08" || r.SentAt != "2026-12-29 00:00:00" {
		t.Errorf("read %+v %v", r, err)
	}
}

// TestGeometry writes and reads geometries as MySQL's own bytes and as go-geom's.
func TestGeometry(t *testing.T) {
	ctx := t.Context()
	db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), ""))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.ExecContext(ctx, "truncate places"); err != nil {
		t.Fatal(err)
	}
	spot := geom.T(geom.NewPointFlat(geom.XY, []float64{13.4, 52.5}).SetSRID(4326))
	area := geom.T(geom.NewPolygonFlat(geom.XY, []float64{0, 0, 1, 0, 1, 1, 0, 0}, []int{8}))
	if _, err := (mysqlcodecs.InsertPlaceQuery{ID: 1, Spot: spot, Area: area}).Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	r, err := mysqlcodecs.GetPlaceQuery{ID: 1}.Run(ctx, db)
	if err != nil || !reflect.DeepEqual(r.Spot, spot) || !reflect.DeepEqual(r.Area, area) {
		t.Fatalf("read %+v %v", r, err)
	}
	b, err := mysqldb.GetPlaceQuery{ID: 1}.Run(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := (mysqldb.InsertPlaceQuery{ID: 2, Spot: b.Spot, Area: b.Area}).Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	if _, err := (mysqldb.InsertPlacesQuery{Places: []mysqldb.InsertPlacesPlace{{ID: 3, Spot: b.Spot, Area: b.Area}, {ID: 5, Spot: b.Spot}}}).Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	if _, err := (mysqlcodecs.InsertPlacesQuery{Places: []mysqlcodecs.InsertPlacesPlace{{ID: 4, Spot: r.Spot, Area: r.Area}, {ID: 6, Spot: r.Spot}}}).Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	// A geographic system's text has the latitude first, and the bytes the longitude.
	var spots, areas, none int
	if err := db.QueryRowContext(ctx, "select sum(st_astext(spot) = 'POINT(52.5 13.4)' and st_srid(spot) = 4326), sum(area = st_geomfromtext('POLYGON((0 0,1 0,1 1,0 0))')), sum(area is null) from places").Scan(&spots, &areas, &none); err != nil || spots != 6 || areas != 4 || none != 2 {
		t.Errorf("%d spots, %d areas and %d with none %v", spots, areas, none, err)
	}
	if r, err := (mysqlcodecs.GetPlaceQuery{ID: 6}).Run(ctx, db); err != nil || r.Area != nil {
		t.Errorf("read %+v %v", r, err)
	}
	if _, err := (mysqlcodecs.InsertPlaceQuery{ID: 8, Spot: spot, Area: geom.NewGeometryCollection()}).Run(ctx, db); err != nil {
		t.Error(err)
	}
	if _, err := (mysqlcodecs.InsertPlaceQuery{ID: 9, Spot: spot, Area: (*geom.Polygon)(nil)}).Run(ctx, db); err != nil {
		t.Error(err)
	}
	for want, spot := range map[string]geom.T{"SRID": geom.NewPointFlat(geom.XY, []float64{1, 2}), "-1 is no SRID of MySQL's": geom.NewPointFlat(geom.XY, []float64{1, 2}).SetSRID(-1), "holds no geometry": geom.NewPointFlat(geom.XYZ, []float64{1, 2, 3}).SetSRID(4326), "it is null, and the statement takes no null for it": nil} {
		if _, err := (mysqlcodecs.InsertPlaceQuery{ID: 7, Spot: spot}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%v: %v", spot, err)
		}
	}
}
