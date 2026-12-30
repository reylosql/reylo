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
// crate's, a Go module's or a Blood package's. The engine (MANIFESTS in engine/native/src/project.rs) and the type
// check (MANIFESTS in src/project.ts) keep the same list, and all three are held to
// engine/native/src/project-cases.json.
var manifests = []string{"package.json", "Cargo.toml", "go.mod", "package.blood"}

var projectFiles = []string{".reylo.yaml", ".reylo.yml"}

// ownConfig are the files that give a directory configuration of its own: a project file, wherever it
// sits, or beside a manifest what Reylo Migrate keeps in its Reylo directory (reylo/, as no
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
	// read reads a project file's text as the engine does, its variables read from the environment
	// and the .env files it names beside root: its settings, and whether the file is one the engine
	// reads.
	read func(text, root string) (settings, bool, error)
}

// settings are what the generators read of a project file: its dir and whether a statement is sent with
// the comment naming its file, each nil where it says neither, whether a Postgres array may have more than
// one dimension, and the Go types it names.
type settings struct {
	Dir          *string `json:"dir"`
	Sqlcommenter *bool   `json:"sqlcommenter"`
	Nested       bool    `json:"allow_nested_arrays"`
	Go           struct {
		Codecs Codecs `json:"codecs"`
	} `json:"go"`
	Unset map[string][]string `json:"unset"`
}

