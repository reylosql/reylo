package gen

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"
)

// TestEnvFileCases reads each env file as the engine and the type check do, held to
// engine/native/src/env-file-cases.json, which they read too.
func TestEnvFileCases(t *testing.T) {
	text, err := os.ReadFile(filepath.Join("..", "..", "..", "engine", "native", "src", "env-file-cases.json"))
	if err != nil {
		t.Fatal(err)
	}
	var cases []struct {
		Case string            `json:"case"`
		Env  string            `json:"env"`
		Vars map[string]string `json:"vars"`
	}
	if err := json.Unmarshal(text, &cases); err != nil {
		t.Fatal(err)
	}
	for _, c := range cases {
		if got := parseEnv(c.Env); !reflect.DeepEqual(got, c.Vars) {
			t.Errorf("%s: read %v, want %v", c.Case, got, c.Vars)
		}
	}
}

// TestReyloDirectoryFromVariables reads the Reylo directory a project file's dir names through a
// variable, from the environment or the .env files, as the engine reads it, and refuses one nothing
// sets.
func TestReyloDirectoryFromVariables(t *testing.T) {
	root := t.TempDir()
	for f, text := range map[string]string{
		"app/go.mod":        "module app\n",
		"app/.reylo.yaml":   "dir: ${REYLO_GO_TEST_DIR:-reylo}\n",
		"app/.env":          "REYLO_GO_TEST_DIR=db\n",
		"app/db/schema.sql": "create table t (id int);\n",
		"app/reylo/q.sql":   "select 1;\n",
	} {
		p := filepath.Join(root, filepath.FromSlash(f))
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	t.Chdir(root)
	t.Setenv("REYLO_CONFIG", "")
	read := func() ([]string, error) {
		dirs, err := inputs([]string{"app/..."})
		var got []string
		for _, d := range dirs {
			for _, f := range d.files {
				got = append(got, filepath.ToSlash(f))
			}
		}
		slices.Sort(got)
		return got, err
	}
	if got, err := read(); err != nil || !slices.Equal(got, []string{"app/reylo/q.sql"}) {
		t.Errorf("with dir from .env: read %v, %v", got, err)
	}
	// An env file the env key names by an absolute path is read where it is, not below the project.
	vars := filepath.Join(root, "elsewhere", "vars.env")
	writeFile(t, vars, "REYLO_GO_TEST_DIR=db\n")
	writeFile(t, filepath.Join(root, "app", ".env"), "")
	writeFile(t, filepath.Join(root, "app", ".reylo.yaml"), "env: [${REYLO_GO_TEST_ENV_FILE}]\ndir: ${REYLO_GO_TEST_DIR}\n")
	t.Setenv("REYLO_GO_TEST_ENV_FILE", vars)
	if got, err := read(); err != nil || !slices.Equal(got, []string{"app/reylo/q.sql"}) {
		t.Errorf("with dir from an env file named by its absolute path: read %v, %v", got, err)
	}
	writeFile(t, filepath.Join(root, "app", ".reylo.yaml"), "dir: ${REYLO_GO_TEST_DIR:-reylo}\n")
	t.Setenv("REYLO_GO_TEST_DIR", "reylo")
	if got, err := read(); err != nil || !slices.Equal(got, []string{"app/db/schema.sql"}) {
		t.Errorf("with dir from the environment: read %v, %v", got, err)
	}
	if err := os.WriteFile(filepath.Join(root, "app", ".reylo.yaml"), []byte("dir: ${REYLO_GO_TEST_NO_DIR}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := read(); err == nil || !strings.Contains(err.Error(), `"dir" names ${REYLO_GO_TEST_NO_DIR}, which neither the environment nor .env.local nor .env sets`) {
		t.Errorf("with dir naming a variable nothing sets: %v", err)
	}
	// A file the engine can't read without a variable nothing sets is refused too, never read as one naming no dir.
	for text, want := range map[string]string{
		"env: [.env.${REYLO_GO_TEST_NO_STAGE}]\n":                 `"env" names ${REYLO_GO_TEST_NO_STAGE}, which the environment does not set`,
		"migrate:\n  strict_checks: ${REYLO_GO_TEST_NO_STRICT}\n": `"migrate.strict_checks" names ${REYLO_GO_TEST_NO_STRICT}, which neither the environment nor .env.local nor .env sets`,
	} {
		if err := os.WriteFile(filepath.Join(root, "app", ".reylo.yaml"), []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
		if _, err := read(); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("with %q: %v", text, err)
		}
	}
	// A project the search reads no file of is no reason to refuse it, though it lies below one it reads.
	writeFile(t, filepath.Join(root, "app", ".reylo.yaml"), "dir: db\n")
	writeFile(t, filepath.Join(root, "app", "web", "package.json"), "{}")
	writeFile(t, filepath.Join(root, "app", "web", ".reylo.yaml"), "dir: ${REYLO_GO_TEST_NO_DIR}\n")
	writeFile(t, filepath.Join(root, "app", "web", "src", "index.ts"), "")
	if got, err := read(); err != nil || !slices.Equal(got, []string{"app/reylo/q.sql"}) {
		t.Errorf("with a nested project of no statements naming a variable nothing sets: read %v, %v", got, err)
	}
	writeFile(t, filepath.Join(root, "app", "web", "src", "q.sql"), "select 1;\n")
	if _, err := read(); err == nil || !strings.Contains(err.Error(), `"dir" names ${REYLO_GO_TEST_NO_DIR}`) {
		t.Errorf("with a statement in a nested project naming a variable nothing sets: %v", err)
	}
	// A statement named outright is read as named, whatever a scan beside it found.
	if err := os.Remove(filepath.Join(root, "app", "web", "src", "q.sql")); err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(root, "app", "web", "manual", "m.sql"), "select 1;\n")
	// However each path is written.
	for _, args := range [][]string{{"app/web/...", "app/web/manual/m.sql"}, {"./app/web/...", filepath.Join(root, "app", "web", "manual", "m.sql")}} {
		if dirs, err := inputs(args); err != nil || len(dirs) != 1 {
			t.Errorf("with a statement named beside a scan of its project, as %q: read %v, %v", args, dirs, err)
		}
	}
	// A statement at the scan's own root is the project's too, with no directory below it.
	writeFile(t, filepath.Join(root, "solo", "go.mod"), "module solo\n")
	writeFile(t, filepath.Join(root, "solo", ".reylo.yaml"), "dir: ${REYLO_GO_TEST_NO_DIR}\n")
	writeFile(t, filepath.Join(root, "solo", "q.sql"), "select 1;\n")
	if _, err := inputs([]string{"solo/..."}); err == nil || !strings.Contains(err.Error(), `"dir" names ${REYLO_GO_TEST_NO_DIR}`) {
		t.Errorf("with a scan of a project's root alone, naming a variable nothing sets: %v", err)
	}
	if err := os.RemoveAll(filepath.Join(root, "solo")); err != nil {
		t.Fatal(err)
	}
	// So is one at the root of a scan with a directory below it.
	if err := os.Remove(filepath.Join(root, "app", "web", "manual", "m.sql")); err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(root, "app", "web", "w.sql"), "select 1;\n")
	for _, scan := range []string{"app/web/...", "./app/web/...", filepath.Join(root, "app", "web") + "/..."} {
		if _, err := inputs([]string{scan}); err == nil || !strings.Contains(err.Error(), `"dir" names ${REYLO_GO_TEST_NO_DIR}`) {
			t.Errorf("with a scan of a project naming a variable nothing sets, as %q: %v", scan, err)
		}
	}
}

func writeFile(t *testing.T, path, text string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
		t.Fatal(err)
	}
}
