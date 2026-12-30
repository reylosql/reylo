package modernc

import (
	"errors"
	"path/filepath"
	"testing"

	"modernc.org/sqlite"

	"github.com/reylosql/reylo/go/e2e/matrix"
	matrixdb "github.com/reylosql/reylo/go/e2e/matrixdb/sqlite"
)

func TestSQLite(t *testing.T) {
	path := filepath.Join("..", "..", "matrixdb", "sqlite", matrix.Database("modernc")+".sqlite")
	matrix.Run(t, "sqlite", "sqlite-modernc", matrixdb.Entries, map[string]func(t *testing.T) matrix.Conn{"modernc": func(t *testing.T) matrix.Conn {
		return matrix.SQL(t, "sqlite", path, func(err error) bool { return errors.As(err, new(*sqlite.Error)) })
	}})
}
