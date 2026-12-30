package mysqlcheck

import (
	"database/sql"
	"os"
	"strings"
	"testing"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqldb"
)

// TestDefaults leaves members out of a row for their columns' defaults, on a statement written again without them,
// the same ones in every row.
func TestDefaults(t *testing.T) {
	for _, params := range []string{"", "interpolateParams=true"} {
		t.Run(params, func(t *testing.T) {
			db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), params))
			if err != nil {
				t.Fatal(err)
			}
			defer db.Close()
			conn, err := db.Conn(t.Context())
			if err != nil {
				t.Fatal(err)
			}
			tx, err := conn.BeginTx(t.Context(), nil)
			if err != nil {
				t.Fatal(err)
			}
			defer tx.Rollback()
			stored := func(email string) (row string) {
				if err := tx.QueryRow("select concat_ws(' ', name, ifnull(bio, '-'), role, active, balance) from users where email = ?", email).Scan(&row); err != nil {
					t.Fatal(err)
				}
				return row
			}
			type user = mysqldb.InsertUsersDefaultsUser
			admin, no, five := mysqldb.InsertUsersDefaultsRole("admin"), false, "5.00"
			for name, c := range map[string]struct {
				users []user
				want  string // of the last row
				fails string
			}{
				"every one left out":   {[]user{{Email: "d1@x", Name: "A"}, {Email: "d2@x", Name: "B"}}, "B - member 1 0.00", ""},
				"none left out":        {[]user{{Email: "d3@x", Name: "C", Role: &admin, Active: &no, Balance: &five}}, "C - admin 0 5.00", ""},
				"the one in between":   {[]user{{Email: "d4@x", Name: "D", Role: &admin, Balance: &five}, {Email: "d5@x", Name: "E", Role: &admin, Balance: &five}}, "E - admin 1 5.00", ""},
				"no row":               {nil, "", ""},
				"left out of a second": {[]user{{Email: "d6@x", Name: "F", Role: &admin}, {Email: "d7@x", Name: "G"}}, "", "insert_users_defaults.sql: parameter :users: row 2 leaves out role, and row 1 gives it: "},
				"given in a third":     {[]user{{Email: "d8@x", Name: "H"}, {Email: "d9@x", Name: "I"}, {Email: "da@x", Name: "J", Active: &no}}, "", "row 3 gives active, and row 1 leaves it out: "},
			} {
				n, err := mysqldb.InsertUsersDefaultsQuery{Users: c.users}.Run(t.Context(), tx)
				if c.fails != "" {
					if err == nil || !strings.Contains(err.Error(), c.fails) {
						t.Errorf("%s: %v", name, err)
					}
					continue
				}
				if err != nil || int(n) != len(c.users) {
					t.Errorf("%s: %d %v", name, n, err)
				} else if n > 0 && stored(c.users[n-1].Email) != c.want {
					t.Errorf("%s: stored %s, not %s", name, stored(c.users[n-1].Email), c.want)
				}
			}
			// One row, and the parameter of an upsert, whose clause after the lists stays as it is.
			for _, c := range []struct {
				user mysqldb.PutUserUser
				want string
			}{{mysqldb.PutUserUser{Email: "p@x", Name: "K", Role: (*mysqldb.PutUserRole)(&admin)}, "K - admin 1 0.00"}, {mysqldb.PutUserUser{Email: "p@x", Name: "L"}, "L - admin 1 0.00"}, {mysqldb.PutUserUser{Email: "q@x", Name: "M"}, "M - member 1 0.00"}} {
				if _, err := (mysqldb.PutUserQuery{User: c.user}).Run(t.Context(), tx); err != nil || stored(c.user.Email) != c.want {
					t.Errorf("%+v: %v, stored %s", c.user, err, stored(c.user.Email))
				}
			}
		})
	}
}
