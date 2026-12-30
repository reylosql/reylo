package mattn

import (
	"errors"
	"path/filepath"
	"testing"

	"github.com/mattn/go-sqlite3"

	"github.com/reylosql/reylo/go/e2e/matrix"
	"github.com/reylosql/reylo/go/e2e/matrixdb/sqlite"
)

func TestSQLite(t *testing.T) {
	path := filepath.Join("..", "..", "matrixdb", "sqlite", matrix.Database("mattn")+".sqlite")
	matrix.Run(t, "sqlite", "sqlite-mattn", sqlite.Entries, map[string]func(t *testing.T) matrix.Conn{"mattn": func(t *testing.T) matrix.Conn {
		return matrix.SQL(t, "sqlite3", path, func(err error) bool { return errors.As(err, new(sqlite3.Error)) })
	}})
}
