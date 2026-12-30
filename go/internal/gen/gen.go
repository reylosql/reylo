// Package gen writes Go code for .sql files: for each statement, a struct of its parameters whose
// Run method returns its rows, typed from what the reylo engine infers on the database. go-pgx
// writes Postgres's statements for pgx, go-sql those of MySQL, SQLite and SQL Server for database/sql,
// and go-clickhouse ClickHouse's for clickhouse-go.
package gen

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"go/build"
	"go/parser"
	"go/token"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"sort"
	"strings"

	"github.com/reylosql/reylo/go/internal/engine"
)

const usage = `Usage: reylo generate <go-pgx | go-sql | go-clickhouse> [paths] [--url <url>]

Writes a <name>.sql.go beside each .sql file, in the package of its directory, and a reylo.go
with what the package's statements share: go-pgx for Postgres on pgx, go-sql for MySQL, SQLite
and SQL Server on database/sql, go-clickhouse for ClickHouse on clickhouse-go. A path is a
directory (its .sql files), a directory followed by /... (every directory under it that holds
.sql files, but the project's reylo/, which holds its schema and migrations), or a .sql file,
which stands for its directory, since a package's files are written together; with none, the
current directory, as //go:generate runs it:

	//go:generate go tool reylo generate go-pgx

The database is --url, else what reylo analyze reads: the project file's direct_url, else
DATABASE_URL, from the environment or the .env files.
`

// Targets names the generators by the name reylo generate takes.
var Targets = []string{string(pgx), string(sqlLib), string(chLib)}

// Main runs `reylo generate` with one of Targets and returns its exit code.
func Main(name string, args []string, stdout, stderr io.Writer) int {
	t := target(name)
	cmd := "reylo generate " + name
	fl := flag.NewFlagSet(cmd, flag.ContinueOnError)
	fl.SetOutput(stderr)
	fl.Usage = func() { fmt.Fprint(stderr, usage) }
	url := fl.String("url", "", "the database")
	if err := fl.Parse(reorder(args)); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return 0
		}
		return 2
	}
	dirs, err := inputs(fl.Args())
	if err != nil {
		fmt.Fprintln(stderr, cmd+":", err)
		return 2
	}
	if len(dirs) == 0 {
		fmt.Fprintln(stderr, cmd+": no .sql files")
		return 2
	}
	var files []string
	for _, d := range dirs {
		files = append(files, d.files...)
	}
	descs := map[string]Descriptor{}
	if len(files) > 0 {
		out, code, err := engine.Analyze(files, *url, stderr)
		if err != nil {
			fmt.Fprintln(stderr, cmd+":", err)
			return 2
		}
		if code == 2 {
			return 2
		}
		if descs, err = parse(out, files); err != nil {
			fmt.Fprintln(stderr, cmd+":", err)
			return 2
		}
		failed := false
		for _, d := range descs {
			if len(d.Diagnostics) > 0 {
				failed = true // the engine printed each one, at its place
			}
		}
		if failed || code != 0 {
			fmt.Fprintln(stderr, cmd+": wrote nothing, since a statement has an error")
			return 1
		}
	}
	proj, written, failedDirs := newProjects(), 0, 0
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
				outs, err = Generate(t, project.codecs, d.name, d.files, ds)
			}
			if err == nil {
				err = foreign(d.path, outs)
			}
		}
		if err != nil {
			for _, line := range strings.Split(err.Error(), "\n") {
				fmt.Fprintln(stderr, cmd+":", line)
			}
			failedDirs++
			continue
		}
		n, err := write(d.path, outs)
		if err != nil {
			fmt.Fprintln(stderr, cmd+":", err)
			return 1
		}
		written += n
	}
	if failedDirs > 0 {
		fmt.Fprintf(stderr, "%s: %d of %s not written\n", cmd, failedDirs, count(len(dirs), "package"))
		return 1
	}
	fmt.Fprintf(stdout, "%s: %s in %s, %s changed\n", cmd, count(len(files), "statement"), count(len(dirs), "package"), count(written, "file"))
	return 0
}

