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
	"regexp"
	"slices"
	"strings"

	"github.com/ClickHouse/clickhouse-go/v2"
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
		// The same types and tables with their fields in another order.
		run(ctx, admin, "drop database if exists "+name+"_moved with (force)", "create database "+name+"_moved")
		u = with(u, "/"+name+"_moved")
		run(ctx, open("pgx", u), moved(schema("postgres")))
		fmt.Printf("PG_MOVED_URL=%q\n", u)
		// PostGIS, where the server has it.
		var postgis bool
		check(admin.QueryRowContext(ctx, "select exists (select from pg_available_extensions where name = 'postgis')").Scan(&postgis))
		if postgis {
			run(ctx, admin, "drop database if exists "+name+"_postgis with (force)", "create database "+name+"_postgis")
			u = with(u, "/"+name+"_postgis")
			run(ctx, open("pgx", u), schema("postgis"))
			fmt.Printf("PG_GIS_URL=%q\n", u)
		}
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
		fresh := func(name, collate string) string {
			run(ctx, admin, "if db_id('"+name+"') is not null begin alter database "+name+" set single_user with rollback immediate; drop database "+name+" end", "create database "+name+collate)
			return with(u, "/"+name)
		}
		// A database in each code page of two bytes.
		for page, collation := range map[string]string{"shiftjis": "Japanese_CI_AS", "gbk": "Chinese_PRC_CI_AS", "euckr": "Korean_Wansung_CI_AS", "big5": "Chinese_Taiwan_Stroke_CI_AS"} {
			u := fresh(name+"_"+page, " collate "+collation)
			run(ctx, open("sqlserver", dsn.SQLServer(u)), "create table texts (id int identity primary key, body varchar(8000), short varchar(4))")
			fmt.Printf("SQLSERVER_%s_URL=%q\n", strings.ToUpper(page), u)
		}
		u = fresh(name, "")
		run(ctx, open("sqlserver", dsn.SQLServer(u)), schema("sqlserver"))
		fmt.Printf("SQLSERVER_URL=%q\n", u)
	}
	if u := os.Getenv("REYLO_TEST_CLICKHOUSE"); u != "" {
		exec := func(u string, statements ...string) {
			db, err := clickhouse.Open(dsn.ClickHouse(u, ""))
			check(err)
			for _, s := range statements {
				if strings.TrimSpace(s) != "" {
					check(db.Exec(ctx, s))
				}
			}
			check(db.Close())
		}
		exec(with(u, "/default"), "drop database if exists "+name, "create database "+name)
		u = "clickhouse+" + strings.TrimPrefix(with(u, "/"+name), "clickhouse+")
		exec(u, strings.Split(schema("clickhouse"), ";")...)
		fmt.Printf("CLICKHOUSE_URL=%q\n", u)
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

// moved is a schema with the fields of each composite type, and the columns of customers, turned round.
func moved(schema string) string {
	return regexp.MustCompile(`(?s)create (?:type \w+ as|table customers) \((.*?)\n?\);`).ReplaceAllStringFunc(schema, func(create string) string {
		open, end := strings.Index(create, "("), strings.LastIndex(create, ")")
		fields := regexp.MustCompile(`,\s+`).Split(strings.TrimSpace(create[open+1:end]), -1)
		slices.Reverse(fields)
		return create[:open+1] + strings.Join(fields, ", ") + ");"
	})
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
