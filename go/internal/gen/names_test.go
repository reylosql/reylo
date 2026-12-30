package gen

import (
	"go/parser"
	"go/token"
	"testing"
)

func TestNames(t *testing.T) {
	for in, want := range map[string]string{
		"get_user": "GetUser", "users_by_ids": "UsersByIDs", "user_id": "UserID", "id": "ID",
		"getUserURL": "GetUserURL", "get-user": "GetUser", "2fa_codes": "X2faCodes", "http_status": "HTTPStatus",
		"default_expiration_nanos": "DefaultExpirationNanos", "api_tokens": "APITokens",
		"姓名": "X姓名", "ß": "Xß", "école": "École", "-": "X",
	} {
		if got := exported(in); got != want {
			t.Errorf("exported(%q) = %q, want %q", in, got, want)
		}
	}
	for in, want := range map[string]string{"get_user": "getUser", "id": "id", "ids_by_name": "idsByName", "url_path": "urlPath", "users": "users"} {
		if got := unexported(in); got != want {
			t.Errorf("unexported(%q) = %q, want %q", in, got, want)
		}
	}
	// The Rust generator's singular test holds the same words.
	for in, want := range map[string]string{
		"users": "user", "posts": "post", "entries": "entry", "addresses": "address", "boxes": "box", "batches": "batch", "rows": "row", "coupon_uses": "coupon_use",
		"warehouses": "warehouse", "statuses": "status", "job_statuses": "job_status", "aliases": "alias", "bonuses": "bonus", "quizzes": "quiz", "movies": "movie",
		"cookies": "cookie", "caches": "cache", "sizes": "size", "prizes": "prize", "buzzes": "buzz", "status": "status", "class": "class", "analysis": "analysis",
		"data": "data", "ids": "ids", "news": "news", "species": "species", "time_series": "time_series", "Movies": "Movie", "s": "s", "ies": "ies", "és": "és",
	} {
		if got := singular(in); got != want {
			t.Errorf("singular(%q) = %q, want %q", in, got, want)
		}
	}
}

// TestHelperNames declares each name in one helper alone, since a package's reylo.go may hold any two of them.
func TestHelperNames(t *testing.T) {
	in := map[string]string{}
	for name, h := range helpers {
		if name == "sqliteFloat" {
			// JSONFloat's own text on SQLite, where the other is never written.
			continue
		}
		f, err := parser.ParseFile(token.NewFileSet(), name, "package db\n"+h.src, parser.SkipObjectResolution)
		if err != nil {
			t.Fatal(err)
		}
		for _, one := range declared(f) {
			if other, twice := in[one]; twice {
				t.Errorf("%s is declared by the helpers %s and %s", one, other, name)
			}
			in[one] = name
		}
	}
}
