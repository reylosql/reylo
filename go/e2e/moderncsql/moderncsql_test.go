package moderncsql

import (
	"testing"

	_ "modernc.org/sqlite"

	"github.com/reylosql/reylo/go/e2e/sqlitecheck"
)

func TestSQLite(t *testing.T) { sqlitecheck.Run(t, "sqlite") }
