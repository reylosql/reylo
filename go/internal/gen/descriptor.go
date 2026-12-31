package gen

import (
	"encoding/json"
	"slices"
	"strings"
)

// line is what the engine prints of a statement for this generator (Format::Generator in engine/cli/src/analyze.rs): its
// file, its descriptor, and by a parameter's name the JSON Schemas its casts write, the lists of a MySQL insert that
// name its members, the length SQL Server gave it where a wider one could change a result, and the type of a cast that
// Reylo expands.
type line struct {
	File       string                `json:"file"`
	Descriptor Descriptor            `json:"descriptor"`
	Casts      map[string][]JSONCast `json:"casts"`
	Lists      map[string][]List     `json:"lists"`
	Lengths    map[string]int        `json:"bind_lengths"`
	Types      map[string]string     `json:"cast_types"`
}

// Descriptor is one statement's type descriptor, as `reylo analyze --format json` prints it
// (https://reylo.dev/docs/typedefs). Only what the generator reads is declared.
type Descriptor struct {
	File        string            `json:"file"`
	Dialect     Dialect           `json:"dialect"`
	SQL         string            `json:"sql"`
	Binds       []string          `json:"binds"` // the parameter each ? binds, where one is written twice
	Kind        string            `json:"kind"`
	Comment     string            `json:"comment"`
	Params      []Slot            `json:"params"`
	Result      *Table            `json:"result"`
	Diagnostics []json.RawMessage `json:"diagnostics"`

	// tag is the comment naming the statement's file that it is sent with (commentTag), or "" for none.
	tag string
}

// sent is the statement as it is sent. mattn/go-sqlite3 runs what follows a statement's last semicolon as
// another, a comment alone included, and gives that one's result.
func (d Descriptor) sent() string {
	sql := d.SQL
	if d.Dialect.Name == "sqlite" {
		sql = untailed(sql)
	}
	if d.tag == "" {
		return sql
	}
	return commented(sql, d.tag, d.Dialect.Name)
}

// prepares says whether a statement is prepared before it runs, whatever the driver does with one that isn't: with its
// interpolateParams, go-sql-driver/mysql writes the values into the text.
func (d Descriptor) prepares() bool {
	return d.Dialect.Name == "mysql" && slices.ContainsFunc(d.Params, misread)
}

// misread says whether MySQL may read a parameter as another value once the driver has written it into a text. It
// writes a decimal or a time in quotes, which arithmetic and an IN read as a double, and a comparison as text, and 5.0
// as the integer 5.
func misread(s Slot) bool {
	t := valueKind(s.Type)
	return t != nil && (t.Kind == "decimal" || t.Kind == "float" || t.Kind == "duration")
}

// untailed is a SQLite statement without the semicolon that ends it and what follows, which is comments and
// space at most.
func untailed(sql string) string {
	end := -1 // of the statement, once a semicolon has ended it
	for i := 0; i < len(sql); {
		next, rest := i+1, sql[i:]
		switch c := rest[0]; {
		case strings.HasPrefix(rest, "--"):
			if n := strings.IndexByte(rest, '\n'); n < 0 {
				next = len(sql)
			} else {
				next = i + n + 1
			}
		case strings.HasPrefix(rest, "/*"):
			if n := strings.Index(rest[2:], "*/"); n < 0 {
				next = len(sql)
			} else {
				next = i + n + 4
			}
		case c == '\'' || c == '"' || c == '`' || c == '[':
			// Two quotes inside one are read as another text beside it, which ends in the same place.
			by := c
			if c == '[' {
				by = ']'
			}
			if n := strings.IndexByte(rest[1:], by); n < 0 {
				next = len(sql)
			} else {
				next = i + n + 2
			}
			end = -1
		case c == ';':
			if end < 0 {
				end = i
			}
		case strings.IndexByte(" \t\n\r\f", c) < 0:
			end = -1
		}
		i = next
	}
	if end < 0 {
		return sql
	}
	return sql[:end]
}

type Dialect struct {
	Name    string `json:"name"`
	Version string `json:"version"`
}

