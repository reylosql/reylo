package checks

import (
	"regexp"
	"strings"
)

var (
	reyloMailbox   = regexp.MustCompile("^(?:[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+(?:[.][A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+)*|\"(?:[\\x20\\x21\\x23-\\x5b\\x5d-\\x7e]|\\\\[\\x20-\\x7e])*\")$")
	reyloMailLabel = regexp.MustCompile("^[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?$")
)

// reyloIsEmail says whether text is RFC 5321's address, in ASCII.
func reyloIsEmail(text string) bool {
	at := strings.LastIndex(text, "@")
	if at < 1 || !reyloMailbox.MatchString(text[:at]) {
		return false
	}
	domain := text[at+1:]
	if literal, ok := strings.CutPrefix(domain, "["); ok && strings.HasSuffix(literal, "]") {
		literal = strings.TrimSuffix(literal, "]")
		if len(literal) > 5 && strings.EqualFold(literal[:5], "ipv6:") {
			return reyloIsIPv6(literal[5:])
		}
		return reyloIsIPv4(literal)
	}
	for _, label := range strings.Split(domain, ".") {
		if len(label) > 63 || !reyloMailLabel.MatchString(label) {
			return false
		}
	}
	return len(domain) <= 255
}
