package checks

import (
	"regexp"
	"strings"
)

const reyloURIChar = "(?:[A-Za-z0-9._~!$&'()*+,;=:@-]|%[0-9A-Fa-f]{2})"

var (
	reyloURIForm   = regexp.MustCompile("^[A-Za-z][A-Za-z0-9+.-]*:(?://([^/?#]*))?((?:/|" + reyloURIChar + ")*)(?:[?](?:" + reyloURIChar + "|[/?])*)?(?:#(?:" + reyloURIChar + "|[/?])*)?$")
	reyloURIUser   = regexp.MustCompile("^(?:[A-Za-z0-9._~!$&'()*+,;=:-]|%[0-9A-Fa-f]{2})*$")
	reyloURIHost   = regexp.MustCompile("^(?:[A-Za-z0-9._~!$&'()*+,;=-]|%[0-9A-Fa-f]{2})*(?::[0-9]*)?$")
	reyloURIFuture = regexp.MustCompile("^(?i:v[0-9a-f]+)[.][A-Za-z0-9._~!$&'()*+,;=:-]+$")
	reyloURIPort   = regexp.MustCompile("^(?::[0-9]*)?$")
)

// reyloIsURI says whether text is RFC 3986's URI, with its scheme.
func reyloIsURI(text string) bool {
	m := reyloURIForm.FindStringSubmatchIndex(text)
	if m == nil {
		return false
	}
	if m[2] < 0 {
		// With no authority a path can't start with //.
		return !strings.HasPrefix(text[m[4]:m[5]], "//")
	}
	host := text[m[2]:m[3]]
	if at := strings.LastIndex(host, "@"); at >= 0 {
		if !reyloURIUser.MatchString(host[:at]) {
			return false
		}
		host = host[at+1:]
	}
	if literal, ok := strings.CutPrefix(host, "["); ok {
		literal, port, ok := strings.Cut(literal, "]")
		return ok && (reyloURIFuture.MatchString(literal) || reyloIsIPv6(literal)) && reyloURIPort.MatchString(port)
	}
	return reyloURIHost.MatchString(host)
}
