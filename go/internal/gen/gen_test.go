package gen

import (
	"flag"
	"os"
	"path/filepath"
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
