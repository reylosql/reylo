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

// keptText is a decimal's text, a *string, as database/sql takes it, held to what the type keeps.
func (m *mapper) keptText(t *Type, text string) string {
	within := "reyloValueWithin"
	if m.pkg.dialect == "mysql" {
		within = "reyloMySQLWithin"
	}
	m.pkg.uses[within] = true
	return fmt.Sprintf("%s(%d, %d, %s)", within, t.Precision-t.Scale, t.Scale, text)
}

// digits is how many digits of a second a time is cut to on MySQL: what its type keeps where that is the parameter's
// own, or the most MySQL does.
func (t *Type) digits(own bool) int {
	if n := t.seconds(); own && n >= 0 {
		return n
	}
	return 6
}

// asText is a value whose Go type is a string, or a decimal's, as a *string that is nil for a null.
func (m *mapper) asText(t *Type, goType, field string) string {
	if !strings.HasPrefix(goType, "*") {
		field = "&" + field
	}
	switch {
	case m.pkg.codec(t) == shopspring:
		m.pkg.uses["reyloDecimalText"] = true
		return "reyloDecimalText(" + field + ")"
	case strings.TrimPrefix(goType, "*") != "string":
		return "(*string)(" + field + ")"
	}
	return field
}
