// Package gischeck runs the code generated for PostGIS's types, as their own bytes and as go-geom's.
package gischeck

import (
	"bytes"
	"context"
	"encoding/hex"
	"math"
	"os"
	"reflect"
	"strings"
	"testing"

	"github.com/jackc/pgx/v5"
	"github.com/twpayne/go-geom"

	"github.com/reylosql/reylo/go/e2e/giscodecs"
	"github.com/reylosql/reylo/go/e2e/gisdb"
)

func TestPostGIS(t *testing.T) {
	for name, mode := range map[string]pgx.QueryExecMode{"cached": pgx.QueryExecModeCacheStatement, "exec": pgx.QueryExecModeExec, "simple": pgx.QueryExecModeSimpleProtocol} {
		t.Run(name, func(t *testing.T) {
			ctx := t.Context()
			config, err := pgx.ParseConfig(os.Getenv("PG_GIS_URL"))
			if err != nil {
				t.Fatal(err)
			}
			config.DefaultQueryExecMode = mode
			conn, err := pgx.ConnectConfig(ctx, config)
			if err != nil {
				t.Fatal(err)
			}
			defer conn.Close(context.Background())
			if _, err := conn.Exec(ctx, "truncate places"); err != nil {
				t.Fatal(err)
			}
			ewkb := func(ewkt string) []byte {
				var text string
				if err := conn.QueryRow(ctx, "select $1::text::geometry::text", ewkt).Scan(&text); err != nil {
					t.Fatal(err)
				}
				b, err := hex.DecodeString(text)
				if err != nil {
					t.Fatal(err)
				}
				return b
			}
			point := func(lng, lat float64) geom.T {
				return geom.NewPointFlat(geom.XY, []float64{lng, lat}).SetSRID(4326)
			}
			spot := point(13.4, 52.5)
			area := geom.T(geom.NewPolygonFlat(geom.XY, []float64{0, 0, 1, 0, 1, 1, 0, 0}, []int{8}).SetSRID(4326))
			q := giscodecs.InsertPlaceQuery{ID: 1, Name: "one", Spot: spot, Area: area, Stops: []geom.T{point(1, 2), point(3, 4)}}
			if _, err := q.Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			r, err := giscodecs.GetPlaceQuery{ID: 1}.Run(ctx, conn)
			if err != nil || !reflect.DeepEqual(r.Spot, spot) || !reflect.DeepEqual(r.Area, area) || !reflect.DeepEqual(r.Stops, q.Stops) {
				t.Fatalf("read %+v %v", r, err)
			}
			b, err := gisdb.GetPlaceQuery{ID: 1}.Run(ctx, conn)
			if err != nil || len(b.Stops) != 2 {
				t.Fatalf("read %+v %v", b, err)
			}
			// What each read goes back in, as parameters and as members of a row.
			if _, err := (gisdb.InsertPlaceQuery{ID: 2, Name: "two", Spot: b.Spot, Area: b.Area, Stops: b.Stops}).Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			if _, err := (gisdb.InsertPlacesQuery{Places: []gisdb.InsertPlacesPlace{{ID: 3, Name: "three", Spot: b.Spot, Area: b.Area, Stops: b.Stops}, {ID: 5, Spot: b.Spot}}}).Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			if _, err := (giscodecs.InsertPlacesQuery{Places: []giscodecs.InsertPlacesPlace{{ID: 4, Name: "four", Spot: r.Spot, Area: r.Area, Stops: r.Stops}, {ID: 6, Spot: r.Spot}}}).Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			var same, bare int
			if err := conn.QueryRow(ctx, "select count(*) filter (where st_asewkb(p.spot) = st_asewkb(o.spot) and p.area::text = o.area::text and p.stops::text = o.stops::text), count(*) filter (where p.area is null and p.stops = '{}') from places p, places o where o.id = 1").Scan(&same, &bare); err != nil || same != 4 || bare != 2 {
				t.Errorf("%d places alike and %d with no area %v", same, bare, err)
			}
			if r, err := (giscodecs.GetPlaceQuery{ID: 6}).Run(ctx, conn); err != nil || r.Area != nil || r.Stops == nil || len(r.Stops) != 0 {
				t.Errorf("read %+v %v", r, err)
			}
			if b, err := (gisdb.GetPlaceQuery{ID: 5}).Run(ctx, conn); err != nil || b.Area != nil || bytes.Equal(b.Spot, nil) {
				t.Errorf("read %+v %v", b, err)
			}
			near, err := giscodecs.PlacesNearQuery{At: point(13.4, 52.501), Within: 1000}.Run(ctx, conn)
			if err != nil || len(near) != 6 || math.Abs(*near[0].Meters-111) > 1 {
				t.Errorf("near %+v %v", near, err)
			}
			// One with no SRID takes its column's. One with another, and a null, are errors.
			if _, err := (giscodecs.InsertPlaceQuery{ID: 8, Spot: geom.NewPointFlat(geom.XY, []float64{1, 2})}).Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			if r, err := (giscodecs.GetPlaceQuery{ID: 8}).Run(ctx, conn); err != nil || !reflect.DeepEqual(r.Spot, point(1, 2)) {
				t.Errorf("read %+v %v", r, err)
			}
			for want, spot := range map[string]geom.T{"does not match column SRID": geom.NewPointFlat(geom.XY, []float64{1, 2}).SetSRID(3857), "-1 is no SRID of PostGIS's": geom.NewPointFlat(geom.XY, []float64{1, 2}).SetSRID(-1), "it is null, and the statement takes no null for it": nil} {
				if _, err := (giscodecs.InsertPlaceQuery{ID: 7, Spot: spot}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%v: %v", spot, err)
				}
			}
			// A geometry of another reference system, bytes that are none, and nil are errors.
			for want, spot := range map[string][]byte{"does not match column SRID": ewkb("SRID=3857;POINT(1 2)"), "WKB structure": {1, 2}, "of no bytes": nil} {
				if _, err := (gisdb.InsertPlaceQuery{ID: 5, Spot: spot}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%x: %v", spot, err)
				}
			}
			// A latitude where the longitude goes, which PostGIS makes another point.
			swapped := geom.NewPolygonFlat(geom.XY, []float64{48.85, 122.3, 48.86, 122.3, 48.86, 122.4, 48.85, 122.3}, []int{8}).SetSRID(4326)
			if _, err := (giscodecs.InsertPlaceQuery{ID: 7, Spot: spot, Area: swapped}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "parameter :area: it goes from 48.85 122.3 to 48.86 122.4, and a geography's longitude") {
				t.Errorf("a latitude of 122.3: %v", err)
			}
			inside := geom.NewGeometryCollection().MustPush(geom.NewGeometryCollection().MustPush(swapped)).SetSRID(4326)
			if _, err := (giscodecs.InsertPlaceQuery{ID: 7, Spot: spot, Area: inside}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "parameter :area: it goes from 48.85 122.3") {
				t.Errorf("a latitude of 122.3 in a collection's collection: %v", err)
			}
			// A nil pointer in the interface is a null too.
			if _, err := (giscodecs.InsertPlaceQuery{ID: 9, Spot: spot, Area: (*geom.Polygon)(nil)}).Run(ctx, conn); err != nil {
				t.Error(err)
			}
			for want, p := range map[string]gisdb.InsertPlacesPlace{"member spot: a geometry of no bytes": {ID: 5}, "member stops: element 1: a geometry of no bytes": {ID: 5, Spot: b.Spot, Stops: [][]byte{{}}}} {
				if _, err := (gisdb.InsertPlacesQuery{Places: []gisdb.InsertPlacesPlace{p}}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%v, not %s", err, want)
				}
			}
			if _, err := conn.Exec(ctx, "update places set stops = array[array[spot]] where id = 9"); err != nil {
				t.Fatal(err)
			}
			if r, err := (giscodecs.GetPlaceQuery{ID: 9}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "dimensions") {
				t.Errorf("read %+v %v", r, err)
			}
			if _, err := (giscodecs.InsertPlacesQuery{Places: []giscodecs.InsertPlacesPlace{{ID: 7}}}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "row 1: member spot: it is null, and the statement takes no null for it") {
				t.Error(err)
			}
		})
	}
}