// Table is what a statement returns: its columns, and how many rows.
type Table struct {
	Cardinality string `json:"cardinality"` // one, at_most_one, many or none
	Columns     []Slot `json:"columns"`
}

// Slot is a parameter, a column, a struct's field or an array's element.
type Slot struct {
	Name     string `json:"name"`
	Type     *Type  `json:"type"`
	Nullable bool   `json:"nullable"`
	Optional bool   `json:"optional"`
	Comment  string `json:"comment"`
	// A struct's field for every key a pattern matches, in place of a name; nil on a named field,
	// since an empty pattern is one too.
	Pattern *string `json:"pattern"`
	// A parameter's: the JSON Schemas its casts write, which no database checks and the format leaves out
	// (line.Casts).
	JSONCasts []JSONCast `json:"-"`
	// A MySQL insert's row parameter's: the statement's lists that name a member each (line.Lists).
	Lists []List `json:"-"`
	// A SQL Server parameter's, whose own type a result takes: how many digits of a second a time has (line.Lengths).
	Length *int `json:"-"`
	// A parameter's of MySQL or SQL Server: whether its ::type is a cast that Reylo expands, and that type (line.Types).
	Cast    bool   `json:"-"`
	Written string `json:"-"`
}

// List is a part of a statement, from its byte Start to End, that holds an entry for each member of a row.
type List struct {
	Start   int      `json:"start"`
	End     int      `json:"end"`
	Entries []string `json:"entries"`
}

// JSONCast is the JSON Schema a cast writes, of a whole parameter, or of a row's member.
type JSONCast struct {
	Member string          `json:"member"`
	Schema json.RawMessage `json:"schema"`
}

// Type is a type of the descriptor; Kind says which fields mean anything.
type Type struct {
	Kind         string      `json:"kind"`
	Label        string      `json:"label"`
	Bits         int         `json:"bits"`
	Unsigned     bool        `json:"unsigned"`
	Precision    int         `json:"precision"` // a decimal's digits, and how many follow the point
	Scale        int         `json:"max_scale"`
	MantissaBits int         `json:"mantissa_bits"`
	Tick         string      `json:"tick"` // a time's smallest step, in seconds: 1, or 1/1000
	Min          string      `json:"min"`  // a time's first value and its last, as ISO 8601
	Max          string      `json:"max"`
	Infinity     bool        `json:"infinity"`
	NaN          bool        `json:"nan"`
	Distinct     bool        `json:"distinct"`
	Offset       bool        `json:"offset"`   // whether each time of day keeps a UTC offset beside it
	Encoding     string      `json:"encoding"` // a string's character set, where it isn't any Unicode text
	Size         *Size       `json:"size"`     // how many elements an array holds, or characters or bytes a string or bytes do
	Element      *Slot       `json:"element"`
	Value        *Slot       `json:"-"`    // a map's, or what a document that a statement builds is written from
	Of           *Type       `json:"type"` // an enum's: the kind its values are
	Subtype      *Type       `json:"-"`    // a range's: the type of its bounds
	Fields       []Slot      `json:"fields"`
	Values       []EnumValue `json:"values"`
	Members      []*Type     `json:"members"`  // a union's
	Elements     []Slot      `json:"elements"` // a tuple's, which have no names
	Format       string      `json:"format"`   // a string's, as ipv4
	// A JSON value's that the statement didn't build: the JSON Schema every value satisfies. Without
	// one, any JSON.
	Schema json.RawMessage `json:"schema"`
	// Whether the type is a SQLite column's declaration's (readDeclared), to which no value is held.
	declared bool
}

// flatten makes an array that a statement builds of arrays, as array[array[1, 2]], one of what is in those, whose
// dimensions its values have. In Postgres the two are of one type, whose name an array of a domain over an array
// doesn't share with the domain.
func (t *Type) flatten() {
	if t == nil || t.Kind == "json" {
		return
	}
	if t.Element != nil {
		for in := t.Element.Type; t.Kind == "array" && t.Label != "" && in != nil && in.Kind == "array" && in.Label == t.Label && in.Element != nil; in = t.Element.Type {
			t.Element = in.Element
		}
		t.Element.Type.flatten()
	}
	t.Subtype.flatten()
	if t.Value != nil {
		t.Value.Type.flatten()
	}
	for _, f := range t.Fields {
		f.Type.flatten()
	}
}

