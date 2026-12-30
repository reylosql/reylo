package ncruces

import (
	"errors"
	"path/filepath"
	"testing"

	"github.com/ncruces/go-sqlite3"
	_ "github.com/ncruces/go-sqlite3/driver"

	"github.com/reylosql/reylo/go/e2e/matrix"
	"github.com/reylosql/reylo/go/e2e/matrixdb/sqlite"
)

func TestSQLite(t *testing.T) {
	path := filepath.Join("..", "..", "matrixdb", "sqlite", matrix.Database("ncruces")+".sqlite")
	matrix.Run(t, "sqlite", "sqlite-ncruces", sqlite.Entries, map[string]func(t *testing.T) matrix.Conn{"ncruces": func(t *testing.T) matrix.Conn {
		return matrix.SQL(t, "sqlite3", path, func(err error) bool { return errors.As(err, new(*sqlite3.Error)) })
	}})
}
