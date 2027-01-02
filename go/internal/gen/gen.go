// Package gen writes Go code for .sql files: for each statement, a struct of its parameters whose
// Run method returns its rows, typed from what the reylo engine infers on the database. The code runs
// on the driver of the database it was typed on: pgx for Postgres, database/sql for MySQL, SQLite and
// SQL Server, and clickhouse-go for ClickHouse.
package gen

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"go/build"
	"go/parser"
	"go/token"
	"io"
	"io/fs"
	"maps"
	neturl "net/url"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"sort"
	"strings"

	"github.com/reylosql/reylo/go/internal/engine"
)

const usage = `Usage: reylo generate:go [<directory | ./... | file.sql> ...]
                      [--url <url>] [--check]

Writes a <name>.sql.go beside each .sql file, in the package of its directory,
and a reylo.go with what the package's statements share, typed by the project's
database or --url. The code runs on that database's Go driver: pgx for Postgres,
database/sql for MySQL, SQLite and SQL Server, clickhouse-go for ClickHouse.

Reads the current directory when no paths are given, as //go:generate runs it:

  //go:generate go tool reylo generate:go

A path ending in /... takes every directory under it, but the project's reylo/
directory and what go leaves out of ./... itself. A file stands for its
directory, since a package's files are written together.

--check compares without writing the files. Exits with 1 when any statement
fails or --check finds a difference, and with 2 when the database can't be
reached and reylo/.cache/ holds no analysis from before. Any of them writes
nothing.
`

// Command is the name of the generator's command, and Main runs it.
const Command = "generate:go"

// Main runs `reylo generate:go` and returns its exit code.
func Main(args []string, stdout, stderr io.Writer) int {
	cmd := "reylo " + Command
	misused := func(format string, a ...any) int {
		fmt.Fprintf(stderr, "%s: %s (%s --help)\n", cmd, fmt.Sprintf(format, a...), cmd)
		return 2
	}
	var paths []string
	url, check := "", false
	for i := 0; i < len(args); i++ {
		flag, value, inline := strings.Cut(args[i], "=")
		switch {
		case args[i] == "--help" || args[i] == "-h":
			fmt.Fprint(stdout, usage)
			return 0
		case args[i] == "--check":
			check = true
		case flag == "--url":
			if !inline && i+1 < len(args) {
				i++
				value = args[i]
			}
			if value == "" || strings.HasPrefix(value, "-") {
				return misused("--url takes a database URL")
			}
			url = value
		case strings.HasPrefix(args[i], "-"):
			return misused("unknown option %s", args[i])
		default:
			paths = append(paths, args[i])
		}
	}
	if len(paths) == 0 {
		paths = []string{"."}
	}
	refuse := func(err error) int {
		for _, line := range strings.Split(err.Error(), "\n") {
			fmt.Fprintln(stderr, paint(stderr, "1;31", "✗"), line)
		}
		return 1
	}
	dirs, err := inputs(paths)
	if err != nil {
		return refuse(err)
	}
	if len(dirs) == 0 {
		return refuse(fmt.Errorf("no .sql file under %s", strings.Join(paths, ", ")))
	}
	var files []string
	for _, d := range dirs {
		files = append(files, d.files...)
	}
	descs := map[string]Descriptor{}
	if len(files) > 0 {
		out, code, err := engine.Analyze(files, url, stderr)
		if err != nil {
			return refuse(err)
		}
		if code != 0 {
			// The engine printed each error, at its place.
			return code
		}
		if descs, err = parse(out, files); err != nil {
			return refuse(err)
		}
	}
	// Every package is generated before any is written, so that a run with an error writes nothing.
	proj, failed := newProjects(), false
	var changes []change
	for _, d := range dirs {
		// A directory whose .sql files are all gone keeps nothing this generator wrote for them.
		outs := map[string][]byte{}
		var err error
		if len(d.files) > 0 {
			var project resolved
			project, err = proj.project(d.path)
			var ds []Descriptor
			for _, f := range d.files {
				desc := descs[f]
				if err == nil {
					desc.tag, err = project.tag(f)
				}
				ds = append(ds, desc)
			}
			if err == nil {
				outs, err = Generate(project.codecs, d.name, d.files, ds)
			}
			if err == nil {
				err = foreign(d.path, outs)
			}
		}
		if err == nil {
			var of []change
			of, err = changed(d.path, outs)
			changes = append(changes, of...)
		}
		if err != nil {
			refuse(err)
			failed = true
		}
	}
	if failed {
		return 1
	}
	in := filepath.ToSlash(dirs[0].path)
	if len(dirs) > 1 {
		in = fmt.Sprintf("%d packages", len(dirs))
	}
	if len(changes) == 0 {
		fmt.Fprintln(stdout, paint(stdout, "2", "» No change to "+in))
		return 0
	}
	if check {
		for _, c := range changes {
			refuse(fmt.Errorf("%s is %s", filepath.ToSlash(c.path), c.why))
		}
		lead, run := "To write what the queries need now:", "go tool "+cmd
		for i, a := range args {
			switch {
			case a == "--check" || i > 0 && args[i-1] == "--url":
			case strings.HasPrefix(a, "--url"):
				run += " --url " + shownURL(url)
			default:
				run += " " + shellWord(a)
			}
		}
		fmt.Fprintf(stderr, "  %s\n    %s\n", paint(stderr, "2", lead), paint(stderr, "36", run))
		return 1
	}
	gone := 0
	for _, c := range changes {
		if err := c.write(); err != nil {
			return refuse(err)
		}
		if c.src == nil {
			gone++
		}
	}
	did := "Wrote " + count(len(changes)-gone, "file")
	switch {
	case gone == len(changes):
		did = "Removed " + count(gone, "file")
	case gone > 0:
		did += fmt.Sprintf(" and removed %d", gone)
	}
	fmt.Fprintf(stdout, "%s %s in %s\n", paint(stdout, "32", "✓"), did, in)
	return 0
}

