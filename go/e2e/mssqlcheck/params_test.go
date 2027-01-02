package mssqlcheck

import (
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/reylosql/reylo/go/e2e/mssqldb"
)

// TestVarCharKeys gives a varchar key text past ASCII. As an nvarchar, æther would equal aether too under the
// database's collation, SQL Server's default.
func TestVarCharKeys(t *testing.T) {
	ctx, db := t.Context(), open(t)
	if _, err := db.ExecContext(ctx, "delete from codes"); err != nil {
		t.Fatal(err)
	}
	add := func(code string) {
		t.Helper()
		if _, err := (mssqldb.AddCodeQuery{Code: code}).Run(ctx, db); err != nil {
			t.Fatal(err)
		}
	}
	for _, code := range []string{"aether", "æther", "strasse", "straße"} {
		add(code)
	}
	for _, code := range []string{"æther", "straße"} {
		if n, err := (mssqldb.DeleteCodeQuery{Code: code}).Run(ctx, db); err != nil || n != 1 {
			t.Errorf("deleting %s deleted %d %v", code, n, err)
		}
	}
	// A search takes a varchar whatever its column, unless its text around the parameter is an nvarchar's.
	if _, err := db.ExecContext(ctx, "insert into users (email, name) values (N'li@example.com', N'王李明'), (N'jose@example.com', N'José')"); err != nil {
		t.Fatal(err)
	}
	defer db.ExecContext(ctx, "delete from users where email in ('li@example.com', 'jose@example.com')")
	for _, q := range []string{"李", "sé"} {
		if rows, err := (mssqldb.SearchNamesQuery{Q: q}).Run(ctx, db); err != nil || len(rows) != 1 {
			t.Errorf("names with %s: %+v %v", q, rows, err)
		}
	}
	rows, err := db.QueryContext(ctx, "select code from codes order by code")
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	var left []string
	for rows.Next() {
		var code string
		if err := rows.Scan(&code); err != nil {
			t.Fatal(err)
		}
		left = append(left, code)
	}
	if !slices.Equal(left, []string{"aether", "strasse"}) {
		t.Errorf("left %q", left)
	}
	// SQL Server would write a ? for the first, and an L for the second.
	for _, code := range []string{"李", "Łódź", "a\xff"} {
		if r, err := (mssqldb.AddCodeQuery{Code: code}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "add_code.sql: parameter :code: it has the character ") {
			t.Errorf("%q was added: %+v %v", code, r, err)
		}
	}
}

