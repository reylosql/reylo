package gen

import (
	"encoding/json"
	"flag"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"testing"
)

var update = flag.Bool("update", false, "rewrite the golden files from the generator's output")

// TestGolden writes each sample package from the descriptors the engine printed for its statements
// (on its schema.sql), and compares every file with its golden copy.
func TestGolden(t *testing.T) {
	for _, c := range []struct {
		dir    string
		target target
	}{{"postgres", pgx}, {"mysql", sqlLib}, {"sqlite", sqlLib}, {"sqlserver", sqlLib}} {
		t.Run(c.dir, func(t *testing.T) {
			dir := filepath.Join("testdata", c.dir)
			out, err := os.ReadFile(filepath.Join(dir, "descriptors.jsonl"))
			if err != nil {
				t.Fatal(err)
			}
			var files []string
			for _, line := range strings.Split(strings.TrimSpace(string(out)), "\n") {
				_, rest, _ := strings.Cut(line, `"file":"`)
				name, _, _ := strings.Cut(rest, `"`)
				files = append(files, name)
			}
			descs, err := parse(out, files)
			if err != nil {
				t.Fatal(err)
			}
			sort.Strings(files)
			var ds []Descriptor
			for _, f := range files {
				ds = append(ds, descs[f])
			}
			outs, err := Generate(c.target, "db", files, ds)
			if err != nil {
				t.Fatal(err)
			}
			golden := filepath.Join(dir, "golden")
			if *update {
				os.RemoveAll(golden)
				if err := os.MkdirAll(golden, 0o755); err != nil {
					t.Fatal(err)
				}
				for name, src := range outs {
					if err := os.WriteFile(filepath.Join(golden, name+".golden"), src, 0o644); err != nil {
						t.Fatal(err)
					}
				}
				return
			}
			entries, _ := os.ReadDir(golden)
			if len(entries) != len(outs) {
				t.Errorf("wrote %d files, golden has %d", len(outs), len(entries))
			}
			for name, src := range outs {
				want, err := os.ReadFile(filepath.Join(golden, name+".golden"))
				if err != nil {
					t.Errorf("%s: %v", name, err)
					continue
				}
				if string(want) != string(src) {
					t.Errorf("%s differs from its golden copy (go test -update rewrites it):\n%s", name, src)
				}
			}
		})
	}
}

// TestTargets refuses a database a generator doesn't write for, naming the one that does.
func TestTargets(t *testing.T) {
	for _, c := range []struct {
		target  target
		dialect string
		want    string
	}{
		{pgx, "postgres", ""},
		{pgx, "mysql", "reylo generate go-sql"},
		{sqlLib, "mysql", ""},
		{sqlLib, "sqlite", ""},
		{sqlLib, "sqlserver", ""},
		{sqlLib, "postgres", "reylo generate go-pgx"},
		{sqlLib, "clickhouse", "no Go generator"},
	} {
		err := c.target.takes(c.dialect)
		switch {
		case c.want == "" && err != nil:
			t.Errorf("%s refused %s: %v", c.target, c.dialect, err)
		case c.want != "" && (err == nil || !strings.Contains(err.Error(), c.want)):
			t.Errorf("%s on %s: got %v, want an error naming %q", c.target, c.dialect, err, c.want)
		}
	}
}

// TestMethodNames refuses a parameter whose Go field would take the name of one of its Query's methods.
func TestMethodNames(t *testing.T) {
	text := &Type{Kind: "text"}
	for _, c := range []struct {
		target target
		param  string
		card   string
		want   string
	}{
		{pgx, "run", "none", "method of RQuery"},
		{pgx, "queue", "one", "method of RQuery"},
		{sqlLib, "queue", "one", ""},
		{sqlLib, "all", "many", "method of RQuery"},
		{sqlLib, "all", "one", ""},
	} {
		dialect := map[target]string{pgx: "postgres", sqlLib: "sqlite"}[c.target]
		d := Descriptor{Dialect: Dialect{Name: dialect}, SQL: "select 1", Params: []Slot{{Name: c.param, Type: text}}, Result: &Table{Cardinality: c.card}}
		if c.card != "none" {
			d.Result.Columns = []Slot{{Name: "x", Type: text}}
		}
		_, err := Generate(c.target, "db", []string{"r.sql"}, []Descriptor{d})
		if c.want == "" && err != nil || c.want != "" && (err == nil || !strings.Contains(err.Error(), c.want)) {
			t.Errorf("%s :%s on %s: got %v, want %q", c.target, c.param, c.card, err, c.want)
		}
	}
}