// shownURL is a database's URL as a shell takes it, or a name in its place where it holds a password, which a build's
// log would keep.
func shownURL(given string) string {
	if u, err := neturl.Parse(given); err != nil || strings.Contains(strings.ToLower(u.RawQuery), "password") {
		return "<url>"
	} else if _, held := u.User.Password(); held {
		return "<url>"
	}
	return shellWord(given)
}

// shellWord is an argument as a shell takes it.
func shellWord(s string) string {
	if s != "" && strings.Trim(s, "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789@%+=:,./_-") == "" {
		return s
	}
	return "'" + strings.ReplaceAll(s, "'", `'\''`) + "'"
}

// paint is text in a terminal's style, or as it is where w is no terminal or NO_COLOR is set.
func paint(w io.Writer, style, text string) string {
	if f, ok := w.(*os.File); ok && os.Getenv("NO_COLOR") == "" && os.Getenv("TERM") != "dumb" {
		if info, err := f.Stat(); err == nil && info.Mode()&os.ModeCharDevice != 0 {
			return "\x1b[" + style + "m" + text + "\x1b[0m"
		}
	}
	return text
}

// Generate writes one package's files from its statements' descriptors, keyed by file name, with the
// Go types its project's file names.
func Generate(codecs Codecs, pkgName string, files []string, descs []Descriptor) (map[string][]byte, error) {
	dialect := descs[0].Dialect.Name
	t, ok := targets[dialect]
	if !ok {
		return nil, fmt.Errorf("Reylo for Go doesn't write %s's statements yet", dialect)
	}
	if err := codecs.check(t); err != nil {
		return nil, err
	}
	p := newPkg(pkgName, t)
	if codecs.Vector == "[]float32" {
		// The default by its name.
		codecs.Vector = ""
	}
	p.codecs, p.dialect = codecs, dialect
	outs := map[string][]byte{}
	var errs []error
	// Every statement's own names first, then the database's enums, so that a type nested in one
	// statement's row, or a constant of its values, gives way to them rather than taking their names.
	var queries []query
	for i, path := range files {
		d := descs[i]
		if d.Dialect.Name != dialect {
			// Each from reylo/.cache/, which may hold a statement from another database.
			errs = append(errs, fmt.Errorf("%s was analyzed on %s, and %s on %s: a package's queries run on one database", path, d.Dialect.Name, files[0], dialect))
			continue
		}
		if p.dialect == "sqlite" {
			readDeclared(d.Params, true)
			if d.Result != nil {
				readDeclared(d.Result.Columns, false)
			}
		}
		q := query{source: filepath.Base(path), name: exported(strings.TrimSuffix(filepath.Base(path), ".sql")), desc: d}
		if err := q.declare(p); err != nil {
			errs = append(errs, fmt.Errorf("%s: %w", path, err))
			continue
		}
		queries = append(queries, q)
	}
	for _, q := range queries {
		p.reserveNames(q.desc.Params)
		if q.desc.Result != nil {
			p.reserveNames(q.desc.Result.Columns)
		}
	}
	for _, q := range queries {
		src, err := emitQuery(p, q)
		if err != nil {
			errs = append(errs, fmt.Errorf("%s: %w", filepath.Join(filepath.Dir(files[0]), q.source), err))
			continue
		}
		outs[goFile(q.source)] = src
	}
	if len(errs) > 0 {
		return nil, errors.Join(errs...)
	}
	shared, err := emitPackage(p)
	if err != nil {
		return nil, err
	}
	outs["reylo.go"] = shared
	return outs, nil
}

