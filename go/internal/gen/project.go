package gen

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"

	"github.com/reylosql/reylo/go/internal/engine"
)

// manifests are the files that make a directory a project's root: a JavaScript package's, a Rust
// crate's or a Go module's. The engine (MANIFESTS in engine/native/src/project.rs) and the type
// check (MANIFESTS in src/project.ts) keep the same list, and all three are held to
// engine/native/src/project-cases.json.
var manifests = []string{"package.json", "Cargo.toml", "go.mod"}

var projectFiles = []string{".reylo.yaml", ".reylo.yml"}

// ownConfig are the files that give a package configuration of its own: a project file
// or what Reylo Migrate keeps in its Reylo directory (reylo/, as no
// project file names another): its schema, its migrations and its lock. Its cache alone is not one,
// since a type check writes it wherever it ran. The engine (OWN_CONFIG in engine/native/src/project.rs) and the
// type check (OWN_CONFIG in src/project.ts) keep the same list, all three held to
// engine/native/src/project-cases.json.
var ownConfig = append(append([]string{}, projectFiles...), "reylo/schema.sql", "reylo/migrations", "reylo/reylo.lock")

// projects finds the project a directory belongs to as the engine does (engine/native/src/project.rs),
// to tell its Reylo directory: reylo/, or the one the project file's dir names, which holds the
// schema, the migrations, the lock and the cache, none of them a query, so a search leaves it out
// (Homes in rust/reylo-build/src/files.rs; both are held to its file-cases.json).
type projects struct {
	config string   // REYLO_CONFIG, from the working directory
	stops  []string // the home directory, as written and with its links resolved
	// of is each project's Reylo directory ("" for none), by its project file or package directory,
	// or why it can't be told: a variable nothing sets in its dir, or one its file can't be read
	// without. A search that read its files would read its migrations as queries, so it is refused
	// if it reads any (untoldFor).
	of map[string]resolved
	// dir reads a project file's text as the engine does, its variables read from the environment
	// and the .env files it names beside root: its dir, nil where it names none, and whether the file
	// is one the engine reads.
	dir func(text, root string) (*string, bool, error)
}