// TestVarCharText appends to a long varchar(8000), which an nvarchar would cut at 4000 characters, and looks for a char
// by a pattern, which would count its padding.
func TestVarCharText(t *testing.T) {
	ctx, db := t.Context(), open(t)
	if _, err := db.ExecContext(ctx, "delete from codes"); err != nil {
		t.Fatal(err)
	}
	q := mssqldb.InsertCodeQuery{Code: "long"}
	body, tag := strings.Repeat("é", 5000), "é"
	q.Body, q.Tag = &body, &tag
	r, err := q.Run(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	if n, err := (mssqldb.AppendBodyQuery{ID: r.ID, More: "é€"}).Run(ctx, db); err != nil || n != 1 {
		t.Fatalf("appended to %d %v", n, err)
	}
	var held string
	if err := db.QueryRowContext(ctx, "select body from codes where id = @p1", r.ID).Scan(&held); err != nil || held != body+"é€" {
		t.Errorf("the body holds %d bytes %v", len(held), err)
	}
	if rows, err := (mssqldb.CodesLikeQuery{Tag: "é"}).Run(ctx, db); err != nil || len(rows) != 1 {
		t.Errorf("tagged é: %+v %v", rows, err)
	}
}

// TestText refuses text go-mssqldb would send as other text.
func TestText(t *testing.T) {
	ctx, db := t.Context(), open(t)
	_, err := mssqldb.InsertUserQuery{Email: "a\xff@example.com", Name: "a", Balance: "0"}.Run(ctx, db)
	if err == nil || !strings.Contains(err.Error(), "insert_user.sql: parameter :email: it isn't valid UTF-8") {
		t.Errorf("a broken email was written: %v", err)
	}
}

// TestLongDecimals refuses a decimal of more digits than SQL Server's hold, which it would round and then match.
func TestLongDecimals(t *testing.T) {
	ctx, db := t.Context(), open(t)
	zero := strings.Repeat("0", 49)
	for exact, want := range map[string]string{
		"0." + zero + "1":        "it has 50 digits, and SQL Server's decimals hold 38",
		"-1" + zero:              "it has 50 digits, and SQL Server's decimals hold 38",
		"$1,000.005":             "\"$1,000.005\" is no number",
		"1000.0005e1":            "it has 3 digits after the point, and its type keeps 2",
		zero + "." + zero:        "",
		strings.Repeat("9", 38):  "",
		"0.0" + zero[:36] + "1":  "",
		"1" + zero[:18] + ".001": "",
	} {
		rows, err := mssqldb.UsersByBalanceQuery{Exact: exact, Low: "-2", High: "-1"}.Run(ctx, db)
		if want == "" && err != nil || want != "" && (err == nil || !strings.Contains(err.Error(), "users_by_balance.sql: parameter :exact: "+want)) {
			t.Errorf("%s: %+v %v, want %s", exact, rows, err, want)
		}
	}
}

// TestRate keeps every digit of a decimal's product with a parameter: with 6 decimals, 158.5549998 would round to
// 158.56, and as a money 0.639 would make 2124.64 a cent more.
func TestRate(t *testing.T) {
	ctx, db := t.Context(), open(t)
	for rate, want := range map[string]string{"1.08347": "158.55", "1": "146.34", "-0.5": "-73.17", "0.0000000000000001": "0.00"} {
		r, err := (mssqldb.AtRateQuery{Rate: rate, Adjusted: rate, Fee: "0.639"}).Run(ctx, db)
		if err != nil || r.Total == nil || *r.Total != want || r.Adjusted != want || r.Fee == nil || *r.Fee != "1357.64" {
			t.Errorf("at %s: %+v %v, want %s", rate, r, err, want)
		}
	}
	q := mssqldb.InsertInvoiceQuery{ID: uuid.New(), Total: "146.34", Due: time.Now(), SentAt: time.Now(), Opens: "09:00:00"}
	if _, err := q.Run(ctx, db); err != nil {
		t.Fatal(err)
	}
	if r, err := (mssqldb.ScaleInvoiceQuery{Rate: "1.08347", ID: q.ID}).Run(ctx, db); err != nil || r == nil || r.Total != "158.55" {
		t.Errorf("scaled to %+v %v, want 158.55", r, err)
	}
}

// TestResultSets refuses a second result set: with a trigger that selects, the first holds the trigger's rows.
func TestResultSets(t *testing.T) {
	ctx, db := t.Context(), open(t)
	if _, err := db.ExecContext(ctx, "delete from codes"); err != nil {
		t.Fatal(err)
	}
	for _, body := range []string{"select 99 as id", "select 99 as id where 1 = 0"} {
		if _, err := db.ExecContext(ctx, "create or alter trigger codes_added on codes after insert as "+body); err != nil {
			t.Fatal(err)
		}
		if r, err := (mssqldb.AddCodeQuery{Code: "a"}).Run(ctx, db); err == nil || !strings.Contains(err.Error(), "the statement returned more than one result set") {
			t.Errorf("%s: read %+v %v", body, r, err)
		}
		if _, err := db.ExecContext(ctx, "drop trigger codes_added; delete from codes"); err != nil {
			t.Fatal(err)
		}
	}
	if r, err := (mssqldb.AddCodeQuery{Code: "a"}).Run(ctx, db); err != nil || r.ID == nil {
		t.Errorf("read %+v %v", r, err)
	}
}
