package gen

import (
	"go/token"
	"strings"
	"unicode"
)

// initialisms are written in one case, as Go's own style does (UserID, not UserId).
var initialisms = map[string]bool{
	"ACL": true, "API": true, "ASCII": true, "CPU": true, "CSS": true, "DNS": true, "EOF": true,
	"GUID": true, "HTML": true, "HTTP": true, "HTTPS": true, "ID": true, "IP": true, "JSON": true,
	"LHS": true, "QPS": true, "RAM": true, "RHS": true, "RPC": true, "SLA": true, "SMTP": true,
	"SQL": true, "SSH": true, "TCP": true, "TLS": true, "TTL": true, "UDP": true, "UI": true,
	"UID": true, "UUID": true, "URI": true, "URL": true, "UTF8": true, "VM": true, "XML": true,
	"XMPP": true, "XSRF": true, "XSS": true,
}

// words splits snake_case, kebab-case, spaces and camelCase into lowercase words.
func words(s string) []string {
	var out []string
	var cur []rune
	flush := func() {
		if len(cur) > 0 {
			out = append(out, strings.ToLower(string(cur)))
			cur = cur[:0]
		}
	}
	rs := []rune(s)
	for i, r := range rs {
		switch {
		case !unicode.IsLetter(r) && !unicode.IsDigit(r):
			flush()
		case unicode.IsUpper(r) && len(cur) > 0 && (unicode.IsLower(rs[i-1]) || (i+1 < len(rs) && unicode.IsLower(rs[i+1]) && unicode.IsUpper(rs[i-1]))):
			flush()
			cur = append(cur, r)
		default:
			cur = append(cur, r)
		}
	}
	flush()
	return out
}

// exported writes a name as an exported Go identifier: get_user_id is GetUserID.
func exported(s string) string {
	name := nameSuffix(s)
	if !token.IsExported(name) {
		return "X" + name
	}
	return name
}

// A suffix follows an already exported name. Keep its spelling stable: adding X
// before 青 would give the enum constant for X青 to a different value.
func nameSuffix(s string) string {
	var b strings.Builder
	for _, w := range words(s) {
		b.WriteString(word(w))
	}
	name := b.String()
	if name == "" || unicode.IsDigit([]rune(name)[0]) {
		return "X" + name
	}
	return name
}

// word writes one word of an exported name: id is ID, ids is IDs, user is User.
func word(w string) string {
	if u := strings.ToUpper(w); initialisms[u] {
		return u
	}
	if u := strings.ToUpper(strings.TrimSuffix(w, "s")); strings.HasSuffix(w, "s") && initialisms[u] {
		return u + "s"
	}
	rs := []rune(w)
	rs[0] = unicode.ToUpper(rs[0])
	return string(rs)
}

// unexported writes a name as an unexported Go identifier: GetUser is getUser, ID is id.
func unexported(s string) string {
	name := exported(s)
	ws := words(s)
	if len(ws) > 0 {
		if first := word(ws[0]); strings.HasPrefix(name, first) && initialisms[strings.TrimSuffix(first, "s")] {
			return strings.ToLower(first) + name[len(first):]
		}
	}
	rs := []rune(name)
	rs[0] = unicode.ToLower(rs[0])
	return string(rs)
}

// plurals holds how many letters a plural drops where its ending alone doesn't tell: movies is movie,
// not movy. The Rust generator holds the same words (rust/reylo-build/src/names.rs).
var plurals = []struct {
	word string
	drop int
}{
	{"movies", 1}, {"cookies", 1}, {"calories", 1}, {"caches", 1}, {"statuses", 2}, {"aliases", 2},
	{"bonuses", 2}, {"quizzes", 3}, {"series", 0}, {"species", 0}, {"news", 0},
}

// singular names one element of a list: posts is post, addresses is address, entries is entry,
// sizes is size. A name ending in ss, us or is, a short one, and a word that is its own plural,
// series or species, stay as written.
func singular(s string) string {
	l := strings.ToLower(s)
	for _, p := range plurals {
		if strings.HasSuffix(l, p.word) {
			return s[:len(s)-p.drop]
		}
	}
	switch {
	case strings.HasSuffix(l, "ies") && len(l) > 4:
		return s[:len(s)-3] + "y"
	case strings.HasSuffix(l, "sses"), strings.HasSuffix(l, "xes"), strings.HasSuffix(l, "ches"), strings.HasSuffix(l, "shes"), strings.HasSuffix(l, "zzes"):
		return s[:len(s)-2]
	case strings.HasSuffix(l, "s") && !strings.HasSuffix(l, "ss") && !strings.HasSuffix(l, "us") && !strings.HasSuffix(l, "is") && len(l) > 3:
		return s[:len(s)-1]
	}
	return s
}

// packageName is a directory's name as a Go package name: lowercase letters and digits, and no keyword.
func packageName(dir string) string {
	var b strings.Builder
	for _, r := range strings.ToLower(dir) {
		if unicode.IsLetter(r) || unicode.IsDigit(r) {
			b.WriteRune(r)
		}
	}
	name := b.String()
	if name == "" || unicode.IsDigit([]rune(name)[0]) || token.IsKeyword(name) {
		name = "queries" + name
	}
	return name
}
