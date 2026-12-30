// Command write makes the matrix's databases on a server, one for each way its drivers are run, and has reylo
// write the Go code of each type in each place, in ../matrixdb/<dialect>, with the list of what it wrote.
//
//	go run ./matrix/write <dialect> <url>
package main

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"maps"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strings"

	_ "github.com/ClickHouse/clickhouse-go/v2"
	_ "github.com/go-sql-driver/mysql"
	_ "github.com/jackc/pgx/v5/stdlib"
	_ "github.com/microsoft/go-mssqldb"
	_ "modernc.org/sqlite"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/matrix"
)

func main() {
	if err := write(context.Background(), os.Args[1], os.Args[2]); err != nil {
		fmt.Fprintln(os.Stderr, "matrix/write:", err)
		os.Exit(1)
	}
}

func write(ctx context.Context, name, server string) error {
	d := matrix.Dialects[name]
	root := filepath.Join("matrixdb", name)
	if err := errors.Join(os.RemoveAll(root), os.MkdirAll(root, 0o755)); err != nil {
		return err
	}
	u, err := databases(ctx, d, server)
	if err != nil {
		return err
	}
	written := make(chan error, len(d.Codecs))
	for _, c := range d.Codecs {
		go func() { written <- statements(d, c, filepath.Join(root, c.Name), u) }()
	}
	for range d.Codecs {
		err = errors.Join(err, <-written)
	}
	if err != nil {
		return err
	}
	var entries, imports []string
	for _, c := range d.Codecs {
		dir := filepath.Join(root, c.Name)
		imports = append(imports, fmt.Sprintf("\t%q", "github.com/reylosql/reylo/go/e2e/matrixdb/"+name+"/"+c.Name))
		for _, k := range d.Cases {
			for _, p := range d.In(c.Name, k) {
				at := filepath.Join(dir, k.Name+"_"+p.Name)
				entries = append(entries, fmt.Sprintf("\t{%q, %q, %q, %s, %s},", c.Name, k.Name, p.Name, query(c.Name, at+"_read.sql.go"), query(c.Name, at+"_write.sql.go")))
			}
		}
	}
	src := fmt.Sprintf("package %s\n\nimport (\n\t\"github.com/reylosql/reylo/go/e2e/matrix\"\n%s\n)\n\nvar Entries = []matrix.Entry{\n%s\n}\n", name, strings.Join(imports, "\n"), strings.Join(entries, "\n"))
	return os.WriteFile(filepath.Join(root, "entries.go"), []byte(src), 0o644)
}

// statements writes the statements of every case and place in dir, and the Go code of each, in the types c names.
func statements(d *matrix.Dialect, c matrix.Codecs, dir, u string) error {
	if err := os.Mkdir(dir, 0o755); err != nil {
		return err
	}
	project := c.Settings
	if len(c.Types) > 0 {
		project += "go:\n  codecs:\n"
		for _, kind := range slices.Sorted(maps.Keys(c.Types)) {
			project += "    " + kind + ": " + c.Types[kind] + "\n"
		}
	}
	if project == "" {
		project = "{}\n"
	}
	files := map[string]string{".reylo.yaml": project}
	for _, k := range d.Cases {
		for _, p := range d.In(c.Name, k) {
			files[k.Name+"_"+p.Name+"_read.sql"] = p.Read + "\n"
			if p.Write != "" {
				files[k.Name+"_"+p.Name+"_write.sql"] = p.Write + "\n"
			}
		}
	}
	for f, text := range files {
		if err := os.WriteFile(filepath.Join(dir, f), []byte(text), 0o644); err != nil {
			return err
		}
	}
	return generate(d.Generator, dir, u)
}

