package mattnsql

import (
	"testing"

	_ "github.com/mattn/go-sqlite3"

	"github.com/reylosql/reylo/go/e2e/sqlitecheck"
)

func TestSQLite(t *testing.T) { sqlitecheck.Run(t, "sqlite3") }
