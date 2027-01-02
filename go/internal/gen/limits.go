package gen

import (
	"fmt"
	"strings"
)

// A type that a statement writes for a parameter, on a row's member or in a cast that Reylo expands, is the
// parameter's own. A number it would round is refused, and so is text or bytes longer than it, and a time finer than
// it is cut to it, never rounded up. A column that a parameter of its own is stored in rounds by the database's rule,
// and nothing here asks it.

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

// holds is how much text or bytes a type holds, as the arguments of reyloHolds: how many, whether it takes no fewer, and
// in what unit. It is "" for a type that states none.
func (m *mapper) holds(t *Type) string {
	n, unit := t.length(), "characters"
	switch {
	case m.pkg.dialect == "sqlite":
		// Which keeps text whole whatever length its type states.
		return ""
	case m.pkg.dialect == "postgres" && t.Label == "name":
		n, unit = 63, "bytes"
	case t.Kind == "bytes":
		unit = "bytes"
	case t.Size != nil && t.Size.Unit == "code_unit":
		unit = "UTF-16 units"
	case t.Size != nil && t.Size.Unit == "byte" && codePages[t.Encoding] == "":
		// The code pages SQL Server's own characters are listed for keep each in one byte, and count as characters.
		unit = "bytes"
	}
	if n == 0 || t.Kind != "string" && t.Kind != "bytes" || t.hardware() != "" {
		return ""
	}
	return fmt.Sprintf("%d, %t, %q", n, t.Kind == "bytes" && t.Size.Exact != nil, unit)
}

// oneByte says whether a type is Postgres's "char".
func (m *mapper) oneByte(t *Type) bool {
	return m.pkg.dialect == "postgres" && t.Kind == "string" && t.Label == "char"
}

// catalog says whether a type, or an array's element, is one of Postgres's own that it cuts a parameter to with no error:
// "char" to its first byte, and name to 63.
func (m *mapper) catalog(t *Type) bool {
	if t.Kind == "array" && t.Element != nil && t.Element.Type != nil {
		return m.catalog(t.Element.Type)
	}
	return m.oneByte(t) || t.Kind == "string" && t.Label == "name"
}

// limited says whether a type, or an array's element, keeps less than a value of its kind may hold: a decimal, text or
// bytes of a stated size, or a time of fewer digits than its database's finest.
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
	return m.holds(t) != "" || m.oneByte(t) || t.Kind == "decimal" && t.Precision > 0 && !m.pkg.money(t) || t.seconds() >= 0 && t.seconds() < finest
}

// kept is write, a writer of a limited type's text on Postgres, held to what the type keeps.
func (m *mapper) kept(t *Type, write string) string {
	if t = valueKind(t); t.Kind == "array" || !m.limited(t) {
		return write
	}
	if m.oneByte(t) {
		m.pkg.uses["reyloOneByte"] = true
		return "reyloOneByte(" + write + ")"
	}
	if holds := m.holds(t); holds != "" {
		m.pkg.uses["reyloHeldTo"] = true
		return fmt.Sprintf("reyloHeldTo(%s, %s)", holds, write)
	}
	if t.Kind == "decimal" {
		m.pkg.uses["reyloWithin"] = true
		return fmt.Sprintf("reyloWithin(%d, %d, %s)", t.Precision-t.Scale, t.Scale, write)
	}
	m.pkg.uses["reyloCut"] = true
	return fmt.Sprintf("reyloCut(%d, %s)", t.seconds(), write)
}

// heldWhole is text or bytes as database/sql takes them, or an error where t doesn't hold them whole.
func (m *mapper) heldWhole(t *Type, goType, field string) string {
	name := "reyloBytesHeld"
	if t.Kind == "string" {
		name, field = "reyloTextHeld", m.asText(t, goType, field)
	}
	m.pkg.uses[name] = true
	return fmt.Sprintf("%s(%s, %s)", name, m.holds(t), field)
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

// asText is a value whose Go type is a string, or a decimal of any, as a *string that is nil for a null.
func (m *mapper) asText(t *Type, goType, field string) string {
	if !strings.HasPrefix(goType, "*") {
		field = "&" + field
	}
	switch {
	case m.pkg.codec(t) == shopspring:
		m.pkg.uses["reyloDecimalText"] = true
		return "reyloDecimalText(" + field + ")"
	case t.Kind == "decimal" && strings.TrimPrefix(goType, "*") == "float64":
		m.pkg.uses["reyloExactText"] = true
		return "reyloExactText(" + field + ")"
	case strings.TrimPrefix(goType, "*") != "string":
		return "(*string)(" + field + ")"
	}
	return field
}
