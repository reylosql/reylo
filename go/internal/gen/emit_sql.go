package gen

import (
	"fmt"
	"strings"
)

// sqlBase is what every database/sql package declares: DBTX, and the readers of a statement's rows.
const sqlBase = `// DBTX is what this package's statements run on: *sql.DB, *sql.Tx and *sql.Conn all have these
// methods.
type DBTX interface {
	ExecContext(ctx context.Context, query string, args ...any) (sql.Result, error)
	QueryContext(ctx context.Context, query string, args ...any) (*sql.Rows, error)
}

// ErrTooManyRows is the error of a statement that returns one row, or none, and found more.
var ErrTooManyRows = errors.New("the statement returned more than one row")

// reyloExactlyOne reads the row of a statement that returns exactly one: sql.ErrNoRows when there is none.
func reyloExactlyOne[T any](file string, rows *sql.Rows, scan func(*sql.Rows) (T, error)) (T, error) {
	r, err := reyloAtMostOne(file, rows, scan)
	if err != nil || r == nil {
		var zero T
		if err == nil {
			err = fmt.Errorf("%s: %w", file, sql.ErrNoRows)
		}
		return zero, err
	}
	return *r, nil
}

// reyloAtMostOne reads the row of a statement that returns at most one: nil when there is none.
func reyloAtMostOne[T any](file string, rows *sql.Rows, scan func(*sql.Rows) (T, error)) (_ *T, err error) {
	defer reyloCloseRows(rows, &err)
	if !rows.Next() {
		return nil, rows.Err()
	}
	r, err := scan(rows)
	if err != nil {
		return nil, err
	}
	if rows.Next() {
		return nil, fmt.Errorf("%s: %w", file, ErrTooManyRows)
	}
	return &r, rows.Err()
}

// reyloCollect reads every row of a statement.
func reyloCollect[T any](rows *sql.Rows, scan func(*sql.Rows) (T, error)) (_ []T, err error) {
	defer reyloCloseRows(rows, &err)
	out := []T{}
	for rows.Next() {
		r, err := scan(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

// reyloCloseRows closes rows, keeping the error a driver reports there, as an error the server sends
// after the rows, where no earlier one was returned.
func reyloCloseRows(rows *sql.Rows, err *error) {
	if cerr := rows.Close(); *err == nil {
		*err = cerr
	}
}

// reyloEach runs a statement and yields its rows as they arrive, then its error, if any.
func reyloEach[T any](ctx context.Context, db DBTX, query string, args []any, scan func(*sql.Rows) (T, error)) iter.Seq2[T, error] {
	return func(yield func(T, error) bool) {
		var zero T
		rows, err := db.QueryContext(ctx, query, args...)
		if err != nil {
			yield(zero, err)
			return
		}
		defer rows.Close()
		for rows.Next() {
			r, err := scan(rows)
			if !yield(r, err) || err != nil {
				return
			}
		}
		if err := rows.Err(); err != nil {
			yield(zero, err)
		} else if err := rows.Close(); err != nil {
			yield(zero, err)
		}
	}
}
`

// sqlEnded is how the rows of a SQL Server batch end, which may send more than one result set.
const sqlEnded = `
// reyloEnded is the error that ended a statement's rows, or one for a second result set: the first may then be a
// trigger's or a procedure's rather than the one these rows are typed as.
func reyloEnded(rows *sql.Rows) error {
	if rows.Err() == nil && rows.NextResultSet() {
		return errors.New("the statement returned more than one result set")
	}
	return rows.Err()
}
`

// emitPackageOn writes reylo.go for database/sql or ClickHouse: base, which is DBTX and the row readers and needs
// needed's imports, and the helpers the package's statements use.
func emitPackageOn(p *pkg, base string, needed ...string) ([]byte, error) {
	names, imports, err := usedHelpers(p)
	if err != nil {
		return nil, err
	}
	for _, imp := range needed {
		imports[imp] = true
	}
	var b strings.Builder
	fmt.Fprintf(&b, "%s. DO NOT EDIT.\n\npackage %s\n\nimport (\n", header, p.name)
	b.WriteString(importLines(imports))
	switch p.dialect {
	case "mysql":
		base = strings.Replace(base, "\tQueryContext(", "\tPrepareContext(ctx context.Context, query string) (*sql.Stmt, error)\n\tQueryContext(", 1)
	case "sqlserver":
		base = strings.ReplaceAll(base, "rows.Err()", "reyloEnded(rows)") + sqlEnded
	}
	b.WriteString(")\n\n" + base)
	for _, e := range sortedEnums(p) {
		b.WriteString("\n" + enumDecl(e, p.names, "reylo.go"))
	}
	for _, name := range names {
		b.WriteString("\n" + helpers[name].src)
	}
	b.WriteString(labelChecks(p))
	return gofmt("reylo.go", b.String())
}
