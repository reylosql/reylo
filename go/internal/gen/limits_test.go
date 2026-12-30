package gen

import "testing"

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