func newProjects() *projects {
	p := &projects{of: map[string]resolved{}, read: engineSettings}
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

// isPackage says whether d holds one of manifests.
func isPackage(d string) bool {
	return slices.ContainsFunc(manifests, func(m string) bool { return exists(filepath.Join(d, m)) })
}

// packageDir is the nearest directory at or above from that holds one of manifests, or "".
func (p *projects) packageDir(from string) string {
	for _, d := range p.ancestors(from) {
		if isPackage(d) {
			return d
		}
	}
	return ""
}

// configured says whether d holds configuration of its own (ownConfig).
func configured(d string) bool {
	return beside(d) != "" || isPackage(d) &&
		slices.ContainsFunc(ownConfig, func(name string) bool { return exists(filepath.Join(d, filepath.FromSlash(name))) })
}

// projectDir is the directory whose project from belongs to: the nearest one at or above it with
// configuration of its own (ownConfig), so that a folder with a project file has its own database, and
// a workspace package with none takes its repository's, though never past a node_modules, since a
// dependency is no part of the app's project; else the nearest package; "" outside both. The engine
// (project_dir in engine/native/src/project.rs) and the type check (projectDir in src/project.ts)
// find the same one.
func (p *projects) projectDir(from string) string {
	for _, d := range p.ancestors(from) {
		if filepath.Base(d) == "node_modules" {
			break
		}
		if configured(d) {
			return d
		}
	}
	return p.packageDir(from)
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

// find is the project file for the directory from: REYLO_CONFIG, else the one in its project's
// directory (projectDir).
func (p *projects) find(from string) string {
	if p.config != "" {
		return p.config
	}
	if d := p.projectDir(from); d != "" {
		return beside(d)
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

// resolved is a project's Reylo directory and its settings, or why they can't be told (projects.of).
type resolved struct {
	dir    string
	codecs Codecs
	root   string // what a statement's file is named from
	bare   bool   // whether a statement is sent without the comment naming its file
	err    error
}

// tag is the comment naming a statement's file that it is sent with, or "" for none.
func (r resolved) tag(file string) (string, error) {
	if r.bare {
		return "", nil
	}
	abs, err := filepath.Abs(file)
	if err != nil {
		return "", err
	}
	rel, err := filepath.Rel(r.root, abs)
	if err != nil {
		return "", err
	}
	return commentTag(filepath.ToSlash(rel)), nil
}

// home is the Reylo directory of the project the directory from belongs to, "" for none; an
// unsetError where it can't be told.
func (p *projects) home(from string) (string, error) {
	h, err := p.resolve(from)
	return h.dir, err
}

// project is the project of the queries in dir.
func (p *projects) project(dir string) (resolved, error) {
	abs, err := filepath.Abs(dir)
	if err != nil {
		return resolved{}, err
	}
	h, err := p.resolve(abs)
	if u := (*unsetError)(nil); errors.As(err, &u) && u.key == "dir" {
		// The rest of the file is read.
		err = nil
	}
	return h, err
}

// resolve reads the project the directory from belongs to, once.
func (p *projects) resolve(from string) (resolved, error) {
	file, key := p.key(from)
	if key == "" {
		return resolved{root: from}, nil
	}
	h, ok := p.of[key]
	if !ok {
		h = p.readProject(file, from)
		var u *unsetError
		if h.err != nil && !errors.As(h.err, &u) {
			return h, h.err
		}
		p.of[key] = h
	}
	return h, h.err
}

// key is the project file of the project the directory from belongs to ("" for none), and the key
// that project is kept by: that file, else its directory, else "" outside any project.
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

// readProject reads the project whose file is file ("" for none), found from from. Its Reylo directory
// is beside the project file, else its package's manifest, named by the file's dir, else reylo. A
// project file the engine doesn't read, one that can't be read, or one beside another of the other
// name, names none, as its project then has no files of its own to leave out.
func (p *projects) readProject(file, from string) resolved {
	root, name := p.root(from, file), "reylo"
	h := resolved{root: root}
	if file != "" {
		if p.config == "" && exists(filepath.Join(root, projectFiles[0])) && exists(filepath.Join(root, projectFiles[1])) {
			return h
		}
		text, err := os.ReadFile(file)
		if err != nil {
			return h
		}
		read, ok, err := p.read(string(text), root)
		h.codecs, h.bare = read.Go.Codecs, read.Sqlcommenter != nil && !*read.Sqlcommenter
		h.codecs.Nested = read.Nested
		if err != nil {
			h.err = fmt.Errorf("%s: %w", file, err)
			return h
		}
		if !ok {
			return h
		}
		if read.Dir != nil {
			name = *read.Dir
		}
	}
	if !filepath.IsAbs(name) {
		name = filepath.Join(root, name)
	}
	h.dir = filepath.Clean(name)
	return h
}

// root is the directory a relative path in the project of from, whose project file is file ("" for
// none), resolves against: the project file's, else the project's (projectDir), else from, as the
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
type unsetError struct{ key, message string }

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
		return &unsetError{key, fmt.Sprintf("\"env\" names %s, which the environment does not set", strings.Join(named, ", "))}
	}
	return &unsetError{key, fmt.Sprintf("\"%s\" names %s, which neither the environment nor %s sets", key, strings.Join(named, ", "), strings.Join(envFiles, " nor "))}
}

// engineSettings reads a project file through the engine's envFiles and config requests, as the
// engine reads it itself (Project::resolve_from in engine/native/src/project.rs): its variables from
// the environment, then the .env files it names beside root, the first to set one winning, which the
// env key itself names from the environment alone. A file the engine can't read without a variable
// nothing sets, or a dir that names one, is refused, as the engine refuses it, since a search that
// went on would read the project's migrations as queries; any other file it can't read names no dir.
func engineSettings(text, root string) (settings, bool, error) {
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
		return settings{}, false, err
	}
	if u := listed.Error.Unset; u != nil {
		return settings{}, false, refused(u.Key, u.Names, nil)
	}
	if listed.Status != "envFiles" {
		return settings{}, false, nil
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
		Status string   `json:"status"`
		Config settings `json:"config"`
		Error  struct {
			Unset *unset `json:"unset"`
		} `json:"error"`
	}
	if err := ask(map[string]any{"op": "config", "text": text, "environment": environment, "files": files}, &answer); err != nil {
		return settings{}, false, err
	}
	if u := answer.Error.Unset; u != nil {
		return settings{}, false, refused(u.Key, u.Names, envFiles)
	}
	if names := answer.Config.Unset["dir"]; len(names) > 0 {
		return answer.Config, false, refused("dir", names, envFiles)
	}
	return answer.Config, answer.Status == "config", nil
}