// TestPackageFiles writes a package whole: a .sql file stands for its directory, a file the
// generator didn't write is never replaced, and what it wrote for a statement goes with it.
func TestPackageFiles(t *testing.T) {
	dir := t.TempDir()
	put := func(name, body string) {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	has := func(names ...string) {
		t.Helper()
		var got []string
		entries, _ := os.ReadDir(dir)
		for _, e := range entries {
			got = append(got, e.Name())
		}
		if strings.Join(got, " ") != strings.Join(names, " ") {
			t.Errorf("the directory holds %v, want %v", got, names)
		}
	}
	src := func(s string) []byte { return []byte(header + " go-sql. DO NOT EDIT.\n\npackage db\n// " + s + "\n") }
	put("a.sql", "select 1")
	put("b.sql", "select 2")
	put("db.go", "package db\n")

	dirs, err := inputs([]string{filepath.Join(dir, "a.sql")})
	if err != nil || len(dirs) != 1 || len(dirs[0].files) != 2 {
		t.Fatalf("a .sql file's package: %+v %v", dirs, err)
	}
	outs := map[string][]byte{"a.sql.go": src("a"), "b.sql.go": src("b"), "reylo.go": src("shared")}
	put("reylo.go", "package db\n")
	if err := foreign(dir, outs); err == nil || !strings.Contains(err.Error(), "reylo.go is not a file reylo generate wrote") {
		t.Fatalf("a reylo.go of the package's own: %v", err)
	}
	os.Remove(filepath.Join(dir, "reylo.go"))
	if err := foreign(dir, outs); err != nil {
		t.Fatal(err)
	}
	if n, err := write(dir, outs); n != 3 || err != nil {
		t.Fatalf("wrote %d %v", n, err)
	}
	if err := foreign(dir, outs); err != nil {
		t.Fatalf("its own files: %v", err)
	}

	os.Remove(filepath.Join(dir, "a.sql"))
	if n, err := write(dir, map[string][]byte{"b.sql.go": src("b"), "reylo.go": src("shared")}); n != 1 || err != nil {
		t.Fatalf("removed %d %v", n, err)
	}
	has("b.sql", "b.sql.go", "db.go", "reylo.go")

	os.Remove(filepath.Join(dir, "b.sql"))
	if dirs, err := inputs([]string{dir}); err != nil || len(dirs) != 1 || len(dirs[0].files) != 0 {
		t.Fatalf("a package whose statements are gone: %+v %v", dirs, err)
	}
	if n, err := write(dir, map[string][]byte{}); n != 2 || err != nil {
		t.Fatalf("removed %d %v", n, err)
	}
	has("db.go")
	if dirs, err := inputs([]string{dir}); err != nil || len(dirs) != 0 {
		t.Fatalf("a directory with nothing of reylo's: %+v %v", dirs, err)
	}
}

// TestReyloDirectory leaves a project's Reylo directory out of a search, as every search of Reylo's
// does, held to the cases of rust/reylo-build/src/file-cases.json that name one: each directory a
// case names is read as <dir>/..., since a directory alone names one package here.
func TestReyloDirectory(t *testing.T) {
	text, err := os.ReadFile(filepath.Join("..", "..", "..", "rust", "reylo-build", "src", "file-cases.json"))
	if err != nil {
		t.Fatal(err)
	}
	var spec struct {
		Tree  []string          `json:"tree"`
		Texts map[string]string `json:"texts"`
		Cases []struct {
			Case  string   `json:"case"`
			Paths []string `json:"paths"`
			Files []string `json:"files"`
		} `json:"cases"`
	}
	if err := json.Unmarshal(text, &spec); err != nil {
		t.Fatal(err)
	}
	root := t.TempDir()
	for _, f := range spec.Tree {
		p := filepath.Join(root, filepath.FromSlash(f))
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(spec.Texts[f]), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	t.Chdir(root)
	t.Setenv("REYLO_CONFIG", "")
	ran := 0
	for _, c := range spec.Cases {
		// The cases of the Reylo directory: the trees whose project a manifest or a project file names.
		top, _, _ := strings.Cut(c.Paths[0], "/")
		if !slices.Contains([]string{"home", "custom", "loose", "spaced", "bom", "blank"}, top) || strings.ContainsAny(strings.Join(c.Paths, ""), "*?[") {
			continue
		}
		ran++
		var args []string
		for _, p := range c.Paths {
			args = append(args, p+"/...")
		}
		dirs, err := inputs(args)
		if err != nil {
			t.Errorf("%s: %v", c.Case, err)
			continue
		}
		var got []string
		for _, d := range dirs {
			for _, f := range d.files {
				got = append(got, filepath.ToSlash(f))
			}
		}
		sort.Strings(got)
		if strings.Join(got, " ") != strings.Join(c.Files, " ") {
			t.Errorf("%s: read %v, want %v", c.Case, got, c.Files)
		}
	}
	if ran < 7 {
		t.Errorf("ran %d of the Reylo directory's cases", ran)
	}
}

// TestDirKey reads the project file's dir as YAML reads a scalar, and names none where YAML gives null.
func TestDirKey(t *testing.T) {
	for text, want := range map[string]string{
		"dir: db\n":                   "db",
		"dir: db # a comment\n":       "db",
		"dir: a#b\n":                  "a#b",
		"dir : db\r\n":                "db",
		"\"dir\": 'my db' # quoted\n": "my db",
		"dir: \"\"\n":                 "",
		"js:\n  dir: x\ndir: db\n":    "db",
		"\ufeffdir: db\n":             "db",
		"dir: ~\n":                    "<none>",
		"dir: null\n":                 "<none>",
		"dir:\n":                      "<none>",
		"dir: # nothing\n":            "<none>",
		"dirs: x\n":                   "<none>",
		"direct_url: postgres://x\n":  "<none>",
	} {
		got, ok := dirKey(text)
		if !ok {
			got = "<none>"
		}
		if got != want {
			t.Errorf("dirKey(%q) = %q, want %q", text, got, want)
		}
	}
}

// TestReyloConfig finds the project REYLO_CONFIG names, from the working directory, for every directory.
func TestReyloConfig(t *testing.T) {
	root := t.TempDir()
	for _, f := range []string{"app/db/migrations/1.sql", "app/q/get.sql", "conf/project.yaml"} {
		p := filepath.Join(root, filepath.FromSlash(f))
		os.MkdirAll(filepath.Dir(p), 0o755)
		os.WriteFile(p, []byte("dir: ../app/db\n"), 0o644)
	}
	t.Chdir(root)
	t.Setenv("REYLO_CONFIG", "conf/project.yaml")
	dirs, err := inputs([]string{"app/..."})
	if err != nil {
		t.Fatal(err)
	}
	var got []string
	for _, d := range dirs {
		got = append(got, d.files...)
	}
	if strings.Join(got, " ") != filepath.FromSlash("app/q/get.sql") {
		t.Errorf("read %v", got)
	}
}
