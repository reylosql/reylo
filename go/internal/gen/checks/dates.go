package checks

import (
	"regexp"
	"strconv"
	"strings"
	"time"
)

var reyloTimeForm = regexp.MustCompile(`^([0-9]{2}):([0-9]{2}):([0-9]{2})(?:[.][0-9]+)?(?:[zZ]|([+-])([0-9]{2}):([0-9]{2}))$`)

// reyloIsDate says whether text is RFC 3339's date.
func reyloIsDate(text string) bool {
	_, err := time.Parse(time.DateOnly, text)
	return err == nil
}

// reyloIsTime says whether text is RFC 3339's time, with its offset. A leap second is 23:59:60 in UTC.
func reyloIsTime(text string) bool {
	m := reyloTimeForm.FindStringSubmatch(text)
	if m == nil {
		return false
	}
	n := func(i int) int { v, _ := strconv.Atoi(m[i]); return v }
	if n(1) > 23 || n(2) > 59 || n(3) > 60 || n(5) > 23 || n(6) > 59 {
		return false
	}
	offset := n(5)*60 + n(6)
	if m[4] == "-" {
		offset = -offset
	}
	return n(3) < 60 || (n(1)*60+n(2)-offset+2*24*60)%(24*60) == 24*60-1
}

// reyloIsDateTime says whether text is RFC 3339's date and time.
func reyloIsDateTime(text string) bool {
	return len(text) > 10 && strings.ContainsRune("tT ", rune(text[10])) && reyloIsDate(text[:10]) && reyloIsTime(text[11:])
}
