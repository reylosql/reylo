package gen

import "testing"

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
	for in, want := range map[string]string{"posts": "post", "addresses": "address", "entries": "entry", "status": "status", "boxes": "box", "data": "data",
		"statuses": "status", "job_statuses": "job_status", "warehouses": "warehouse", "clauses": "clause", "uses": "use", "species": "species", "time_series": "time_series"} {
		if got := singular(in); got != want {
			t.Errorf("singular(%q) = %q, want %q", in, got, want)
		}
	}
}
