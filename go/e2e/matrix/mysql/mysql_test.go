package mysql

import (
	"errors"
	"net/url"
	"os"
	"testing"

	driver "github.com/go-sql-driver/mysql"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/matrix"
	"github.com/reylosql/reylo/go/e2e/matrixdb/mysql"
)

// TestMySQL runs the matrix as the driver gives a time: its text, or a time.Time in the zone a DSN names; and with
// the parameters written into the statement, as a program behind a proxy that prepares nothing has it.
func TestMySQL(t *testing.T) {
	// The server run.sh had the code written on.
	server := os.Getenv("REYLO_TEST_MYSQL_9")
	if server == "" {
		server = os.Getenv("REYLO_TEST_MYSQL")
	}
	modes := map[string]func(t *testing.T) matrix.Conn{}
	for name, options := range map[string]string{"text": "", "parsed": "parseTime=true&loc=America%2FNew_York", "interpolated": "interpolateParams=true"} {
		modes[name] = func(t *testing.T) matrix.Conn {
			u, err := url.Parse(server)
			if err != nil {
				t.Fatal(err)
			}
			u.Path = "/" + matrix.Database(name)
			return matrix.SQL(t, "mysql", dsn.MySQL(u.String(), options), func(err error) bool { return errors.As(err, new(*driver.MySQLError)) })
		}
	}
	matrix.Run(t, "mysql", "mysql", mysql.Entries, modes)
}