func newProjects() *projects {
	p := &projects{of: map[string]resolved{}, dir: engineDir}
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

// configured says whether d is a package that holds configuration of its own (ownConfig).
func configured(d string) bool {
	return slices.ContainsFunc(manifests, func(m string) bool { return exists(filepath.Join(d, m)) }) &&
		slices.ContainsFunc(ownConfig, func(name string) bool { return exists(filepath.Join(d, filepath.FromSlash(name))) })
}

// projectDir is the package whose project the package at or above from belongs to: the nearest
// package at or above it that holds configuration of its own (ownConfig), so that a workspace
// package with none takes its repository's, though never past a node_modules, since a dependency is
// no part of the app's project; else the nearest package itself; "" outside any
// package. The engine (project_package in engine/native/src/project.rs) and the type check
// (projectPackage in src/project.ts) find the same one.
func (p *projects) projectDir(from string) string {
	own := p.packageDir(from)
	if own == "" {
		return ""
	}
	for _, d := range p.ancestors(own) {
		if filepath.Base(d) == "node_modules" {
			break
		}
		if configured(d) {
			return d
		}
	}
	return own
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

// find is the project file for the directory from: REYLO_CONFIG, else the one beside the manifest
// of its project's package (projectDir), else, outside any package, the nearest one at or above it.
func (p *projects) find(from string) string {
	if p.config != "" {
		return p.config
	}
	if d := p.projectDir(from); d != "" {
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
func (p *projects) isReyloDir(dir string) (bool, error) {
	home, err := p.home(filepath.Dir(dir))
	if u := (*unsetError)(nil); errors.As(err, &u) {
		return false, nil
	}
	return err == nil && home == dir, err
}

// resolved is a project's Reylo directory, or why it can't be told (projects.of).
type resolved struct {
	dir string
	err error
}

// home is the Reylo directory of the project the directory from belongs to, "" for none; an
// unsetError where it can't be told.
func (p *projects) home(from string) (string, error) {
	file, key := p.key(from)
	if key == "" {
		return "", nil
	}
	h, ok := p.of[key]
	if !ok {
		dir, err := p.reyloDir(file, from)
		var u *unsetError
		if err != nil && !errors.As(err, &u) {
			return "", err
		}
		h = resolved{dir, err}
		p.of[key] = h
	}
	return h.dir, h.err
}

// key is the project file of the project the directory from belongs to ("" for none), and the key
// that project is kept by: that file, else its project package's directory, else "" outside any
// project.
func (p *projects) key(from string) (file, key string) {
	file = p.find(from)
	if file != "" {
		return file, file
	}
	return "", p.projectDir(from)
}

// untoldFor is why a search that read the files in dir can't go on: they are a project's whose
// Reylo directory can't be told. A project the search reads no file of is no reason to refuse it.
func (p *projects) untoldFor(dir string) error {
	abs, err := filepath.Abs(dir)
	if err != nil {
		return err
	}
	_, err = p.home(abs)
	return err
}

// reyloDir is the Reylo directory of the project whose file is file ("" for none) found from from:
// beside the project file, else its project package's manifest, named by the file's dir, else reylo. A
// project file the engine doesn't read, one that can't be read, or one beside another of the other
// name, names none, as its project then has no files of its own to leave out.
func (p *projects) reyloDir(file, from string) (string, error) {
	root, name := p.root(from, file), "reylo"
	if file != "" {
		if p.config == "" && exists(filepath.Join(root, projectFiles[0])) && exists(filepath.Join(root, projectFiles[1])) {
			return "", nil
		}
		text, err := os.ReadFile(file)
		if err != nil {
			return "", nil
		}
		dir, read, err := p.dir(string(text), root)
		if err != nil {
			return "", fmt.Errorf("%s: %w", file, err)
		}
		if !read {
			return "", nil
		}
		if dir != nil {
			name = *dir
		}
	}
	if filepath.IsAbs(name) {
		return filepath.Clean(name), nil
	}
	return filepath.Join(root, name), nil
}

// root is the directory a relative path in the project of from, whose project file is file ("" for
// none), resolves against: the project file's, else its project package's, else from, as the
// engine's Project.root.
func (p *projects) root(from, file string) string {
	if file != "" {
		return filepath.Dir(file)
	}
	if d := p.projectDir(from); d != "" {
		return d
	}
	return from
}

// unsetError is the refusal of a project file that names a variable nothing sets, which a search
// raises only once it reads a file of that project (untoldFor).
type unsetError struct{ message string }

func (e *unsetError) Error() string { return e.message }

// unset is the engine's account of a key whose value names variables nothing sets.
type unset struct {
	Key   string   `json:"key"`
	Names []string `json:"names"`
}

// refused is the error for key naming the variables names, which neither the environment nor the
// files envFiles sets, as the engine words it (unset_message in engine/native/src/project.rs).
func refused(key string, names, envFiles []string) error {
	named := make([]string, len(names))
	for i, n := range names {
		named[i] = "${" + n + "}"
	}
	if key == "env" {
		return &unsetError{fmt.Sprintf("\"env\" names %s, which the environment does not set", strings.Join(named, ", "))}
	}
	return &unsetError{fmt.Sprintf("\"%s\" names %s, which neither the environment nor %s sets", key, strings.Join(named, ", "), strings.Join(envFiles, " nor "))}
}

// engineDir reads a project file's dir through the engine's envFiles and config requests, as the
// engine reads it itself (Project::resolve_from in engine/native/src/project.rs): its variables from
// the environment, then the .env files it names beside root, the first to set one winning, which the
// env key itself names from the environment alone. A file the engine can't read without a variable
// nothing sets, or a dir that names one, is refused, as the engine refuses it, since a search that
// went on would read the project's migrations as queries; any other file it can't read names no dir.
func engineDir(text, root string) (*string, bool, error) {
	environment := map[string]string{}
	for _, pair := range os.Environ() {
		if name, value, ok := strings.Cut(pair, "="); ok && name != "" {
			environment[name] = value
		}
	}
	ask := func(request map[string]any, answer any) error {
		out, err := engine.Call("sqlite", request)
		if err != nil {
			return err
		}
		if err := json.Unmarshal(out, answer); err != nil {
			return fmt.Errorf("reading the engine's answer to a project file: %w", err)
		}
		return nil
	}
	var listed struct {
		Status string    `json:"status"`
		Env    *[]string `json:"env"`
		Error  struct {
			Unset *unset `json:"unset"`
		} `json:"error"`
	}
	if err := ask(map[string]any{"op": "envFiles", "text": text, "environment": environment}, &listed); err != nil {
		return nil, false, err
	}
	if u := listed.Error.Unset; u != nil {
		return nil, false, refused(u.Key, u.Names, nil)
	}
	if listed.Status != "envFiles" {
		return nil, false, nil
	}
	envFiles := []string{".env.local", ".env"}
	if listed.Env != nil {
		envFiles = *listed.Env
	}
	files := map[string]string{}
	for _, f := range envFiles {
		// A path the env key writes whole is read as written, as the engine's Path::join reads it.
		if !filepath.IsAbs(f) {
			f = filepath.Join(root, f)
		}
		for name, value := range readEnvFile(f) {
			if _, ok := files[name]; !ok {
				files[name] = value
			}
		}
	}
	var answer struct {
		Status string `json:"status"`
		Config struct {
			Dir   *string             `json:"dir"`
			Unset map[string][]string `json:"unset"`
		} `json:"config"`
		Error struct {
			Unset *unset `json:"unset"`
		} `json:"error"`
	}
	if err := ask(map[string]any{"op": "config", "text": text, "environment": environment, "files": files}, &answer); err != nil {
		return nil, false, err
	}
	if u := answer.Error.Unset; u != nil {
		return nil, false, refused(u.Key, u.Names, envFiles)
	}
	if names := answer.Config.Unset["dir"]; len(names) > 0 {
		return nil, false, refused("dir", names, envFiles)
	}
	return answer.Config.Dir, answer.Status == "config", nil
}
