package mssqlcheck

import (
	"database/sql"
	"os"
	"strings"
	"testing"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mssqldb"
)

// TestChecks holds a JSON parameter to the schema its cast writes, which the database doesn't check, and fills in the
// schema's defaults.
func TestChecks(t *testing.T) {
	ctx := t.Context()
	db, err := sql.Open("sqlserver", dsn.SQLServer(os.Getenv("SQLSERVER_URL")))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if r, err := (mssqldb.CheckLimitsQuery{Limits: mssqldb.CheckLimitsLimits{Tag: "ab"}}).Run(ctx, db); err != nil || r.Limits == nil || !strings.Contains(*r.Limits, `"size":20`) || !strings.Contains(*r.Limits, `"tag":"ab"`) {
		t.Errorf("read %v %v", r.Limits, err)
	}
	if _, err := (mssqldb.CheckLimitsQuery{Limits: mssqldb.CheckLimitsLimits{Tag: "AB"}}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "check_limits.sql: parameter :limits: /tag must match ") {
		t.Errorf("a tag its pattern refuses ran with %v", err)
	}
}