// goFile is the name of the file a statement's code is written to. Go takes a system's or a processor's
// name at the end of a file's, before its first dot, for the only one to build it on, as it would
// maintenance_windows.sql.go's, which an underscore after it prevents.
func goFile(source string) string {
	none := build.Context{GOOS: "none", GOARCH: "none", OpenFile: func(string) (io.ReadCloser, error) {
		return io.NopCloser(strings.NewReader("package p")), nil
	}}
	name := source + ".go"
	if built, err := none.MatchFile("", name); err == nil && !built {
		name = strings.Replace(name, ".", "_.", 1)
	}
	return name
}

type dir struct {
	path  string
	name  string // the Go package
	files []string
}

// inputs expands the paths given into directories of .sql files, each one Go package. A
// directory that holds no .sql file but still holds the reylo.go this generator wrote is one too,
// with no files, so that what was written for its statements goes with them.
func inputs(args []string) ([]*dir, error) {
	identity, err := pathIdentity()
	if err != nil {
		return nil, err
	}
	byPath := map[string]*dir{}
	proj := newProjects()
	// The directories a recursive scan found, and those named outright, which are read as named;
	// each, as byPath, by its absolute path, however it was written.
	walked, named := map[string]bool{}, map[string]bool{}
	add := func(path string) error {
		path = filepath.Clean(path)
		if byPath[identity(path)] != nil {
			return nil
		}
		entries, err := os.ReadDir(path)
		if err != nil {
			return err
		}
		d, left := &dir{path: path}, false
		for _, e := range entries {
			left = left || ours(filepath.Join(path, e.Name()))
			// Go builds no file whose name starts with an underscore or a dot.
			if !e.IsDir() && strings.HasSuffix(e.Name(), ".sql") && !strings.HasPrefix(e.Name(), "_") && !strings.HasPrefix(e.Name(), ".") {
				d.files = append(d.files, filepath.Join(path, e.Name()))
			}
		}
		if len(d.files) > 0 || left {
			byPath[identity(path)] = d
		}
		return nil
	}
	for _, a := range args {
		recursive := false
		if a == "..." || strings.HasSuffix(a, "/...") {
			recursive = true
			a = strings.TrimSuffix(strings.TrimSuffix(a, "..."), "/")
			if a == "" {
				a = "."
			}
		}
		info, err := os.Stat(a)
		switch {
		case errors.Is(err, fs.ErrNotExist) && strings.ContainsAny(a, "*?["):
			return nil, fmt.Errorf("%s is a glob, which go's paths are not: name a directory, or ./... for every one under this one", a)
		case errors.Is(err, fs.ErrNotExist):
			return nil, fmt.Errorf("%s does not exist", a)
		case err != nil:
			return nil, err
		}
		if !info.IsDir() {
			// A package's files are written together, so a statement's file stands for its directory.
			if !strings.HasSuffix(a, ".sql") {
				return nil, fmt.Errorf("%s is not a .sql file", a)
			}
			named[identity(filepath.Dir(a))] = true
			if err := add(filepath.Dir(a)); err != nil {
				return nil, err
			}
			continue
		}
		if !recursive {
			named[identity(a)] = true
			if err := add(a); err != nil {
				return nil, err
			}
			continue
		}
		err = filepath.WalkDir(a, func(p string, e fs.DirEntry, err error) error {
			if err != nil || !e.IsDir() {
				return err
			}
			walked[identity(p)] = true
			if p == a {
				return add(p)
			}
			// What go help packages leaves out of ./..., a nested module among it, and the project's
			// Reylo directory, which holds its schema and migrations; each is read when named.
			base := e.Name()
			if strings.HasPrefix(base, ".") || strings.HasPrefix(base, "_") || base == "vendor" || base == "testdata" || base == "node_modules" || exists(filepath.Join(p, "go.mod")) {
				return filepath.SkipDir
			}
			abs, err := filepath.Abs(p)
			if err != nil {
				return err
			}
			if home, err := proj.isReyloDir(abs); err != nil || home {
				if err == nil {
					err = filepath.SkipDir
				}
				return err
			}
			return add(p)
		})
		if err != nil {
			return nil, err
		}
	}
	var dirs []*dir
	for _, d := range byPath {
		name, err := packageOf(d.path)
		if err != nil {
			return nil, err
		}
		d.name = name
		dirs = append(dirs, d)
	}
	sort.Slice(dirs, func(i, j int) bool { return dirs[i].path < dirs[j].path })
	for _, d := range dirs {
		if id := identity(d.path); !walked[id] || named[id] {
			continue
		}
		if err := proj.untoldFor(d.path); err != nil {
			return nil, err
		}
	}
	return dirs, nil
}

