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

// TestGolden writes the sample package from descriptors the engine printed for testdata/sample's
// statements (on testdata/sample/schema.sql), and compares every file with its golden copy.
func TestGolden(t *testing.T) {
	dir := filepath.Join("testdata", "sample")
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
	outs, err := Generate("db", files, ds)
	if err != nil {
		t.Fatal(err)
	}
	golden := filepath.Join(dir, "golden")
	if *update {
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
}
