package gen

import (
	"regexp"
	"strings"
)

// commentTag is the sqlcommenter comment that names a statement's file, URL-encoded as JavaScript's
// encodeURIComponent has it, with its quotes, which that leaves as they are, escaped.
func commentTag(file string) string {
	var b strings.Builder
	b.WriteString("/*file='")
	for _, c := range []byte(file) {
		switch {
		case c == '\'':
			b.WriteString(`\'`)
		case 'a' <= c && c <= 'z' || 'A' <= c && c <= 'Z' || '0' <= c && c <= '9' || strings.IndexByte("-_.!~*()", c) >= 0:
			b.WriteByte(c)
		default:
			const hex = "0123456789ABCDEF"
			b.Write([]byte{'%', hex[c>>4], hex[c&15]})
		}
	}
	return b.String() + "'*/"
}

var lineComment = regexp.MustCompile(`--|#`)

// commented is a statement with tag, as the type check's queries are sent (withSqlcommenter in
// src/sqlcommenter.ts, which says why it goes where it does; both are held to
// tests/sqlcommenter-cases.json): at its end, before a closing semicolon, and on SQLite at its start.
func commented(sql, tag, dialect string) string {
	if dialect == "sqlite" || dialect == "clickhouse" {
		return tag + " " + sql
	}
	body := strings.TrimRight(sql, " \t\n\r\f\v;")
	semicolon := ""
	if strings.Contains(sql[len(body):], ";") {
		semicolon = ";"
	}
	space := " "
	if lineComment.MatchString(body[strings.LastIndexByte(body, '\n')+1:]) {
		space = "\n"
	}
	return body + space + tag + semicolon
}
