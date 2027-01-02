package gen

import (
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"sort"
	"strconv"
	"strings"
	"testing"
)

var update = flag.Bool("update", false, "rewrite the golden files from the generator's output")

// readCodecs reads the go.codecs of a project file that holds nothing else, a family on each line.
func readCodecs(t *testing.T, path string) (c Codecs) {
	t.Helper()
	text, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	families := map[string]string{}
	for _, line := range strings.Split(string(text), "\n") {
		if family, typ, ok := strings.Cut(strings.TrimSpace(line), ": "); ok {
			families[family] = typ
		}
	}
	b, err := json.Marshal(families)
	if err == nil {
		err = json.Unmarshal(b, &c)
	}
	if err != nil || c == (Codecs{}) {
		t.Fatalf("%s: %v %v", path, c, err)
	}
	return c
}

// TestGolden writes each sample package from the descriptors the engine printed for its statements
// (on its schema.sql), and compares every file with its golden copy. The statements with a codec's types are
// written again with the Go types codecs.yaml names, and with those exact.yaml and plain.yaml do where a dialect has one.
func TestGolden(t *testing.T) {
	for _, c := range []struct {
		dir   string
		coded string // the project file whose types it takes, or none
	}{
		{"postgres", ""}, {"mysql", ""}, {"sqlite", ""}, {"sqlserver", ""}, {"postgis", ""}, {"clickhouse", ""},
		{"postgres", "codecs"}, {"postgres", "exact"}, {"mysql", "codecs"}, {"sqlite", "codecs"}, {"sqlserver", "codecs"}, {"postgis", "codecs"}, {"clickhouse", "codecs"},
		{"postgres", "plain"}, {"mysql", "plain"}, {"sqlserver", "plain"}, {"clickhouse", "plain"},
	} {
		name, codecs := c.dir, Codecs{}
		if c.coded != "" {
			name, codecs = c.dir+"-"+c.coded, readCodecs(t, filepath.Join("testdata", c.dir, c.coded+".yaml"))
		}
		t.Run(name, func(t *testing.T) {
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
			if c.coded != "" && c.dir != "clickhouse" {
				files = slices.DeleteFunc(files, func(f string) bool {
					return !slices.ContainsFunc([]string{"invoice", "order", "customer", "cast_limits", "insert_members", "place", "codes_after"}, func(part string) bool { return strings.Contains(f, part) })
				})
			}
			for _, f := range files {
				ds = append(ds, descs[f])
			}
			outs, err := Generate(codecs, "db", files, ds)
			if err != nil {
				t.Fatal(err)
			}
			golden := filepath.Join(dir, "golden")
			if c.coded != "" {
				golden += "-" + c.coded
			}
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
			for name, src := range outs {
				if other := otherCommand.FindString(string(src)); other != "" {
					t.Errorf("%s names a command that isn't this one: %s", name, other)
				}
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

// otherCommand is a command of Reylo's in the code, but the one that writes it.
var otherCommand = regexp.MustCompile("reylo (?:generate(?:[^:]|:[^g]|:g[^o])|analyze|run|sql).*")

func TestAnalysisPaths(t *testing.T) {
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	cwd := filepath.Join(root, "app")
	inside := filepath.Join(cwd, "db", "get.sql")
	writeFile(t, inside, "select 1")
	t.Chdir(cwd)
	pwd := cwd
	if runtime.GOOS != "windows" {
		pwd = filepath.Join(root, "current")
		if err := os.Symlink(cwd, pwd); err != nil {
			t.Fatal(err)
		}
		t.Setenv("PWD", pwd)
	}
	// The same package named relatively, physically or through PWD reaches the engine once.
	dirs, err := inputs([]string{"db", inside, filepath.Join(pwd, "db"), filepath.Join("..", filepath.Base(pwd), "db")})
	if err != nil || len(dirs) != 1 {
		t.Fatalf("one package named four ways: got %d, %v", len(dirs), err)
	}
	outside := filepath.Join("..", "db", "get.sql")
	if runtime.GOOS == "windows" {
		// Rooted on the current drive without naming it.
		outside = strings.TrimPrefix(filepath.Join(root, "db", "get.sql"), filepath.VolumeName(root))
	}
	// The engine names files under the working directory relatively, and others absolutely.
	files := []string{inside, outside}
	out := fmt.Appendf(nil, "{\"file\":%q,\"descriptor\":{\"sql\":\"select 2\"}}\n{\"file\":%q,\"descriptor\":{\"sql\":\"select 1\"}}\n",
		filepath.Join(root, "db", "get.sql"), filepath.Join("db", "get.sql"))
	descs, err := parse(out, files)
	if err != nil {
		t.Fatal(err)
	}
	if descs[inside].SQL != "select 1" || descs[outside].SQL != "select 2" {
		t.Fatalf("wrong statement for %v: %v", files, descs)
	}
	if _, err := parse(out, append(files, "missing.sql")); err == nil || !strings.Contains(err.Error(), "missing.sql") {
		t.Fatalf("missing statement: %v", err)
	}
}

func TestJSONFields(t *testing.T) {
	text := &Type{Kind: "string"}
	for _, key := range []string{"", "last,first", "x,omitempty", "a\"b", "a'b", "a`b", "a\\b", "a\nb", "🍏", "X姓名"} {
		fields := []Slot{{Name: "姓名", Type: text}, {Name: key, Type: text}}
		schema, err := json.Marshal(map[string]any{"type": "object", "additionalProperties": false, "properties": map[string]any{"姓名": true, key: true}})
		if err != nil {
			t.Fatal(err)
		}
		for _, dialect := range []string{"postgres", "sqlite"} {
			for path, d := range map[string]Descriptor{
				"row":    {Result: &Table{Cardinality: "one", Columns: fields}},
				"output": {Result: &Table{Cardinality: "one", Columns: []Slot{{Name: "profile", Type: &Type{Kind: "json", Schema: schema}}}}},
				"input":  {Params: []Slot{{Name: "profile", Type: &Type{Kind: "struct", Fields: fields}}}, Result: &Table{Cardinality: "none"}},
			} {
				d.Dialect.Name = dialect
				_, err := Generate(Codecs{}, "db", []string{"r.sql"}, []Descriptor{d})
				want := "encoding/json"
				if key == "X姓名" {
					want = "both the Go field X姓名"
				}
				if err == nil || !strings.Contains(err.Error(), want) || !strings.Contains(err.Error(), fmt.Sprintf("%q", key)) {
					t.Errorf("%s %s %q: got %v, want %s and the key", dialect, path, key, err, want)
				}
			}
		}
	}
}

// TestOptionalKeys leaves an absent key out where a row is written back as JSON, and tells one that may
// be there and null apart from it.
func TestOptionalKeys(t *testing.T) {
	schema := json.RawMessage(`{"type":"object","additionalProperties":false,"required":["id"],"properties":{"id":{"type":"string"},"name":{"type":"string"},"tags":{"type":"array","items":{"type":"string"}},"raw":{},"nick":{"type":["string","null"]}}}`)
	d := Descriptor{Result: &Table{Cardinality: "one", Columns: []Slot{{Name: "doc", Type: &Type{Kind: "json", Schema: schema}}}}}
	d.Dialect.Name = "postgres"
	files, err := Generate(Codecs{}, "db", []string{"r.sql"}, []Descriptor{d})
	if err != nil {
		t.Fatal(err)
	}
	var all strings.Builder
	for _, f := range files {
		all.Write(f)
	}
	for _, tag := range []string{`json:"id"`, `json:"name,omitzero"`, `json:"tags,omitzero"`, `json:"raw,omitzero"`, "Nick JSONOptional[string] `json:\"nick,omitzero\"`"} {
		if !strings.Contains(all.String(), tag) {
			t.Errorf("no %s", tag)
		}
	}
}

// TestOtherKeys keeps the keys an object admits and doesn't name in a map beside its fields, whose
// name none of them takes.
func TestOtherKeys(t *testing.T) {
	schema := json.RawMessage(`{"type":"object","additionalProperties":{"type":"object","properties":{"at":{"type":"string"}},"required":["at"],"additionalProperties":false},"required":["id"],"properties":{"id":{"type":"string"},"additional_properties":{"type":"boolean"}}}`)
	d := Descriptor{Result: &Table{Cardinality: "one", Columns: []Slot{{Name: "doc", Type: &Type{Kind: "json", Schema: schema}}}}}
	d.Dialect.Name = "postgres"
	files, err := Generate(Codecs{}, "db", []string{"r.sql"}, []Descriptor{d})
	if err != nil {
		t.Fatal(err)
	}
	src := strings.Join(strings.Fields(string(files["r.sql.go"])), " ")
	for _, want := range []string{
		"AdditionalProperties *bool `json:\"additional_properties,omitzero\"`",
		"AdditionalProperties_ map[string]RAdditionalProperty `json:\"-\"`",
		`reyloReadObject(b, &o.AdditionalProperties_, map[string]any{ "id": &o.ID, "additional_properties": &o.AdditionalProperties, })`,
	} {
		if !strings.Contains(src, want) {
			t.Errorf("no %s in:\n%s", want, files["r.sql.go"])
		}
	}
}

// TestConstantNames gives an enum's constant and a nested type that would share a name one each,
// whichever is declared first.
func TestConstantNames(t *testing.T) {
	status, failure := `"status":{"enum":["ok","error"]}`, `"status_error":{"type":"object","properties":{"code":{"type":"string"}},"additionalProperties":false}`
	for properties, want := range map[string][]string{
		status + "," + failure: {`RStatusError RStatus = "error"`, "type RStatusError2 struct"},
		failure + "," + status: {"type RStatusError struct", `RStatusError_ RStatus = "error"`},
	} {
		d := Descriptor{Result: &Table{Cardinality: "one", Columns: []Slot{{Name: "doc", Type: &Type{Kind: "json", Schema: json.RawMessage(`{"type":"object","additionalProperties":false,"properties":{` + properties + `}}`)}}}}}
		d.Dialect.Name = "postgres"
		files, err := Generate(Codecs{}, "db", []string{"r.sql"}, []Descriptor{d})
		if err != nil {
			t.Fatal(err)
		}
		src := strings.Join(strings.Fields(string(files["r.sql.go"])), " ")
		for _, w := range want {
			if !strings.Contains(src, w) {
				t.Errorf("no %s in:\n%s", w, files["r.sql.go"])
			}
		}
	}
}

// TestEnumTypeNames keeps an enum type's name for it, whatever a statement read before it nests.
func TestEnumTypeNames(t *testing.T) {
	of := &Type{Kind: "string"}
	doc := func(name, schema string) Slot {
		return Slot{Name: name, Type: &Type{Kind: "json", Schema: json.RawMessage(schema)}}
	}
	columns := []Slot{
		doc("status", `{"enum":["ok","error"]}`),
		doc("kind", `{"type":"object","properties":{"id":{"type":"string"}},"additionalProperties":false}`),
		{Name: "failure", Type: &Type{Kind: "enum", Label: "public.job_status_error", Of: of, Values: []EnumValue{{Value: "disk"}}}},
		{Name: "sort", Type: &Type{Kind: "enum", Label: "public.job_kind", Of: of, Values: []EnumValue{{Value: "cron"}}}},
	}
	d := Descriptor{Dialect: Dialect{Name: "postgres"}, Result: &Table{Cardinality: "one", Columns: columns}}
	files, err := Generate(Codecs{}, "db", []string{"job.sql"}, []Descriptor{d})
	if err != nil {
		t.Fatal(err)
	}
	src := strings.Join(strings.Fields(string(files["job.sql.go"])+string(files["reylo.go"])), " ")
	for _, want := range []string{`JobStatusError_ JobStatus = "error"`, "type JobKind2 struct", "type JobStatusError string", "type JobKind string"} {
		if !strings.Contains(src, want) {
			t.Errorf("no %s in:\n%s", want, files["job.sql.go"])
		}
	}
}

// TestPackageName reads a package's name from files that no build here takes.
func TestPackageName(t *testing.T) {
	for name, want := range map[string]string{"main_windows.go": "main", "a_plan9.go": "main", "tools.go": "report", "script.go": "report"} {
		dir := filepath.Join(t.TempDir(), "report")
		body := map[string]string{"tools.go": "//go:build tools\n\npackage tools\n", "script.go": "//go:build ignore\n\npackage main\n"}[name]
		if body == "" {
			body = "package main\n"
		}
		if err := errors.Join(os.Mkdir(dir, 0o755), os.WriteFile(filepath.Join(dir, name), []byte(body), 0o644)); err != nil {
			t.Fatal(err)
		}
		if got, err := packageOf(dir); err != nil || got != want {
			t.Errorf("beside %s alone, the package is %s %v, not %s", name, got, err, want)
		}
	}
}

// TestShownURL leaves a password out of what a build's log keeps.
func TestShownURL(t *testing.T) {
	for given, want := range map[string]string{
		"sqlite:./app.db": "sqlite:./app.db", "postgres://u@h/db?sslmode=require&x=1": "'postgres://u@h/db?sslmode=require&x=1'",
		"postgres://u:secret@h/db": "<url>", "mysql://h/db?user=u&password=secret": "<url>", "postgres://u:se%cret@h/db": "<url>",
	} {
		if got := shownURL(given); got != want {
			t.Errorf("%s is shown as %s, not %s", given, got, want)
		}
	}
}

// TestDrivers writes each database's statements for its own driver, and refuses a database that has none.
func TestDrivers(t *testing.T) {
	for dialect, want := range map[string]string{
		"postgres": "github.com/jackc/pgx/v5", "mysql": "database/sql", "sqlite": "database/sql", "sqlserver": "database/sql",
		"clickhouse": "github.com/ClickHouse/clickhouse-go/v2/lib/driver", "duckdb": "",
	} {
		d := Descriptor{Dialect: Dialect{Name: dialect}, SQL: "select 1", Result: &Table{Cardinality: "none"}}
		outs, err := Generate(Codecs{}, "db", []string{"r.sql"}, []Descriptor{d})
		if want == "" {
			if err == nil || !strings.Contains(err.Error(), "doesn't write duckdb's statements yet") {
				t.Errorf("%s: %v", dialect, err)
			}
			continue
		}
		if src := string(outs["reylo.go"]); err != nil || !strings.HasPrefix(src, "// Code generated by reylo generate:go. DO NOT EDIT.\n") || !strings.Contains(src, strconv.Quote(want)) {
			t.Errorf("%s: not on %s, %v", dialect, want, err)
		}
	}
}

// TestMethodNames refuses a parameter whose Go field would take the name of one of its Query's methods.
func TestMethodNames(t *testing.T) {
	text := &Type{Kind: "string"}
	for _, c := range []struct {
		dialect string
		param   string
		card    string
		want    string
	}{
		{"postgres", "run", "none", "method of RQuery"},
		{"postgres", "queue", "one", "method of RQuery"},
		{"sqlite", "queue", "one", ""},
		{"sqlite", "all", "many", "method of RQuery"},
		{"sqlite", "all", "one", ""},
	} {
		d := Descriptor{Dialect: Dialect{Name: c.dialect}, SQL: "select 1", Params: []Slot{{Name: c.param, Type: text}}, Result: &Table{Cardinality: c.card}}
		if c.card != "none" {
			d.Result.Columns = []Slot{{Name: "x", Type: text}}
		}
		_, err := Generate(Codecs{}, "db", []string{"r.sql"}, []Descriptor{d})
		if c.want == "" && err != nil || c.want != "" && (err == nil || !strings.Contains(err.Error(), c.want)) {
			t.Errorf("%s :%s on %s: got %v, want %q", c.dialect, c.param, c.card, err, c.want)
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
	write := func(outs map[string][]byte) string {
		t.Helper()
		of, err := changed(dir, outs)
		if err != nil {
			t.Fatal(err)
		}
		var said []string
		for _, c := range of {
			said = append(said, filepath.Base(c.path)+" "+c.why)
			if err := c.write(); err != nil {
				t.Fatal(err)
			}
		}
		return strings.Join(said, ", ")
	}
	src := func(s string) []byte { return []byte(header + ". DO NOT EDIT.\n\npackage db\n// " + s + "\n") }
	put("a.sql", "select 1")
	put("b.sql", "select 2")
	put("db.go", "package db\n")

	// None of these is the package's, and each comes before its own file.
	aside := map[string]string{
		"_gen.go": "package main\n", ".gen.go": "package main\n", "a_plan9.go": "package plan\n", "aa.go": "//go:build ignore\n\npackage main\n", "ab.go": "// +build ignore\n\npackage main\n",
		"ac.go": "// Tools.\n\n//go:build tools\n\npackage tools\n", "ad.go": "//go:build mage\n\npackage main\n", "ae.go": "package documentation\n",
	}
	for name, body := range aside {
		put(name, body)
	}
	dirs, err := inputs([]string{filepath.Join(dir, "a.sql")})
	if len(dirs) != 1 || dirs[0].name != "db" {
		t.Fatalf("its package: %+v", dirs)
	}
	for name := range aside {
		os.Remove(filepath.Join(dir, name))
	}
	if err != nil || len(dirs) != 1 || len(dirs[0].files) != 2 {
		t.Fatalf("a .sql file's package: %+v %v", dirs, err)
	}
	outs := map[string][]byte{"a.sql.go": src("a"), "b.sql.go": src("b"), "reylo.go": src("shared")}
	put("reylo.go", "package db\n")
	if err := foreign(dir, outs); err == nil || !strings.Contains(err.Error(), "reylo.go is not a file reylo generate:go wrote") {
		t.Fatalf("a reylo.go of the package's own: %v", err)
	}
	os.Remove(filepath.Join(dir, "reylo.go"))
	if err := foreign(dir, outs); err != nil {
		t.Fatal(err)
	}
	if said := write(outs); said != "a.sql.go missing, b.sql.go missing, reylo.go missing" {
		t.Fatalf("wrote %s", said)
	}
	// Git may check a file out with other line endings.
	put("b.sql.go", strings.ReplaceAll(string(src("b")), "\n", "\r\n"))
	if said := write(outs); said != "" {
		t.Fatalf("wrote %s again", said)
	}
	// One an earlier version wrote, whose command had another name, is its own too.
	put("a.sql.go", "// Code generated by reylo generate go-pgx from a.sql. DO NOT EDIT.\n\npackage db\n")
	if err := foreign(dir, outs); err != nil {
		t.Fatalf("its own files: %v", err)
	}

	os.Remove(filepath.Join(dir, "a.sql"))
	if said := write(map[string][]byte{"b.sql.go": src("b2"), "reylo.go": src("shared")}); said != "a.sql.go left over from a query that is gone, b.sql.go out of date" {
		t.Fatalf("wrote %s", said)
	}
	has("b.sql", "b.sql.go", "db.go", "reylo.go")

	// Renamed in its case alone, which some file systems see no difference in.
	os.Rename(filepath.Join(dir, "b.sql"), filepath.Join(dir, "B.sql"))
	if said := write(map[string][]byte{"B.sql.go": src("b2"), "reylo.go": src("shared")}); said != "b.sql.go left over from a query that is gone, B.sql.go missing" {
		t.Fatalf("wrote %s", said)
	}
	has("B.sql", "B.sql.go", "db.go", "reylo.go")

	os.Remove(filepath.Join(dir, "B.sql"))
	if dirs, err := inputs([]string{dir}); err != nil || len(dirs) != 1 || len(dirs[0].files) != 0 {
		t.Fatalf("a package whose statements are gone: %+v %v", dirs, err)
	}
	if said := write(nil); strings.Count(said, "left over") != 2 {
		t.Fatalf("removed %s", said)
	}
	has("db.go")
	put("a.sql.go", string(src("a")))
	if dirs, err := inputs([]string{dir}); err != nil || len(dirs) != 1 {
		t.Fatalf("a statement's code alone: %+v %v", dirs, err)
	}
	write(nil)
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
		// The cases of the Reylo directory: those that read a tree holding a reylo directory.
		top, _, _ := strings.Cut(c.Paths[0], "/")
		if strings.ContainsAny(strings.Join(c.Paths, ""), "*?[") || !slices.ContainsFunc(spec.Tree, func(f string) bool { return strings.HasPrefix(f, top+"/") && strings.Contains(f, "/reylo/") }) {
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
	if ran < 9 {
		t.Errorf("ran %d of the Reylo directory's cases", ran)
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

// TestProjectCases finds each case's package directory and project file as the engine and the type
// check do, held to engine/native/src/project-cases.json (which they read too); its env files are
// theirs to read, and none of this package's.
func TestProjectCases(t *testing.T) {
	text, err := os.ReadFile(filepath.Join("..", "..", "..", "engine", "native", "src", "project-cases.json"))
	if err != nil {
		t.Fatal(err)
	}
	var table struct {
		Manifests []string `json:"manifests"`
		OwnConfig []string `json:"own_config"`
		Cases     []struct {
			Case    string            `json:"case"`
			Tree    map[string]string `json:"tree"`
			Config  string            `json:"config"`
			From    string            `json:"from"`
			Package *string           `json:"package"`
			File    *string           `json:"file"`
			Root    *string           `json:"root"`
		} `json:"cases"`
	}
	if err := json.Unmarshal(text, &table); err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(manifests, table.Manifests) {
		t.Fatalf("manifests are %v, and project-cases.json says %v", manifests, table.Manifests)
	}
	if !slices.Equal(ownConfig, table.OwnConfig) {
		t.Fatalf("ownConfig is %v, and project-cases.json says %v", ownConfig, table.OwnConfig)
	}
	p := &projects{of: map[string]resolved{}}
	at := func(root string, rel *string) string {
		if rel == nil {
			return ""
		}
		return filepath.Join(root, filepath.FromSlash(*rel))
	}
	// Each manifest makes the directory holding it a project's root.
	for _, m := range manifests {
		root := t.TempDir()
		os.MkdirAll(filepath.Join(root, "db"), 0o755)
		os.WriteFile(filepath.Join(root, m), nil, 0o644)
		if got := p.packageDir(filepath.Join(root, "db")); got != root {
			t.Errorf("%s: the package directory is %q", m, got)
		}
	}
	for _, c := range table.Cases {
		root := t.TempDir()
		// The search stops at the tree, as at a home directory, so nothing above it is read.
		p.stops = []string{filepath.Dir(root)}
		p.config = ""
		if c.Config != "" {
			p.config = filepath.Join(root, c.Config)
		}
		for f, body := range c.Tree {
			path := filepath.Join(root, filepath.FromSlash(f))
			os.MkdirAll(filepath.Dir(path), 0o755)
			os.WriteFile(path, []byte(body), 0o644)
		}
		from := filepath.Join(root, filepath.FromSlash(c.From))
		if got, want := p.packageDir(from), at(root, c.Package); got != want {
			t.Errorf("%s: the package directory is %q, want %q", c.Case, got, want)
		}
		file := p.find(from)
		if want := at(root, c.File); file != want {
			t.Errorf("%s: the project file is %q, want %q", c.Case, file, want)
		}
		if c.Root != nil {
			if got, want := p.root(from, file), at(root, c.Root); got != want {
				t.Errorf("%s: the project's root is %q, want %q", c.Case, got, want)
			}
		}
	}
}

// TestNestedModule leaves a nested module out of ./..., as go does, since it is a project of its
// own; it is read when named.
func TestNestedModule(t *testing.T) {
	root := t.TempDir()
	for _, f := range []string{"a/go.mod", "a/db/q.sql", "a/sub/go.mod", "a/sub/db/r.sql"} {
		p := filepath.Join(root, filepath.FromSlash(f))
		os.MkdirAll(filepath.Dir(p), 0o755)
		os.WriteFile(p, []byte("select 1"), 0o644)
	}
	t.Chdir(root)
	t.Setenv("REYLO_CONFIG", "")
	for arg, want := range map[string]string{"a/...": "a/db/q.sql", "a/sub/...": "a/sub/db/r.sql"} {
		dirs, err := inputs([]string{arg})
		if err != nil {
			t.Fatal(err)
		}
		var got []string
		for _, d := range dirs {
			for _, f := range d.files {
				got = append(got, filepath.ToSlash(f))
			}
		}
		if strings.Join(got, " ") != want {
			t.Errorf("%s read %v, want %s", arg, got, want)
		}
	}
}
