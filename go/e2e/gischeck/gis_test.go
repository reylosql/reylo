// Package gischeck runs the code generated for PostGIS's types.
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
			// The EWKB of a geometry, as PostGIS writes its text.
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
			one := gisdb.InsertPlaceQuery{ID: 1, Name: "one", Spot: ewkb("SRID=4326;POINT(13.4 52.5)"), Area: ewkb("SRID=4326;POLYGON((0 0,1 0,1 1,0 0))"), Stops: [][]byte{ewkb("SRID=4326;POINT(1 2)"), ewkb("SRID=4326;POINT(3 4)")}}
			if _, err := one.Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			r, err := gisdb.GetPlaceQuery{ID: 1}.Run(ctx, conn)
			if err != nil || !bytes.Equal(r.Spot, one.Spot) || !bytes.Equal(r.Area, one.Area) || !reflect.DeepEqual(r.Stops, one.Stops) {
				t.Fatalf("read %+v %v", r, err)
			}
			// What it read goes back in, as parameters and as members of a row.
			if _, err := (gisdb.InsertPlaceQuery{ID: 2, Name: "two", Spot: r.Spot, Area: r.Area, Stops: r.Stops}).Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			if _, err := (gisdb.InsertPlacesQuery{Places: []gisdb.InsertPlacesPlace{{ID: 3, Name: "three", Spot: r.Spot, Area: r.Area, Stops: r.Stops}, {ID: 4, Spot: r.Spot}}}).Run(ctx, conn); err != nil {
				t.Fatal(err)
			}
			var same, bare int
			if err := conn.QueryRow(ctx, "select count(*) filter (where st_asewkb(p.spot) = st_asewkb(o.spot) and p.area::text = o.area::text and p.stops::text = o.stops::text), count(*) filter (where p.area is null and p.stops = '{}') from places p, places o where o.id = 1").Scan(&same, &bare); err != nil || same != 3 || bare != 1 {
				t.Errorf("%d places alike and %d with no area %v", same, bare, err)
			}
			if r, err := (gisdb.GetPlaceQuery{ID: 4}).Run(ctx, conn); err != nil || r.Area != nil || r.Stops == nil || len(r.Stops) != 0 {
				t.Errorf("read %+v %v", r, err)
			}
			near, err := gisdb.PlacesNearQuery{At: ewkb("SRID=4326;POINT(13.4 52.501)"), Within: 1000}.Run(ctx, conn)
			if err != nil || len(near) != 4 || math.Abs(*near[0].Meters-111) > 1 {
				t.Errorf("near %+v %v", near, err)
			}
			// A geometry of another reference system, bytes that are none, and nil are errors.
			for want, spot := range map[string][]byte{"does not match column SRID": ewkb("SRID=3857;POINT(1 2)"), "WKB structure": {1, 2}, "of no bytes": nil} {
				if _, err := (gisdb.InsertPlaceQuery{ID: 5, Spot: spot}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%x: %v", spot, err)
				}
			}
			for want, p := range map[string]gisdb.InsertPlacesPlace{"member spot: reylo: a geometry of no bytes": {ID: 5}, "member stops: element 1: reylo: a geometry of no bytes": {ID: 5, Spot: r.Spot, Stops: [][]byte{{}}}} {
				if _, err := (gisdb.InsertPlacesQuery{Places: []gisdb.InsertPlacesPlace{p}}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), want) {
					t.Errorf("%v, not %s", err, want)
				}
			}
			if _, err := conn.Exec(ctx, "update places set stops = array[array[spot]] where id = 4"); err != nil {
				t.Fatal(err)
			}
			if r, err := (gisdb.GetPlaceQuery{ID: 4}).Run(ctx, conn); err == nil || !strings.Contains(err.Error(), "dimensions") {
				t.Errorf("read %+v %v", r, err)
			}
		})
	}
}
