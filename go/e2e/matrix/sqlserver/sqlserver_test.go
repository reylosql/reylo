package sqlserver

import (
	"errors"
	"net/url"
	"os"
	"testing"

	mssql "github.com/microsoft/go-mssqldb"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/matrix"
	"github.com/reylosql/reylo/go/e2e/matrixdb/sqlserver"
)

func TestSQLServer(t *testing.T) {
	matrix.Run(t, "sqlserver", "sqlserver", sqlserver.Entries, map[string]func(t *testing.T) matrix.Conn{"declared": func(t *testing.T) matrix.Conn {
		u, err := url.Parse(os.Getenv("REYLO_TEST_SQLSERVER"))
		if err != nil {
			t.Fatal(err)
		}
		u.Path = "/" + matrix.Database("declared")
		return matrix.SQL(t, "sqlserver", dsn.SQLServer(u.String()), func(err error) bool { return errors.As(err, new(mssql.Error)) })
	}})
}
