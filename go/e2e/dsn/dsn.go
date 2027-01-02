// Package dsn turns the URLs reylo reads into the data source names each Go driver takes.
package dsn

import (
	"net/url"
	"strings"

	"github.com/ClickHouse/clickhouse-go/v2"
)

// MySQL is go-sql-driver/mysql's DSN for mysql://user:password@host:port/db, with its options.
func MySQL(u, options string) string {
	p, err := url.Parse(u)
	if err != nil {
		panic(err)
	}
	user := p.User.Username()
	if pw, ok := p.User.Password(); ok {
		user += ":" + pw
	}
	return user + "@tcp(" + p.Host + ")" + p.Path + "?" + options
}

// SQLServer is go-mssqldb's URL for sqlserver://user:password@host:port/db?options: the database
// moves from the path, where go-mssqldb reads an instance's name, to its query.
func SQLServer(u string) string {
	p, err := url.Parse(u)
	if err != nil {
		panic(err)
	}
	q := p.Query()
	if db := strings.TrimPrefix(p.Path, "/"); db != "" {
		q.Set("database", db)
	}
	p.Path, p.RawQuery = "", q.Encode()
	return p.String()
}

// SQLite is the path of a file: URL.
func SQLite(u string) string { return strings.TrimPrefix(u, "file:") }

// ClickHouse is clickhouse-go's options for clickhouse+http://user:password@host:port/db: over HTTP, or where native is
// the address of the same server's native interface, over that.
func ClickHouse(u, native string) *clickhouse.Options {
	p, err := url.Parse(strings.TrimPrefix(u, "clickhouse+"))
	if err != nil {
		panic(err)
	}
	password, _ := p.User.Password()
	o := &clickhouse.Options{Protocol: clickhouse.HTTP, Addr: []string{p.Host}, Auth: clickhouse.Auth{Database: strings.TrimPrefix(p.Path, "/"), Username: p.User.Username(), Password: password}}
	if native != "" {
		o.Protocol, o.Addr = clickhouse.Native, []string{native}
	}
	return o
}