// integer is the narrowest integer type that holds each value of a union of integers, or nil for another type, or where
// none of 64 bits does.
func (t *Type) integer() *Type {
	if t.Kind != "union" || len(t.Members) == 0 {
		return nil
	}
	var signed, unsigned int // the widest of each
	for _, one := range t.Members {
		if one = valueKind(one); one == nil || one.Kind != "integer" || one.Bits < 1 || one.Bits > 64 {
			return nil
		}
		if one.Unsigned {
			unsigned = max(unsigned, one.Bits)
		} else {
			signed = max(signed, one.Bits)
		}
	}
	switch {
	case signed == 0:
		return &Type{Kind: "integer", Bits: unsigned, Unsigned: true}
	case 2*unsigned <= 64:
		// A signed type of twice an unsigned one's width holds it.
		return &Type{Kind: "integer", Bits: max(signed, 2*unsigned)}
	}
	return nil
}

// widen makes each union of integers in t the integer type that holds them. MySQL sends max(id) of an INT as an INT or
// as a BIGINT, by how it runs the statement.
func (t *Type) widen() {
	if t == nil {
		return
	}
	if one := t.integer(); one != nil && t.Label == "" && !t.declared {
		*t = *one
		return
	}
	if t.Element != nil {
		t.Element.Type.widen()
	}
	if t.Value != nil {
		t.Value.Type.widen()
	}
	for _, f := range t.Fields {
		f.Type.widen()
	}
}

// Size is how many elements, characters or bytes a value holds: exactly Exact, or at most Max, where known.
type Size struct {
	Unit  string `json:"unit"` // byte or code_unit, else characters of text and bytes of bytes
	Exact *int64 `json:"exact"`
	Max   *int64 `json:"max"`
}

// network is inet or cidr for a network address of Postgres's, inet for a domain over either, which the
// format tells by its value alone, or "" for another type.
func (t *Type) network() string {
	switch {
	case t.Label == "inet" || t.Label == "cidr":
		return t.Label
	case t.Kind != "union" || len(t.Members) != 2:
		return ""
	}
	for _, m := range t.Members {
		if m.Kind != "struct" || len(m.Fields) != 2 || m.Fields[0].Name != "address" || m.Fields[1].Name != "prefix" {
			return ""
		}
	}
	return "inet"
}

// hardware is macaddr or macaddr8 for one of Postgres's, or a domain over it, or "" for another type. No other
// bytes there are of an exact length.
func (t *Type) hardware() string {
	switch {
	case t.Label == "macaddr" || t.Label == "macaddr8":
		return t.Label
	case t.Kind != "bytes" || !strings.Contains(t.Label, ".") || t.Size == nil || t.Size.Exact == nil:
		return ""
	}
	return map[int64]string{6: "macaddr", 8: "macaddr8"}[*t.Size.Exact]
}

type EnumValue struct {
	Value string `json:"value"`
	Name  string `json:"name"`
}

// UnmarshalJSON reads a literal as the enum of its one value, by which every reader reads it, and what a name
// stands for in one kind and not in another: the subtype of a range, which is a name in a geometry, and the
// value of a map or a document, which is a literal's text.
func (t *Type) UnmarshalJSON(data []byte) error {
	type plain Type
	if err := json.Unmarshal(data, (*plain)(t)); err != nil {
		return err
	}
	if t.Kind == "range" || t.Kind == "multirange" {
		return json.Unmarshal(data, &struct {
			Subtype **Type `json:"subtype"`
		}{&t.Subtype})
	}
	if t.Kind == "map" || t.Kind == "json_encoded" {
		return json.Unmarshal(data, &struct {
			Value **Slot `json:"value"`
		}{&t.Value})
	}
	if t.Kind != "literal" {
		return nil
	}
	var one EnumValue
	if err := json.Unmarshal(data, &one); err != nil {
		return err
	}
	t.Kind, t.Values = "enum", []EnumValue{one}
	return nil
}
