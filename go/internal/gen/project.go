package gen

import (
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
)

// manifests are the files that make a directory a package's, a JavaScript package's or a Rust
// crate's, as package_dir in engine/native/src/project.rs reads them.
var manifests = []string{"package.json", "Cargo.toml"}

var projectFiles = []string{".reylo.yaml", ".reylo.yml"}

// projects finds the project a directory belongs to as the engine does (engine/native/src/project.rs),
// to tell its Reylo directory: reylo/, or the one the project file's dir names, which holds the
// schema, the migrations, the lock and the cache, none of them a query, so a search leaves it out
// (Homes in rust/reylo-build/src/files.rs; both are held to its file-cases.json).
type projects struct {
	config string            // REYLO_CONFIG, from the working directory
	stops  []string          // the home directory, as written and with its links resolved
	of     map[string]string // a project file or package directory, and its Reylo directory ("" for none)
}

func newProjects() *projects {
	p := &projects{of: map[string]string{}}
	if c := os.Getenv("REYLO_CONFIG"); c != "" {
		p.config, _ = filepath.Abs(c)
	}
	name := "HOME"
	if runtime.GOOS == "windows" {
		name = "USERPROFILE"
	}
	if h := os.Getenv(name); h != "" {
		p.stops = append(p.stops, filepath.Clean(h))
		if r, err := filepath.EvalSymlinks(h); err == nil {
			p.stops = append(p.stops, r)
		}
	}
	return p
}

// ancestors are from and the directories above it, up to the home directory and not including it,
// which is no project's though a stray package.json can sit there.
func (p *projects) ancestors(from string) []string {
	var out []string
	for d := from; ; d = filepath.Dir(d) {
		for _, s := range p.stops {
			if d == s {
				return out
			}
		}
		out = append(out, d)
		if filepath.Dir(d) == d {
			return out
		}
	}
}

func exists(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}

// packageDir is the nearest directory at or above from that holds one of manifests, or "".
func (p *projects) packageDir(from string) string {
	for _, d := range p.ancestors(from) {
		for _, m := range manifests {
			if exists(filepath.Join(d, m)) {
				return d
			}
		}
	}
	return ""
}

// beside is the project file in d, or "".
func beside(d string) string {
	for _, name := range projectFiles {
		if f := filepath.Join(d, name); exists(f) {
			return f
		}
	}
	return ""
}

// find is the project file for the directory from: REYLO_CONFIG, else the one beside its package's
// manifest, else, outside any package, the nearest one at or above it.
func (p *projects) find(from string) string {
	if p.config != "" {
		return p.config
	}
	if d := p.packageDir(from); d != "" {
		return beside(d)
	}
	for _, d := range p.ancestors(from) {
		if f := beside(d); f != "" {
			return f
		}
	}
	return ""
}

// isReyloDir says whether dir, an absolute path, is the Reylo directory of its parent's project. A
// directory is a project's only where a project file or a manifest names one, so a folder named
// reylo in a tree with neither is read.
func (p *projects) isReyloDir(dir string) bool {
	parent := filepath.Dir(dir)
	file := p.find(parent)
	key := file
	if key == "" {
		key = p.packageDir(parent)
	}
	if key == "" {
		return false
	}
	home, ok := p.of[key]
	if !ok {
		home = p.reyloDir(file, parent)
		p.of[key] = home
	}
	return home == dir
}

// reyloDir is the Reylo directory of the project whose file is file ("" for none) found from from:
// beside the project file, else the package's manifest, named by the file's dir, else reylo. A
// project file that can't be read, or one beside another of the other name, names none.
func (p *projects) reyloDir(file, from string) string {
	root, name := p.packageDir(from), "reylo"
	if file != "" {
		root = filepath.Dir(file)
		if p.config == "" && exists(filepath.Join(root, projectFiles[0])) && exists(filepath.Join(root, projectFiles[1])) {
			return ""
		}
		text, err := os.ReadFile(file)
		if err != nil {
			return ""
		}
		if d, ok := dirKey(string(text)); ok {
			name = d
		}
	}
	if filepath.IsAbs(name) {
		return filepath.Clean(name)
	}
	return filepath.Join(root, name)
}

// dirLine is a top-level dir key and what follows its colon.
var dirLine = regexp.MustCompile(`^(?:dir|"dir"|'dir')[ \t]*:(?:[ \t]+(.*))?$`)

// dirKey is the project file's top-level dir, read as YAML reads a plain or quoted scalar, and whether
// it names one: a dir that is absent, or null, names none, so the directory is reylo.
func dirKey(text string) (string, bool) {
	for _, line := range strings.Split(strings.TrimPrefix(text, "\ufeff"), "\n") {
		m := dirLine.FindStringSubmatch(strings.TrimSuffix(line, "\r"))
		if m == nil {
			continue
		}
		v := strings.TrimSpace(m[1])
		if v != "" && (v[0] == '"' || v[0] == '\'') {
			if end := strings.IndexByte(v[1:], v[0]); end >= 0 {
				return v[1 : end+1], true
			}
		}
		// A comment starts at a # with a blank before it, or at the value's start.
		for i := 0; i < len(v); i++ {
			if v[i] == '#' && (i == 0 || v[i-1] == ' ' || v[i-1] == '\t') {
				v = strings.TrimSpace(v[:i])
				break
			}
		}
		switch v {
		case "", "~", "null", "Null", "NULL":
			return "", false
		}
		return v, true
	}
	return "", false
}
