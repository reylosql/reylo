// Package commandcheck runs `reylo generate:go` as a project does, on a SQLite file of its own.
package commandcheck

import (
	"database/sql"
	"errors"
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	_ "modernc.org/sqlite"
)

func TestCommand(t *testing.T) {
	bin, err := filepath.Abs(filepath.Join("..", ".bin", "reylo"))
	if err != nil {
		t.Fatal(err)
	}
	root := t.TempDir()
	put := func(name, body string) {
		t.Helper()
		p := filepath.Join(root, name)
		if err := errors.Join(os.MkdirAll(filepath.Dir(p), 0o755), os.WriteFile(p, []byte(body), 0o644)); err != nil {
			t.Fatal(err)
		}
	}
	// run is the command's output and exit code in the project, with more of an environment.
	run := func(env []string, args ...string) (string, int) {
		t.Helper()
		cmd := exec.Command(bin, args...)
		cmd.Dir, cmd.Env = root, append(append(slices.DeleteFunc(os.Environ(), func(v string) bool { return strings.HasPrefix(v, "DATABASE_URL=") }), "DATABASE_URL=sqlite:./app.db"), env...)
		out, err := cmd.CombinedOutput()
		if err != nil && cmd.ProcessState == nil {
			t.Fatal(err)
		}
		return string(out), cmd.ProcessState.ExitCode()
	}
	written := func() map[string]string {
		held := map[string]string{}
		for _, name := range []string{"db/get_user.sql.go", "db/old.sql.go", "db/reylo.go", "other/list.sql.go", "other/reylo.go"} {
			if b, err := os.ReadFile(filepath.Join(root, name)); err == nil {
				held[name] = string(b)
			}
		}
		return held
	}
	expect := func(what string, env, args []string, code int, says ...string) {
		t.Helper()
		out, got := run(env, args...)
		for _, want := range says {
			if !strings.Contains(out, want) {
				t.Errorf("%s: no %q in\n%s", what, want, out)
			}
		}
		if got != code {
			t.Errorf("%s: exit %d, not %d:\n%s", what, got, code, out)
		}
	}
	unchanged := func(what string, before map[string]string) {
		t.Helper()
		if after := written(); !maps.Equal(before, after) {
			t.Errorf("%s: the files changed: %v, then %v", what, slices.Sorted(maps.Keys(before)), slices.Sorted(maps.Keys(after)))
		}
	}
	db, err := sql.Open("sqlite", filepath.Join(root, "app.db"))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec("create table users (id integer primary key, email text not null) strict"); err != nil {
		t.Fatal(err)
	}
	put("go.mod", "module app\n\ngo 1.24\n")
	put("db/get_user.sql", "select id, email from users where id = :id\n")
	put("db/old.sql", "select count(*) as n from users\n")
	put("other/list.sql", "select email from users\n")
	all, check := []string{"generate:go", "./..."}, []string{"generate:go", "./...", "--check"}

	expect("the help", nil, []string{"--help"}, 0, "\n  generate:go              Write Go code beside each .sql file (preview)\n")
	expect("its own help", nil, []string{"generate:go", "--help"}, 0, "Usage: reylo generate:go [", "--check")
	expect("an unknown flag", nil, []string{"generate:go", "--out", "x"}, 2, "reylo generate:go: unknown option --out (reylo generate:go --help)")
	expect("no .sql file", nil, []string{"generate:go"}, 1, "✗ no .sql file under .")
	expect("a path that isn't there", nil, []string{"generate:go", "./nope"}, 1, "✗ ./nope does not exist")
	expect("a glob", nil, []string{"generate:go", "db/*/*.sql"}, 1, "✗ db/*/*.sql is a glob", "./...")
	expect("no URL", nil, []string{"generate:go", "./db", "--url="}, 2, "reylo generate:go: --url takes a database URL (")
	expect("no database's URL", nil, []string{"generate:go", "./db", "--url", "redis://x"}, 2, "reylo generate:go: --url names no database Reylo reads")
	expect("the names before this one", nil, []string{"generate", "go-sql", "./..."}, 2, "generate:go")

	expect("a check before any run", nil, check, 1, "✗ db/get_user.sql.go is missing", "go tool reylo generate:go ./...")
	unchanged("a check", nil)
	expect("a run", nil, all, 0, "✓ Wrote 5 files in 2 packages")
	expect("the same run", nil, all, 0, "» No change to 2 packages")
	expect("a check of what was written", nil, check, 0, "» No change to 2 packages")
	before := written()

	// As a script or a generator of the project's, which runs this command and not the engine alone. Another script's
	// own reylo isn't told of it.
	put(".reylo.yaml", "scripts:\n  code: [reylo, generate:go, ./...]\n  other: [sh, -c, 'test -z \"$REYLO_GO_MODULE\"']\ngenerators:\n  code: [reylo, generate:go, ./...]\n")
	expect("a script", nil, []string{"run", "code", "other"}, 0, "» No change to 2 packages")
	expect("a generator", nil, []string{"generate", "-g", "code"}, 0, "» No change to 2 packages")
	put(".reylo.yaml", "{}\n")

	// From reylo/.cache/ alone, where the environment asks for that or the database is gone.
	expect("offline", []string{"REYLO_OFFLINE=1"}, check, 0, "» No change to 2 packages")
	expect("offline and live", []string{"REYLO_OFFLINE=1", "REYLO_REQUIRE_LIVE=1"}, all, 1, "REYLO_REQUIRE_LIVE=1 conflicts with REYLO_OFFLINE")
	unchanged("offline", before)
	expect("no database", nil, []string{"generate:go", "./db", "--url", "postgres://u@127.0.0.1:1/none"}, 2, "127.0.0.1:1")
	unchanged("no database", before)

	// One package's error writes neither.
	put("db/get_user.sql", "select id, nme from users where id = :id\n")
	put("other/list.sql", "select id, email from users\n")
	expect("a statement in error", nil, all, 1, "db/get_user.sql:1:12 - error: ", "nme")
	unchanged("a statement in error", before)
	put("db/get_user.sql", "select id, email from users where id = :id\n")
	put("other/reylo.go", "package other\n")
	expect("a file of the package's own", nil, all, 1, "✗ other/reylo.go is not a file reylo generate:go wrote")
	put("other/reylo.go", before["other/reylo.go"])
	unchanged("a file of the package's own", before)

	// A changed query is out of date, and a deleted one's code goes with it.
	if err := os.Remove(filepath.Join(root, "db", "old.sql")); err != nil {
		t.Fatal(err)
	}
	expect("a check of stale code", nil, check, 1, "✗ db/old.sql.go is left over from a query that is gone", "✗ other/list.sql.go is out of date")
	unchanged("a check of stale code", before)
	expect("the run it asks for", nil, all, 0, "✓ Wrote 1 file and removed 1 in 2 packages")
	if held := written(); held["db/old.sql.go"] != "" || held["other/list.sql.go"] == before["other/list.sql.go"] {
		t.Errorf("left %v", slices.Sorted(maps.Keys(held)))
	}

	// One renamed in its case alone keeps its code, under the new name.
	if err := os.Rename(filepath.Join(root, "other", "list.sql"), filepath.Join(root, "other", "List.sql")); err != nil {
		t.Fatal(err)
	}
	expect("a renamed query", nil, all, 0, "✓ Wrote ")
	expect("a check of the renamed query", nil, check, 0, "» No change to 2 packages")
	if names, err := filepath.Glob(filepath.Join(root, "other", "*.go")); err != nil || len(names) != 2 || filepath.Base(names[0]) != "List.sql.go" {
		t.Errorf("left %v %v", names, err)
	}

	// A script beside the queries isn't their package.
	put("other/a_script.go", "//go:build ignore\n\npackage main\n\nfunc main() {}\n")
	expect("a script beside a package", nil, check, 0, "» No change to 2 packages")
	if err := os.Remove(filepath.Join(root, "other", "List.sql")); err != nil {
		t.Fatal(err)
	}
	expect("a check's own run", nil, []string{"generate:go", "./...", "--url", "sqlite:./app.db?a=1&b=2", "--check"}, 1, "go tool reylo generate:go ./... --url 'sqlite:./app.db?a=1&b=2'")
	expect("a package whose queries are gone", nil, []string{"generate:go", "./other"}, 0, "✓ Removed 2 files in other")
}
