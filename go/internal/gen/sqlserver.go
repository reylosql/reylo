package gen

import (
	"fmt"
	"strings"
)

// execSQL is what go-mssqldb is asked to run for a SQL Server statement with n parameters: the call of
// sp_executesql the driver would otherwise make itself, with the types it declares its parameters as
// (reyloDeclared). They are @p_1, @p_2 and so on in params' order, as the engine writes them
// (engine/core/src/lex.rs, Target::AtNumbered). The statement is an argument and not part of the text,
// where a string would join a line that ends in a backslash to the next. The text is a statement and not
// the procedure's bare name, so that a wrapper of the driver may put a comment before it, and names the
// statement's file, by which a log tells it from another.
func execSQL(source string, n int) string {
	var b strings.Builder
	b.WriteString("exec sp_executesql @statement, @types")
	for i := 1; i <= n; i++ {
		fmt.Fprintf(&b, ", @p_%d = @p_%d", i, i)
	}
	return b.String() + " /* " + source + " */"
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
	param := func(typ string) string { return fmt.Sprintf("reyloParam{%q, %s}", typ, bound) }
	t := valueKind(s.Type)
	if t.Kind == "json" || structured(t) {
		return param("nvarchar(max)"), nil
	}
	if t.Kind == "enum" && t.Of != nil {
		t = t.Of
	}
	// A text parameter as a *string, nil for NULL.
	text := field
	if !strings.HasPrefix(goType, "*") {
		text = "&" + field
	}
	switch {
	case m.pkg.codec(t) == shopspring:
		text = use("reyloDecimalText") + "(" + text + ")"
	case t.Kind == "decimal" && strings.TrimPrefix(goType, "*") == "float64":
		text = use("reyloExactText") + "(" + text + ")"
	case isStamp(t) && strings.TrimPrefix(goType, "*") == "string":
		layouts := `"2006-01-02"`
		if t.Kind == "datetime" {
			layouts = `"2006-01-02T15:04:05.9999999", "2006-01-02 15:04:05.9999999", "2006-01-02T15:04", "2006-01-02 15:04", "2006-01-02"`
		}
		bound = fmt.Sprintf("%s(%s, %s)", use("reyloStampTime"), text, layouts)
	case strings.TrimPrefix(goType, "*") != "string":
		text = "(*string)(" + text + ")"
	}
	switch t.Label {
	case "bit", "tinyint", "smallint", "int", "bigint", "real", "float", "uniqueidentifier", "datetime2", "datetimeoffset":
		return param(t.Label), nil
	case "time":
		if strings.TrimPrefix(goType, "*") == "string" {
			bound = use("reyloClockArg") + "(" + text + ")"
		}
		return param(t.Label), nil
	case "decimal", "numeric":
		return fmt.Sprintf("%s(%q, %d, %d, %s)", use("reyloDecimal"), fmt.Sprintf("%s(%d, %d)", t.Label, t.Precision, t.Scale), t.Precision-t.Scale, t.Scale, text), nil
	case "money", "smallmoney":
		// It holds only part of the numbers with as many digits as its largest.
		return fmt.Sprintf("%s(%q, %d, %d, %s)", use("reyloDecimal"), t.Label, t.Precision-t.Scale-1, t.Scale, text), nil
	case "date", "datetime", "smalldatetime":
		return fmt.Sprintf("%s(%q, %s)", use("reyloDateTime"), t.Label, bound), nil
	case "binary", "varbinary", "image", "timestamp", "rowversion":
		return fmt.Sprintf("%s(%d, %s)", use("reyloVarBinary"), t.length(), bound), nil
	case "nchar", "nvarchar", "sysname", "ntext":
		// A fixed-length type as its variable one, since the blanks it pads with count in a LIKE pattern.
		return fmt.Sprintf("%s(%d, %s)", use("reyloNVarChar"), t.length(), text), nil
	case "char", "varchar", "text":
		length := t.length()
		if t.Encoding == "" {
			// A code page the format doesn't name (Japanese's), whose text's length it leaves out too.
			length = 8000
		}
		return fmt.Sprintf("%s(%d, %s)", use("reyloVarChar"), length, text), nil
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