// Generate writes one package's files from its statements' descriptors, keyed by file name, with the
// Go types its project's file names.
func Generate(t target, codecs Codecs, pkgName string, files []string, descs []Descriptor) (map[string][]byte, error) {
	if err := codecs.check(t); err != nil {
		return nil, err
	}
	p := newPkg(pkgName, t)
	p.codecs = codecs
	outs := map[string][]byte{}
	var errs []error
	// Every statement's own names first, then the database's enums, so that a type nested in one
	// statement's row, or a constant of its values, gives way to them rather than taking their names.
	var queries []query
	for i, path := range files {
		d := descs[i]
		if err := t.takes(d.Dialect.Name); err != nil {
			errs = append(errs, fmt.Errorf("%s: %w", path, err))
			continue
		}
		if p.dialect == "" {
			p.dialect = d.Dialect.Name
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
	if len(args) == 0 {
		args = []string{"."}
	}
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
		d := &dir{path: path}
		for _, e := range entries {
			// Go builds no file whose name starts with an underscore or a dot.
			if !e.IsDir() && strings.HasSuffix(e.Name(), ".sql") && !strings.HasPrefix(e.Name(), "_") && !strings.HasPrefix(e.Name(), ".") {
				d.files = append(d.files, filepath.Join(path, e.Name()))
			}
		}
		if len(d.files) > 0 || generated(filepath.Join(path, "reylo.go")) {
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
		if err != nil {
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
	for _, e := range entries {
		n := e.Name()
		if e.IsDir() || !strings.HasSuffix(n, ".go") || strings.HasSuffix(n, "_test.go") || generated(filepath.Join(path, n)) {
			continue
		}
		f, err := parser.ParseFile(token.NewFileSet(), filepath.Join(path, n), nil, parser.PackageClauseOnly)
		if err == nil {
			return f.Name.Name, nil
		}
	}
	abs, err := filepath.Abs(path)
	if err != nil {
		return "", err
	}
	return packageName(filepath.Base(abs)), nil
}

func generated(path string) bool {
	f, err := os.Open(path)
	if err != nil {
		return false
	}
	defer f.Close()
	line, _ := bufio.NewReader(f).ReadString('\n')
	return strings.HasPrefix(line, header)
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
			errs = append(errs, fmt.Errorf("%s is not a file reylo generate wrote, and it writes one of that name there: rename it", p))
		}
	}
	sort.Slice(errs, func(i, j int) bool { return errs[i].Error() < errs[j].Error() })
	return errors.Join(errs...)
}

// write writes a package's files where they changed, and removes the files this generator wrote
// that the package no longer has: a .sql.go whose .sql file is gone, and reylo.go once every one
// is. It returns how many files changed.
func write(path string, outs map[string][]byte) (int, error) {
	n := 0
	for name, src := range outs {
		p := filepath.Join(path, name)
		if old, err := os.ReadFile(p); err == nil && bytes.Equal(old, src) {
			continue
		}
		if err := os.WriteFile(p, src, 0o644); err != nil {
			return n, err
		}
		n++
	}
	entries, err := os.ReadDir(path)
	if err != nil {
		return n, err
	}
	for _, e := range entries {
		name := e.Name()
		if !strings.HasSuffix(name, ".sql.go") && name != "reylo.go" || outs[name] != nil {
			continue
		}
		p := filepath.Join(path, name)
		if generated(p) {
			if err := os.Remove(p); err != nil {
				return n, err
			}
			n++
		}
	}
	return n, nil
}

// count writes n things, as 1 file or 2 files.
func count(n int, thing string) string {
	if n == 1 {
		return "1 " + thing
	}
	return fmt.Sprintf("%d %ss", n, thing)
}

// writers names the generator that writes each database's statements.
var writers = map[string]target{"postgres": pgx, "mysql": sqlLib, "sqlite": sqlLib, "sqlserver": sqlLib, "clickhouse": chLib}

// takes says why a generator writes no code for a database's statements, or nil where it does.
func (t target) takes(dialect string) error {
	switch writer, ok := writers[dialect]; {
	case !slices.Contains(Targets, string(t)):
		return fmt.Errorf("no generator %s", t)
	case !ok:
		return fmt.Errorf("no Go generator writes %s's statements yet", dialect)
	case writer != t:
		return fmt.Errorf("%s doesn't write %s's statements: reylo generate %s does", t, dialect, writer)
	}
	return nil
}

// reorder puts flags before paths, so `reylo generate go ./... --url x` reads as the flag package expects.
func reorder(args []string) []string {
	var flags, rest []string
	for i := 0; i < len(args); i++ {
		a := args[i]
		if strings.HasPrefix(a, "-") {
			flags = append(flags, a)
			if !strings.Contains(a, "=") && i+1 < len(args) && a != "-h" && a != "--help" {
				flags = append(flags, args[i+1])
				i++
			}
			continue
		}
		rest = append(rest, a)
	}
	return append(flags, rest...)
}
