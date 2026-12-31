package gen

import (
	"fmt"
	"strconv"
	"strings"
)

// execSQL is what go-mssqldb is asked to run for a SQL Server statement with n parameters: the call of
// sp_executesql the driver would otherwise make itself, with the types it declares its parameters as
// (reyloDeclared). They are @p_1, @p_2 and so on in params' order, as the engine writes them
// (engine/core/src/lex.rs, Target::AtNumbered). The statement is an argument and not part of the text,
// where a string would join a line that ends in a backslash to the next. The text is a statement and not
// the procedure's bare name, so that a wrapper of the driver may put a comment before it, and ends with tag,
// the comment naming the statement's file, by which a log tells it from another.
func execSQL(tag string, n int) string {
	var b strings.Builder
	b.WriteString("exec sp_executesql @statement, @types")
	for i := 1; i <= n; i++ {
		fmt.Fprintf(&b, ", @p_%d = @p_%d", i, i)
	}
	if tag != "" {
		b.WriteString(" " + tag)
	}
	return b.String()
}

// declare is a SQL Server parameter with the type it is declared as, for reyloDeclared: the one its
// descriptor names, where declaring it changes no value. goType is the field's Go type, field the
// expression that reads it, and bound what bind makes of it.
func (m *mapper) declare(s Slot, goType, field, bound string) (string, error) {
	use := func(name string) string {
		m.pkg.uses[name] = true
		return name
	}
	use("reyloDeclared")
	where := strconv.Quote(fmt.Sprintf("%s: parameter :%s", m.file.source, s.Name))
	param := func(typ string) string { return fmt.Sprintf("reyloParam{%q, %s}", typ, bound) }
	t := valueKind(s.Type)
	if t.Kind == "json" || structured(t) {
		return param("nvarchar(max)"), nil
	}
	if t.Kind == "enum" && t.Of != nil {
		t = t.Of
	}
	text := m.asText(t, goType, field)
	// A result takes the type it has, or a cast gives it one.
	digits := t.seconds()
	if s.Length != nil {
		digits = *s.Length
	}
	own := (s.Length != nil || s.Cast) && digits >= 0
	kept := func() string {
		typ := t.Label
		if typ != "datetime" && typ != "smalldatetime" {
			typ = fmt.Sprintf("%s(%d)", typ, digits)
		}
		return fmt.Sprintf("%s(%q, %d, %s)", use("reyloKeptTime"), typ, digits, bound)
	}
	whole := func(declared string) string {
		narrow := t.Kind == "string" && (t.Label == "char" || t.Label == "varchar")
		if s.Cast && narrow && t.Encoding == "" && t.Size == nil {
			// A code page of two bytes, as Japanese's, whose texts' length the format leaves out.
			var n int64
			if _, err := fmt.Sscanf(strings.TrimLeft(s.Written, "varch"), "(%d)", &n); err == nil {
				sized := *t
				sized.Size = &Size{Unit: "byte", Max: &n}
				t = &sized
			}
		}
		if !s.Cast || m.holds(t) == "" {
			return declared
		}
		if isSlice(goType) && !s.Nullable && !s.Optional {
			field = m.orEmpty(goType, field)
		}
		held := m.heldWhole(t, goType, field)
		if narrow && t.Encoding == "" {
			held = fmt.Sprintf("%s(\"\", %s)", use("reyloInPage"), held)
		}
		return fmt.Sprintf("%s(%s, %s, %s)", use("reyloCastHeld"), where, held, declared)
	}
	switch t.Label {
	case "bit", "tinyint", "smallint", "int", "bigint", "real", "float", "uniqueidentifier":
		return param(t.Label), nil
	case "datetime2", "datetimeoffset", "time":
		if t.Label == "time" && strings.TrimPrefix(goType, "*") == "string" {
			bound = m.named(s, goType, field, use("reyloClockArg")+"("+text+")")
		}
		if own {
			return kept(), nil
		}
		return param(t.Label), nil
	case "decimal", "numeric":
		if s.Cast {
			bound = m.named(s, goType, field, m.keptText(t, text))
			return param(fmt.Sprintf("%s(%d, %d)", t.Label, t.Precision, t.Scale)), nil
		}
		if t.Precision == 0 {
			return fmt.Sprintf("%s(%s, %s)", use("reyloFactor"), where, text), nil
		}
		return fmt.Sprintf("%s(%s, %q, %d, %d, %s)", use("reyloDecimal"), where, fmt.Sprintf("%s(%d, %d)", t.Label, t.Precision, t.Scale), t.Precision-t.Scale, t.Scale, text), nil
	case "money", "smallmoney":
		if s.Cast {
			bound = m.named(s, goType, field, m.keptText(t, text))
			return param(t.Label), nil
		}
		// It holds only part of the numbers with as many digits as its largest.
		return fmt.Sprintf("%s(%s, %q, %d, %d, %s)", use("reyloDecimal"), where, t.Label, t.Precision-t.Scale-1, t.Scale, text), nil
	case "date", "datetime", "smalldatetime":
		if own && t.Label != "date" {
			return kept(), nil
		}
		return fmt.Sprintf("%s(%q, %s)", use("reyloDateTime"), t.Label, bound), nil
	case "binary", "varbinary", "image", "timestamp", "rowversion":
		return whole(fmt.Sprintf("%s(%d, %s)", use("reyloVarBinary"), t.length(), bound)), nil
	case "nchar", "nvarchar", "sysname", "ntext":
		// A fixed-length type as its variable one, since the blanks it pads with count in a LIKE pattern.
		return whole(fmt.Sprintf("%s(%s, %d, %s)", use("reyloNVarChar"), where, t.length(), text)), nil
	case "char", "varchar", "text":
		switch t.Encoding {
		case "UTF-8":
			return whole(fmt.Sprintf("%s(%s, %d, %s)", use("reyloVarCharUTF8"), where, t.length(), text)), nil
		case "":
			// A code page the format doesn't name (Japanese's), whose text's length it leaves out too.
			return whole(fmt.Sprintf("%s(%s, 8000, %s)", use("reyloVarCharUnnamed"), where, text)), nil
		}
		return whole(fmt.Sprintf("%s(%s, %s, %d, %s)", use("reyloVarChar"), where, use(pageHelper(t.Encoding)), t.length(), text)), nil
	}
	return "", fmt.Errorf("the parameter :%s is %s, which this generator can't declare to SQL Server: cast it in the statement", s.Name, t.Label)
}

// length is how many bytes or characters a text or a binary type holds at most, 0 for no bound.
func (t *Type) length() int64 {
	switch {
	case t.Size == nil:
		return 0
	case t.Size.Exact != nil:
		return *t.Size.Exact
	case t.Size.Max != nil:
		return *t.Size.Max
	}
	return 0
}