// pathIdentity keys both the packages we ask for and the files the engine prints. Getwd can
// return a link from PWD, whose parent need not be where the engine reads "..". Resolve just
// the working directory, not links in the paths the engine was given.
func pathIdentity() (func(string) string, error) {
	pwd, err := os.Getwd()
	if err != nil {
		return nil, err
	}
	cwd, err := filepath.EvalSymlinks(pwd)
	if err != nil {
		cwd = pwd
	}
	return func(path string) string {
		// Windows doesn't use PWD. Let the OS resolve paths rooted on the current drive.
		if runtime.GOOS == "windows" {
			if abs, err := filepath.Abs(path); err == nil {
				return abs
			}
			return filepath.Clean(path)
		}
		if !filepath.IsAbs(path) {
			path = filepath.Join(cwd, path)
		}
		// A relative path can lead back through PWD too, as in ../current/db.
		if pwd != cwd {
			if rel, err := filepath.Rel(pwd, path); err == nil && filepath.IsLocal(rel) {
				return filepath.Join(cwd, rel)
			}
		}
		return filepath.Clean(path)
	}, nil
}

// packageOf is the package the directory's own Go files declare, else its name as a package name.
func packageOf(path string) (string, error) {
	entries, err := os.ReadDir(path)
	if err != nil {
		return "", err
	}
	declared := map[string]string{}
	for _, e := range entries {
		n := e.Name()
		if e.IsDir() || !strings.HasSuffix(n, ".go") || strings.HasSuffix(n, "_test.go") || strings.HasPrefix(n, "_") || strings.HasPrefix(n, ".") || generated(filepath.Join(path, n)) {
			continue
		}
		f, err := parser.ParseFile(token.NewFileSet(), filepath.Join(path, n), nil, parser.PackageClauseOnly)
		if err == nil && f.Name.Name != "documentation" {
			declared[n] = f.Name.Name
		}
	}
	// The first that a build here takes, or else one on another system. What none does, a script for go run or a list of
	// tools, isn't the package's.
	for _, on := range [][2]string{{build.Default.GOOS, build.Default.GOARCH}, {"linux", "amd64"}, {"linux", "arm64"}, {"darwin", "arm64"}, {"windows", "amd64"}, {"freebsd", "amd64"}, {"js", "wasm"}, {"wasip1", "wasm"}, {"plan9", "amd64"}} {
		system := build.Default
		system.GOOS, system.GOARCH = on[0], on[1]
		for _, n := range slices.Sorted(maps.Keys(declared)) {
			if built, err := system.MatchFile(path, n); err == nil && built {
				return declared[n], nil
			}
		}
	}
	abs, err := filepath.Abs(path)
	if err != nil {
		return "", err
	}
	return packageName(filepath.Base(abs)), nil
}

// ours says whether path is a file this generator writes, by its name, in any case, and its first line.
func ours(path string) bool {
	name := strings.ToLower(filepath.Base(path))
	return (strings.HasSuffix(name, ".sql.go") || name == "reylo.go") && generated(path)
}

func generated(path string) bool {
	f, err := os.Open(path)
	if err != nil {
		return false
	}
	defer f.Close()
	line, _ := bufio.NewReader(f).ReadString('\n')
	// Or by an earlier version, whose command was `reylo generate go-pgx` or `reylo generate go-sql`.
	return strings.HasPrefix(line, header) || strings.HasPrefix(line, "// Code generated by reylo generate go-")
}

