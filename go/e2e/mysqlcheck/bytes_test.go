package mysqlcheck

import (
	"database/sql"
	"os"
	"testing"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/mysqldb"
)

// TestBytesInJSON reads bytes in a document as their column has them, where MySQL writes them in base64 and where it
// writes the text a coalesce picked as it is.
func TestBytesInJSON(t *testing.T) {
	db, err := sql.Open("mysql", dsn.MySQL(os.Getenv("MYSQL_URL"), ""))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	tx, err := db.BeginTx(t.Context(), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	for email, avatar := range map[string][]byte{"é@x": nil, "code@x": {0, 0xff, 'a'}, "long@x": make([]byte, 300)} {
		added, err := tx.Exec("insert into users (email, name, avatar) values (?, 'B', ?)", email, avatar)
		if err != nil {
			t.Fatal(err)
		}
		id, _ := added.LastInsertId()
		want := string(avatar)
		if avatar == nil {
			want = email
		}
		r, err := mysqldb.JSONBytesQuery{ID: uint64(id)}.Run(t.Context(), tx)
		if err != nil || r == nil || string(r.Code) != want || string(r.Doc.Code) != want {
			t.Errorf("%s: read %+v %v", email, r, err)
		}
	}
}
