package gen

import (
	"fmt"
	"strings"
	"testing"
)

// TestSeconds reads how many digits of a second a type keeps off its smallest step.
func TestSeconds(t *testing.T) {
	for _, c := range []struct {
		kind, tick string
		want       int
	}{
		{"datetime", "1", 0}, {"datetime", "1/10", 1}, {"instant", "1/1000000", 6}, {"time", "1/10000000", 7}, {"datetime", "1/300", 3}, {"datetime", "60", 0}, {"duration", "", -1}, {"integer", "1", -1},
	} {
		if got := (&Type{Kind: c.kind, Tick: c.tick}).seconds(); got != c.want {
			t.Errorf("a %s of %q keeps %d digits, not %d", c.kind, c.tick, got, c.want)
		}
	}
}

// TestCodePages holds a varchar to its code page, cast or not, and a cast to ASCII in one of two bytes, which the engine
// doesn't name and whose texts' length it leaves out.
func TestCodePages(t *testing.T) {
	four := int64(4)
	for _, c := range []struct {
		of         Type
		want, cast string
	}{
		{Type{Encoding: "windows-1252", Size: &Size{Unit: "byte", Max: &four}}, `reyloVarChar("q.sql: parameter :V", reyloPagewindows1252, 4, &q.V)`, `reyloTextHeld(4, false, "characters", &q.V)`},
		{Type{Encoding: "UTF-8", Size: &Size{Unit: "byte", Max: &four}}, `reyloVarCharUTF8("q.sql: parameter :V", 4, &q.V)`, `reyloTextHeld(4, false, "bytes", &q.V)`},
		{Type{}, `reyloVarCharUnnamed("q.sql: parameter :V", 8000, &q.V)`, `reyloInPage("", reyloTextHeld(4, false, "bytes", &q.V))`},
	} {
		c.of.Kind, c.of.Label = "string", "varchar"
		p := newPkg("db", sqlLib)
		p.dialect = "sqlserver"
		m := &mapper{pkg: p, file: newFile("q.sql"), query: "Q"}
		if got, err := m.declare(Slot{Name: "V", Type: &c.of}, "string", "q.V", "q.V"); err != nil || got != c.want {
			t.Errorf("%q: %s %v, not %s", c.of.Encoding, got, err, c.want)
		}
		want := fmt.Sprintf(`reyloCastHeld("q.sql: parameter :V", %s, %s)`, c.cast, c.want)
		if got, err := m.declare(Slot{Name: "V", Type: &c.of, Cast: true, Written: "varchar(4)"}, "string", "q.V", "q.V"); err != nil || got != want {
			t.Errorf("%q, cast: %s %v, not %s", c.of.Encoding, got, err, want)
		}
	}
	if !strings.ContainsRune(codePages["windows-1252"], '€') || strings.ContainsRune(codePages["windows-1252"], '李') {
		t.Error(codePages["windows-1252"])
	}
}