// parse keys each descriptor by the path requested: the engine prints paths under the working
// directory relatively and others absolutely. A run of one file prints no file name.
func parse(out []byte, files []string) (map[string]Descriptor, error) {
	identity, err := pathIdentity()
	if err != nil {
		return nil, err
	}
	requested := make(map[string]string, len(files))
	for _, f := range files {
		requested[identity(f)] = f
	}
	descs := map[string]Descriptor{}
	sc := bufio.NewScanner(bytes.NewReader(out))
	sc.Buffer(make([]byte, 1<<20), 1<<30)
	for sc.Scan() {
		text := bytes.TrimSpace(sc.Bytes())
		if len(text) == 0 {
			continue
		}
		var l line
		if err := json.Unmarshal(text, &l); err != nil {
			return nil, fmt.Errorf("reading the engine's output: %w", err)
		}
		d := l.Descriptor
		d.File = l.File
		for i, prm := range d.Params {
			d.Params[i].JSONCasts, d.Params[i].Lists = l.Casts[prm.Name], l.Lists[prm.Name]
			if n, ok := l.Lengths[prm.Name]; ok {
				d.Params[i].Length = &n
			}
			d.Params[i].Written, d.Params[i].Cast = l.Types[prm.Name]
		}
		if d.File == "" && len(files) == 1 {
			d.File = files[0]
		}
		f, ok := requested[identity(d.File)]
		if !ok {
			return nil, fmt.Errorf("the engine printed an unexpected file: %s", d.File)
		}
		descs[f] = d
	}
	if err := sc.Err(); err != nil {
		return nil, err
	}
	for _, f := range files {
		if _, ok := descs[f]; !ok {
			return nil, fmt.Errorf("the engine printed nothing for %s", f)
		}
	}
	return descs, nil
}

// foreign refuses to write over a file this generator did not write, such as a reylo.go of the
// package's own.
func foreign(path string, outs map[string][]byte) error {
	var errs []error
	for name := range outs {
		p := filepath.Join(path, name)
		if _, err := os.Lstat(p); err == nil && !generated(p) {
			errs = append(errs, fmt.Errorf("%s is not a file reylo generate:go wrote, and it writes one of that name there: rename it", p))
		}
	}
	sort.Slice(errs, func(i, j int) bool { return errs[i].Error() < errs[j].Error() })
	return errors.Join(errs...)
}

// change is a file a package needs written, or, with no src, one it no longer has.
type change struct {
	path, why string
	src       []byte
}

// changed is what a package's files need: each that isn't as it is generated, whatever git made of its line endings,
// and each this generator wrote that the package no longer has, a .sql.go whose .sql file is gone, or reylo.go once
// every one is. Those come first, and a name is the directory's own: where case is no difference between two names,
// removing get_user.sql.go after Get_User.sql.go is written would leave neither.
func changed(path string, outs map[string][]byte) ([]change, error) {
	entries, err := os.ReadDir(path)
	if err != nil {
		return nil, err
	}
	var of []change
	held := map[string]bool{}
	for _, e := range entries {
		name := e.Name()
		held[name] = true
		if p := filepath.Join(path, name); outs[name] == nil && ours(p) {
			of = append(of, change{p, "left over from a query that is gone", nil})
		}
	}
	for _, name := range slices.Sorted(maps.Keys(outs)) {
		p := filepath.Join(path, name)
		if !held[name] {
			of = append(of, change{p, "missing", outs[name]})
			continue
		}
		old, err := os.ReadFile(p)
		if err != nil {
			return nil, err
		}
		if !bytes.Equal(bytes.ReplaceAll(old, []byte("\r\n"), []byte("\n")), outs[name]) {
			of = append(of, change{p, "out of date", outs[name]})
		}
	}
	return of, nil
}

func (c change) write() error {
	if c.src == nil {
		return os.Remove(c.path)
	}
	return os.WriteFile(c.path, c.src, 0o644)
}

// count writes n things, as 1 file or 2 files.
func count(n int, thing string) string {
	if n == 1 {
		return "1 " + thing
	}
	return fmt.Sprintf("%d %ss", n, thing)
}

// targets are the library each database's statements run on.
var targets = map[string]target{"postgres": pgx, "mysql": sqlLib, "sqlite": sqlLib, "sqlserver": sqlLib, "clickhouse": chLib}
