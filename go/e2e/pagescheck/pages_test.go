// Package pagescheck runs the code generated on databases in SQL Server's code pages of two bytes.
package pagescheck

import (
	"context"
	"database/sql"
	"os"
	"strings"
	"testing"
	"unicode"

	_ "github.com/microsoft/go-mssqldb"

	"github.com/reylosql/reylo/go/e2e/dsn"
	"github.com/reylosql/reylo/go/e2e/pagesdb/big5"
	"github.com/reylosql/reylo/go/e2e/pagesdb/euckr"
	"github.com/reylosql/reylo/go/e2e/pagesdb/gbk"
	"github.com/reylosql/reylo/go/e2e/pagesdb/shiftjis"
)

// page is the statements generated for one code page.
type page struct {
	url    string
	text   string // of two characters, and two bytes each
	lacks  string // what SQL Server would write as another
	insert func(ctx context.Context, db *sql.DB, body, short string) (string, string, error)
	find   func(ctx context.Context, db *sql.DB, short string) (int, error)
	cast   func(ctx context.Context, db *sql.DB, text string) (string, error)
}

var pages = map[string]page{
	"Windows-31J": {"SQLSERVER_SHIFTJIS_URL", "日本", "é",
		func(ctx context.Context, db *sql.DB, body, short string) (string, string, error) {
			r, err := shiftjis.InsertTextQuery{Body: &body, Short: &short}.Run(ctx, db)
			return of(r.Body), of(r.Short), err
		},
		func(ctx context.Context, db *sql.DB, short string) (int, error) {
			r, err := shiftjis.FindTextQuery{Short: short}.Run(ctx, db)
			return len(r), err
		},
		func(ctx context.Context, db *sql.DB, text string) (string, error) {
			r, err := shiftjis.CastTextQuery{Text: text}.Run(ctx, db)
			return of(r.Text), err
		}},
	"GBK": {"SQLSERVER_GBK_URL", "中国", "ñ",
		func(ctx context.Context, db *sql.DB, body, short string) (string, string, error) {
			r, err := gbk.InsertTextQuery{Body: &body, Short: &short}.Run(ctx, db)
			return of(r.Body), of(r.Short), err
		},
		func(ctx context.Context, db *sql.DB, short string) (int, error) {
			r, err := gbk.FindTextQuery{Short: short}.Run(ctx, db)
			return len(r), err
		},
		func(ctx context.Context, db *sql.DB, text string) (string, error) {
			r, err := gbk.CastTextQuery{Text: text}.Run(ctx, db)
			return of(r.Text), err
		}},
	"EUC-KR": {"SQLSERVER_EUCKR_URL", "한국", "é",
		func(ctx context.Context, db *sql.DB, body, short string) (string, string, error) {
			r, err := euckr.InsertTextQuery{Body: &body, Short: &short}.Run(ctx, db)
			return of(r.Body), of(r.Short), err
		},
		func(ctx context.Context, db *sql.DB, short string) (int, error) {
			r, err := euckr.FindTextQuery{Short: short}.Run(ctx, db)
			return len(r), err
		},
		func(ctx context.Context, db *sql.DB, text string) (string, error) {
			r, err := euckr.CastTextQuery{Text: text}.Run(ctx, db)
			return of(r.Text), err
		}},
	"Big5": {"SQLSERVER_BIG5_URL", "台灣", "é",
		func(ctx context.Context, db *sql.DB, body, short string) (string, string, error) {
			r, err := big5.InsertTextQuery{Body: &body, Short: &short}.Run(ctx, db)
			return of(r.Body), of(r.Short), err
		},
		func(ctx context.Context, db *sql.DB, short string) (int, error) {
			r, err := big5.FindTextQuery{Short: short}.Run(ctx, db)
			return len(r), err
		},
		func(ctx context.Context, db *sql.DB, text string) (string, error) {
			r, err := big5.CastTextQuery{Text: text}.Run(ctx, db)
			return of(r.Text), err
		}},
}

