package clickhousecheck

import (
	"context"
	"math"
	"math/big"
	"net/netip"
	"reflect"
	"testing"
	"time"

	"github.com/paulmach/orb"
	"github.com/reylosql/reylo/go/e2e/clickhousedb"
	"github.com/shopspring/decimal"
)

// TestPlaces reads and writes geometries, tuples, variants and lists of them.
func TestPlaces(t *testing.T) {
	for _, proto := range []string{"native", "http"} {
		t.Run(proto, func(t *testing.T) {
			db := open(t, proto, nil)
			ctx := context.Background()
			if err := db.Exec(ctx, "truncate table orders"); err != nil {
				t.Fatal(err)
			}
			for i, either := range []*string{nil, ptr("it's"), ptr("7")} {
				q := clickhousedb.InsertPlaceQuery{ID: uint64(i), Spot: orb.Point{0.1, -1e300}, Extra: clickhousedb.InsertPlaceExtra{X1: 255, X2: "q'\\"}, Either: either}
				if err := q.Run(ctx, db); err != nil {
					t.Fatal(err)
				}
			}
			if err := db.Exec(ctx, "insert into orders (id, either) select 3, 18446744073709551615::UInt64::Variant(UInt64, String)"); err != nil {
				t.Fatal(err)
			}
			rows, err := clickhousedb.OrderPlacesQuery{}.Run(ctx, db)
			if err != nil || len(rows) != 4 {
				t.Fatal(rows, err)
			}
			r := rows[1]
			if r.Spot != (orb.Point{0.1, -1e300}) || r.Extra.X1 != 255 || r.Extra.X2 != "q'\\" || r.Either == nil || *r.Either.String != "it's" || len(r.Pairs) != 2 || r.Pairs[1].X2 != "b" || r.Area[0][1] != (orb.Point{3, 4}) || r.Areas[0][0][0] != (orb.Point{1, 2}) || r.Spots[0] != r.Spot {
				t.Errorf("%+v", r)
			}
			if rows[0].Either != nil || rows[3].Either == nil || *rows[3].Either.UInt64 != math.MaxUint64 || rows[3].Either.String != nil {
				t.Errorf("variants %+v %+v", rows[0].Either, rows[3].Either)
			}
			day := time.Date(2026, 1, 2, 0, 0, 0, 0, time.UTC)
			ip := netip.MustParseAddr("1.2.3.4")
			q := clickhousedb.EchoPlacesQuery{
				Area: orb.Polygon{{{1, 2}, {3.5, -4}}, {}}, Areas: orb.MultiPolygon{{{{1, 2}}}}, Edge: orb.Ring{},
				Pairs: []clickhousedb.EchoPlacesPair{{X1: 1, X2: ptr("a,b")}, {X1: 2}},
				Named: [][]clickhousedb.EchoPlacesNamed{{{A: 1, BC: clickhousedb.EchoPlacesBC{D: day, E: []decimal.Decimal{decimal.RequireFromString("-1.25")}}}}, {}},
				Days:  []*time.Time{&day, nil}, Maps: map[uint8][]*netip.Addr{1: {&ip, nil}, 2: {}}, Wide: []*big.Int{big.NewInt(-5)},
			}
			e, err := q.Run(ctx, db)
			if err != nil {
				t.Fatal(err)
			}
			if !reflect.DeepEqual(e.Area, q.Area) || !reflect.DeepEqual(e.Areas, q.Areas) || len(e.Edge) != 0 || *e.Pairs[0].X2 != "a,b" || e.Pairs[1].X2 != nil || len(e.Named) != 2 || !e.Named[0][0].BC.D.Equal(day) || e.Named[0][0].BC.E[0].String() != "-1.25" || !e.Days[0].Equal(day) || e.Days[1] != nil || *e.Maps[1][0] != ip || e.Maps[1][1] != nil || len(e.Maps[2]) != 0 || e.Wide[0].Int64() != -5 {
				t.Errorf("%+v", e)
			}
		})
	}
}
