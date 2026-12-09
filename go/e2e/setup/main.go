// Command setup makes the database reylo_go_e2e on each server whose URL is set, with its schema
// from ../internal/gen/testdata, and prints the URLs reylo generate and the checks read.
package main

import (
	"context"
	"database/sql"
	"fmt"
	"net/url"
	"os"
	"path/filepath"

	_ "github.com/go-sql-driver/mysql"
	_ "github.com/jackc/pgx/v5/stdlib"
	_ "github.com/microsoft/go-mssqldb"
	_ "modernc.org/sqlite"

	"github.com/reylosql/reylo/go/e2e/dsn"
)

const name = "reylo_go_e2e"

func main() {
	ctx := context.Background()
	if u := os.Getenv("REYLO_TEST_PG"); u != "" {
		admin := open("pgx", u)
		run(ctx, admin, "drop database if exists "+name+" with (force)", "create database "+name)
		u = with(u, "/"+name)
		run(ctx, open("pgx", u), schema("postgres"))
		fmt.Printf("PG_URL=%q\n", u)
	}
	if u := os.Getenv("REYLO_TEST_MYSQL"); u != "" {
		admin := open("mysql", dsn.MySQL(with(u, "/"), "multiStatements=true"))
		run(ctx, admin, "drop database if exists "+name, "create database "+name)
		u = with(u, "/"+name)
		run(ctx, open("mysql", dsn.MySQL(u, "multiStatements=true")), schema("mysql"))
		fmt.Printf("MYSQL_URL=%q\n", u)
	}
	if u := os.Getenv("REYLO_TEST_SQLSERVER"); u != "" {
		admin := open("sqlserver", dsn.SQLServer(with(u, "/master")))
		run(ctx, admin, "if db_id('"+name+"') is not null begin alter database "+name+" set single_user with rollback immediate; drop database "+name+" end", "create database "+name)
		u = with(u, "/"+name)
		run(ctx, open("sqlserver", dsn.SQLServer(u)), schema("sqlserver"))
		fmt.Printf("SQLSERVER_URL=%q\n", u)
	}
	path, err := filepath.Abs("e2e.sqlite")
	check(err)
	os.Remove(path)
	run(ctx, open("sqlite", path), schema("sqlite"))
	fmt.Printf("SQLITE_URL=%q\n", "file:"+path)
}

func open(driver, dsn string) *sql.DB {
	db, err := sql.Open(driver, dsn)
	check(err)
	return db
}

func run(ctx context.Context, db *sql.DB, statements ...string) {
	for _, s := range statements {
		_, err := db.ExecContext(ctx, s)
		check(err)
	}
}

func schema(dialect string) string {
	b, err := os.ReadFile(filepath.Join("..", "internal", "gen", "testdata", dialect, "schema.sql"))
	check(err)
	return string(b)
}

// with is the URL u with the path p, its database.
func with(u, p string) string {
	parsed, err := url.Parse(u)
	check(err)
	parsed.Path = p
	return parsed.String()
}

func check(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "setup:", err)
		os.Exit(1)
	}
}
