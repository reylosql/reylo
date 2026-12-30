package checks

import (
	"net/netip"
	"strings"
)

// reyloIsIPv4 says whether text is an IPv4 address.
func reyloIsIPv4(text string) bool {
	a, err := netip.ParseAddr(text)
	return err == nil && a.Is4()
}

// reyloIsIPv6 says whether text is an IPv6 address, with no zone.
func reyloIsIPv6(text string) bool {
	a, err := netip.ParseAddr(text)
	return err == nil && !a.Is4() && !strings.Contains(text, "%")
}
