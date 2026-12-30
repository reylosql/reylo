package checks

import (
	"math"
	"regexp"
	"slices"
	"strings"
	"unicode"
)

var (
	reyloHostLabel = regexp.MustCompile("^[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?$")
	// Unicode's viramas, and what RFC 5892 disallows by name.
	reyloViramas = []rune("\u094d\u09cd\u0a4d\u0acd\u0b4d\u0bcd\u0c4d\u0ccd\u0d3b\u0d3c\u0d4d\u0dca\u0e3a\u0eba\u0f84\u1039\u103a\u1714\u1715\u1734\u17d2\u1a60\u1b44\u1baa\u1bab\u1bf2\u1bf3\u2d7f\ua806\ua82c\ua8c4\ua953\ua9c0\uaaf6\uabed\U00010a3f\U00011046\U00011070\U0001107f\U000110b9\U00011133\U00011134\U000111c0\U00011235\U000112ea\U0001134d\U00011442\U000114c2\U000115bf\U0001163f\U000116b6\U0001172b\U00011839\U0001193d\U0001193e\U000119e0\U00011a34\U00011a47\U00011a99\U00011c3f\U00011d44\U00011d45\U00011d97\U00011f41\U00011f42")
	reyloNoHost  = []rune("\u0640\u07fa\u302e\u302f\u3031\u3032\u3033\u3034\u3035\u303b")
	reyloJoining = []*unicode.RangeTable{unicode.Arabic, unicode.Syriac, unicode.Nko, unicode.Mongolian, unicode.Mandaic, unicode.Manichaean, unicode.Adlam, unicode.Hanifi_Rohingya, unicode.Sogdian}
)

// reyloIsHostname says whether text is RFC 1123's host name. An xn-- label decodes to one IDNA 2008's rules on
// what stands beside a character allow (RFC 5892, appendix A), short of the joining types they name.
func reyloIsHostname(text string) bool {
	if text == "" || len(text) > 253 {
		return false
	}
	for _, label := range strings.Split(text, ".") {
		if len(label) > 63 || !reyloHostLabel.MatchString(label) {
			return false
		}
		if len(label) < 4 || label[2:4] != "--" {
			continue
		}
		if !strings.EqualFold(label[:2], "xn") {
			return false
		}
		if u, ok := reyloPunycode(strings.ToLower(label[4:])); !ok || !reyloIsULabel(u) {
			return false
		}
	}
	return true
}

func reyloIsULabel(label []rune) bool {
	if len(label) == 0 || unicode.Is(unicode.M, label[0]) || len(label) > 3 && label[2] == '-' && label[3] == '-' {
		return false
	}
	at := func(i int) rune {
		if i < 0 || i >= len(label) {
			return -1
		}
		return label[i]
	}
	arabic, extended := false, false
	for i, c := range label {
		arabic, extended = arabic || c >= 0x660 && c <= 0x669, extended || c >= 0x6f0 && c <= 0x6f9
		ok := !slices.Contains(reyloNoHost, c)
		switch c {
		case 0xb7: // a middle dot, between two l
			ok = at(i-1) == 'l' && at(i+1) == 'l'
		case 0x375: // a Greek keraia, before Greek
			ok = unicode.Is(unicode.Greek, at(i+1))
		case 0x5f3, 0x5f4: // a Hebrew geresh, after Hebrew
			ok = unicode.Is(unicode.Hebrew, at(i-1))
		case 0x30fb: // a katakana middle dot, in Japanese
			ok = slices.ContainsFunc(label, func(c rune) bool {
				return c != 0x30fb && unicode.In(c, unicode.Hiragana, unicode.Katakana, unicode.Han)
			})
		case 0x200d: // a joiner, after a virama
			ok = slices.Contains(reyloViramas, at(i-1))
		case 0x200c: // a non-joiner, there or between two letters that join
			before, after := i-1, i+1
			for unicode.Is(unicode.Mn, at(before)) {
				before--
			}
			for unicode.Is(unicode.Mn, at(after)) {
				after++
			}
			ok = slices.Contains(reyloViramas, at(i-1)) || unicode.In(at(before), reyloJoining...) && unicode.In(at(after), reyloJoining...)
		}
		if !ok {
			return false
		}
	}
	return !arabic || !extended
}

// reyloPunycode decodes RFC 3492's text.
func reyloPunycode(text string) ([]rune, bool) {
	const base, least, most, skew, damp = 36, 1, 26, 38, 700
	var out []rune
	basic := strings.LastIndex(text, "-")
	if basic > 0 {
		out, text = []rune(text[:basic]), text[basic+1:]
	} else if text == "" {
		return nil, false
	}
	n, i, bias := 128, 0, 72
	for len(text) > 0 {
		old, weight := i, 1
		for k := base; ; k += base {
			if text == "" {
				return nil, false
			}
			digit := int(text[0]) - 'a'
			if c := text[0]; c >= '0' && c <= '9' {
				digit = int(c) - '0' + 26
			} else if c < 'a' || c > 'z' {
				return nil, false
			}
			text = text[1:]
			i += digit * weight
			threshold := min(max(k-bias, least), most)
			if digit < threshold {
				break
			}
			weight *= base - threshold
			if i > math.MaxInt32 || weight > math.MaxInt32 {
				return nil, false
			}
		}
		points := len(out) + 1
		delta := (i - old) / 2
		if old == 0 {
			delta = i / damp
		}
		delta += delta / points
		k := 0
		for ; delta > (base-least)*most/2; k += base {
			delta /= base - least
		}
		bias = k + (base-least+1)*delta/(delta+skew)
		n, i = n+i/points, i%points
		if n > unicode.MaxRune {
			return nil, false
		}
		out = slices.Insert(out, i, rune(n))
		i++
	}
	return out, true
}
