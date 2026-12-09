package ncrucessql

import (
	"testing"

	_ "github.com/ncruces/go-sqlite3/driver"

	"github.com/reylosql/reylo/go/e2e/sqlitecheck"
)

func TestSQLite(t *testing.T) { sqlitecheck.Run(t, "sqlite3") }
