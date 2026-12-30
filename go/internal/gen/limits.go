package gen

import (
	"fmt"
	"strings"
)

// A type that a statement writes for a parameter, on a row's member or in a cast that Reylo expands, is the
// parameter's own. A number it would round is refused, and a time finer than it is cut to it, never rounded up. A
// column that a parameter of its own is stored in rounds by the database's rule, and nothing here asks it.

// seconds is how many digits of a second a time type keeps, or -1 for a type that isn't one or doesn't say.
func (t *Type) seconds() int {
	switch t.Kind {
	case "time", "datetime", "instant", "zoned_datetime", "duration":
		switch t.Tick {
		case "1", "60":
			return 0
		case "1/300":
			// SQL Server's datetime, which is read to the millisecond.
			return 3
		}
		if zeros, ok := strings.CutPrefix(t.Tick, "1/1"); ok && strings.Trim(zeros, "0") == "" {
			return len(zeros)
		}
	}
	return -1
}

// limited says whether a type, or an array's element, keeps less than a value of its kind may hold: a decimal of a
// stated size, or a time of fewer digits than its database's finest.
func (m *mapper) limited(t *Type) bool {
	if t = valueKind(t); t == nil {
		return false
	}
	if t.Element != nil && t.Kind == "array" {
		return m.limited(t.Element.Type)
	}
	finest := 6
	if m.pkg.dialect == "sqlserver" {
		finest = 7
	}
	return t.Kind == "decimal" && t.Precision > 0 && !m.pkg.money(t) || t.seconds() >= 0 && t.seconds() < finest
}

// kept is write, a writer of a limited type's text on Postgres, held to what the type keeps.
func (m *mapper) kept(t *Type, write string) string {
	if t = valueKind(t); t.Kind == "array" || !m.limited(t) {
		return write
	}
	if t.Kind == "decimal" {
		m.pkg.uses["reyloWithin"] = true
		return fmt.Sprintf("reyloWithin(%d, %d, %s)", t.Precision-t.Scale, t.Scale, write)
	}
	m.pkg.uses["reyloCut"] = true
	return fmt.Sprintf("reyloCut(%d, %s)", t.seconds(), write)
}

// keptValue is a value of a limited type as database/sql takes it, held to what the type keeps.
func (m *mapper) keptValue(t *Type, value string) string {
	if t = valueKind(t); !m.limited(t) {
		return value
	}
	if t.Kind == "decimal" {
		m.pkg.uses["reyloValueWithin"] = true
		return fmt.Sprintf("reyloValueWithin(%d, %d, %s)", t.Precision-t.Scale, t.Scale, value)
	}
	m.pkg.uses["reyloValueCut"] = true
	return fmt.Sprintf("reyloValueCut(%d, %s)", t.seconds(), value)
}