// databases makes each mode's database, and returns the first's URL as reylo reads it.
func databases(ctx context.Context, d *matrix.Dialect, server string) (string, error) {
	first := ""
	for _, mode := range d.Modes {
		name := matrix.Database(mode)
		var driver, admin, source, u string
		var drop string
		switch d.Name {
		case "sqlite":
			path, err := filepath.Abs(filepath.Join("matrixdb", d.Name, name+".sqlite"))
			if err != nil {
				return "", err
			}
			driver, source, u = "sqlite", path, "sqlite:"+path
		case "postgres":
			u = with(server, name)
			driver, admin, source, drop = "pgx", server, u, "drop database if exists "+name+" with (force)"
		case "mysql":
			u = with(server, name)
			driver, admin, source, drop = "mysql", dsn.MySQL(with(server, ""), ""), dsn.MySQL(u, "multiStatements=true"), "drop database if exists "+name
		case "clickhouse":
			u = "clickhouse+" + strings.TrimPrefix(with(server, name), "clickhouse+")
			driver, admin, source, drop = "clickhouse", strings.TrimPrefix(with(server, "default"), "clickhouse+"), strings.TrimPrefix(u, "clickhouse+"), "drop database if exists "+name
		case "sqlserver":
			u = with(server, name)
			driver, admin, source, drop = "sqlserver", dsn.SQLServer(with(server, "master")), dsn.SQLServer(u), "if db_id('"+name+"') is not null begin alter database "+name+" set single_user with rollback immediate; drop database "+name+" end"
		}
		if first == "" {
			first = u
		}
		if admin != "" {
			if err := run(ctx, driver, admin, drop, "create database "+name); err != nil {
				return "", err
			}
		}
		if d.Name == "mysql" && !vectors(ctx, source) {
			d.Cases = slices.DeleteFunc(d.Cases, func(c matrix.Case) bool { return c.Name == "vector" })
		}
		var schema []string
		if d.Tables == nil {
			schema = []string{d.Schema()}
		}
		for i := 0; d.Tables != nil && i < len(d.Cases); i++ {
			schema = append(schema, d.Tables(d.Cases[i])...)
		}
		if err := run(ctx, driver, source, schema...); err != nil {
			return "", err
		}
	}
	return first, nil
}

func run(ctx context.Context, driver, source string, statements ...string) error {
	db, err := sql.Open(driver, source)
	if err != nil {
		return err
	}
	defer db.Close()
	for _, s := range statements {
		if _, err := db.ExecContext(ctx, s); err != nil {
			return fmt.Errorf("%w\n%.300s", err, s)
		}
	}
	return nil
}

// vectors says whether a MySQL server has the type, which came in 9.0.
func vectors(ctx context.Context, source string) bool {
	return run(ctx, "mysql", source, "do string_to_vector('[1]')") == nil
}

func with(u, database string) string {
	parsed, err := url.Parse(u)
	if err != nil {
		panic(err)
	}
	parsed.Path = "/" + database
	return parsed.String()
}

// named finds the statements a run refused, by the engine's errors and the generator's own.
var named = regexp.MustCompile(`(?m)^(?:reylo generate [\w-]+: )?(\S+\.sql):(?:\d+:\d+ - error| )`)

// generate runs reylo on a package's statements, without those it refuses: one that can't be read isn't
// written either.
func generate(generator, dir, u string) error {
	for range 5 {
		out, err := exec.Command(".bin/reylo", "generate", generator, "./"+dir, "--url", u).CombinedOutput()
		if err == nil {
			return nil
		}
		refused := named.FindAllSubmatch(out, -1)
		if len(refused) == 0 {
			return fmt.Errorf("%w:\n%s", err, out)
		}
		for _, m := range refused {
			file := string(m[1])
			gone := []string{file}
			if read, ok := strings.CutSuffix(file, "_read.sql"); ok {
				gone = append(gone, read+"_write.sql")
			}
			for _, f := range gone {
				if err := os.Remove(f); err != nil && !os.IsNotExist(err) {
					return err
				}
			}
		}
	}
	return errors.New("reylo generate still refuses a statement after five runs")
}

var declared = regexp.MustCompile(`(?m)^type (\w+Query) struct`)

// query is the Go expression of the query a generated file holds, or nil where there is none.
func query(pkg, file string) string {
	src, err := os.ReadFile(file)
	if err != nil {
		return "nil"
	}
	return pkg + "." + string(declared.FindSubmatch(src)[1]) + "{}"
}