func of(text *string) string {
	if text == nil {
		return ""
	}
	return *text
}

// held is every character past ASCII that a database's code page gives back as itself, by the server's word.
const held = `with d as (select v from (values (0), (1), (2), (3), (4), (5), (6), (7), (8), (9), (10), (11), (12), (13), (14), (15)) d (v)),
  n as (select a.v * 4096 + b.v * 256 + c.v * 16 + d.v as n from d a, d b, d c, d d)
select string_agg(convert(nvarchar(max), nchar(n)), N'') within group (order by n) from n
where n >= 128 and n not between 55296 and 57343
  and convert(varbinary(4), convert(nvarchar(4), convert(varchar(4), nchar(n) collate database_default))) = convert(varbinary(2), nchar(n))`

// TestPages sends each character of a code page, which must come back as itself, and each other one, which must be
// refused: the server would write a ? for it, or another that looks like it.
func TestPages(t *testing.T) {
	for name, p := range pages {
		t.Run(name, func(t *testing.T) {
			ctx := t.Context()
			db, err := sql.Open("sqlserver", dsn.SQLServer(os.Getenv(p.url)))
			if err != nil {
				t.Fatal(err)
			}
			defer db.Close()
			var all string
			if err := db.QueryRowContext(ctx, held).Scan(&all); err != nil {
				t.Fatal(err)
			}
			has := map[rune]bool{}
			var kept []rune
			var refused, stored []rune
			for _, c := range all {
				has[c] = true
				// Private characters and controls, which the standard's tables leave out, may be refused.
				if !unicode.Is(unicode.Co, c) && !unicode.IsControl(c) {
					kept = append(kept, c)
				}
			}
			for len(kept) > 0 {
				n := min(len(kept), 3500)
				body := string(kept[:n])
				kept = kept[n:]
				if got, _, err := p.insert(ctx, db, body, ""); err == nil && got == body {
					continue
				}
				for _, c := range body {
					if got, _, err := p.insert(ctx, db, string(c), ""); err != nil || got != string(c) {
						refused = append(refused, c)
					}
				}
			}
			for c := rune(0x80); c <= 0x1FFFF; c++ {
				if has[c] || c >= 0xD800 && c < 0xE000 || c > 0xFFFF && c%97 != 0 {
					continue
				}
				if _, _, err := p.insert(ctx, db, string(c), ""); err == nil {
					stored = append(stored, c)
				} else if !strings.Contains(err.Error(), "insert_text.sql: parameter :body: it has the character ") {
					t.Fatalf("%U: %v", c, err)
				}
			}
			if len(refused) > 0 || len(stored) > 0 {
				t.Errorf("of the %d it has, %d don't come back: %q; and %d it lacks are written: %q", len(has), len(refused), string(refused[:min(len(refused), 60)]), len(stored), string(stored[:min(len(stored), 60)]))
			}

			// A length is counted in the page's bytes.
			if _, got, err := p.insert(ctx, db, "x", p.text); err != nil || got != p.text {
				t.Errorf("%s came back as %q, %v", p.text, got, err)
			}
			if n, err := p.find(ctx, db, p.text); err != nil || n == 0 {
				t.Errorf("found %d of %s, %v", n, p.text, err)
			}
			if _, err := p.find(ctx, db, p.lacks); err == nil || !strings.Contains(err.Error(), "it has the character "+p.lacks+", which a varchar doesn't have in the database's code page") {
				t.Errorf("looked for %s: %v", p.lacks, err)
			}
			if got, err := p.cast(ctx, db, p.text); err != nil || got != p.text {
				t.Errorf("%s was cast to %q, %v", p.text, got, err)
			}
			if got, err := p.cast(ctx, db, p.text+"a"); err == nil || !strings.Contains(err.Error(), "cast_text.sql: parameter :text: it has 5 bytes in the database's code page, and its type takes at most 4") {
				t.Errorf("%sa was cast to %q, %v", p.text, got, err)
			}
		})
	}
}
