package gen

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// TestCommented writes the comment naming a statement's file as TypeScript's queries are sent.
func TestCommented(t *testing.T) {
	text, err := os.ReadFile(filepath.Join("..", "..", "..", "tests", "sqlcommenter-cases.json"))
	if err != nil {
		t.Fatal(err)
	}
	var table struct {
		Cases []struct{ Why, SQL, File, Dialect, Sent string }
	}
	if err := json.Unmarshal(text, &table); err != nil || len(table.Cases) == 0 {
		t.Fatalf("%d cases %v", len(table.Cases), err)
	}
	for _, c := range table.Cases {
		if got := commented(c.SQL, commentTag(c.File), c.Dialect); got != c.Sent {
			t.Errorf("%s:\n got %q\nwant %q", c.Why, got, c.Sent)
		}
	}
}

// TestSqlcommenter names each statement's file from its project's root, unless the project file says
// sqlcommenter: false, and leaves the comment out of nothing but the text that's sent.
func TestSqlcommenter(t *testing.T) {
	root := t.TempDir()
	for f, body := range map[string]string{"go.mod": "module app\n", "db/get.sql": "", "off/.reylo.yaml": "sqlcommenter: false\n", "off/get.sql": "", "own/.reylo.yaml": "{}\n", "own/q/get.sql": ""} {
		p := filepath.Join(root, filepath.FromSlash(f))
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("REYLO_CONFIG", "")
	p := newProjects()
	p.read = func(text, _ string) (s settings, ok bool, err error) {
		if strings.Contains(text, "false") {
			off := false
			s.Sqlcommenter = &off
		}
		return s, true, nil
	}
	for file, want := range map[string]string{"db/get.sql": "/*file='db%2Fget.sql'*/", "off/get.sql": "", "own/q/get.sql": "/*file='q%2Fget.sql'*/"} {
		path := filepath.Join(root, filepath.FromSlash(file))
		project, err := p.project(filepath.Dir(path))
		if err != nil {
			t.Fatal(err)
		}
		tag, err := project.tag(path)
		if err != nil || tag != want {
			t.Errorf("%s: %q %v, want %q", file, tag, err, want)
		}
		d := Descriptor{File: "get.sql", SQL: "select 1 as n", tag: tag, Result: &Table{Cardinality: "one", Columns: []Slot{{Name: "n", Type: &Type{Kind: "integer", Bits: 32}}}}}
		for _, dialect := range []string{"postgres", "sqlserver"} {
			d.Dialect.Name = dialect
			target := pgx
			if dialect == "sqlserver" {
				target = sqlLib
				d.Params = []Slot{{Name: "id", Type: &Type{Kind: "integer", Bits: 32, Label: "int"}}}
			}
			outs, err := Generate(target, Codecs{}, "db", []string{"get.sql"}, []Descriptor{d})
			if err != nil {
				t.Fatal(err)
			}
			src, sent := string(outs["get.sql.go"]), "const getSQL = `"+strings.TrimSpace("select 1 as n "+want)+"`"
			if !strings.Contains(src, sent) || strings.Count(src, "/*") != map[string]int{"postgres": 1, "sqlserver": 2}[dialect]*min(len(want), 1) {
				t.Errorf("%s on %s: want %s in:\n%s", file, dialect, sent, src)
			}
		}
	}
}
