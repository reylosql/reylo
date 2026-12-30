package gen

import (
	"encoding/json"
	"maps"
	"slices"
)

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
	// The tables the statement reads or writes.
	Capabilities struct {
		Tables tableNames `json:"tables"`
	} `json:"capabilities"`
}

// tableNames are the keys of a descriptor's tables, or none where it says "unknown", as for a write that
// fires a trigger.
type tableNames []string

func (t *tableNames) UnmarshalJSON(b []byte) error {
	var tables map[string]json.RawMessage
	if string(b) != `"unknown"` {
		if err := json.Unmarshal(b, &tables); err != nil {
			return err
		}
	}
	*t = slices.Sorted(maps.Keys(tables))
	return nil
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
	Infinity     bool        `json:"infinity"`
	NaN          bool        `json:"nan"`
	Distinct     bool        `json:"distinct"`
	Offset       bool        `json:"offset"`   // whether each time of day keeps a UTC offset beside it
	Encoding     string      `json:"encoding"` // a string's character set, where it isn't any Unicode text
	Size         *Size       `json:"size"`     // how many elements an array holds, or characters or bytes a string or bytes do
	Element      *Slot       `json:"element"`
	Of           *Type       `json:"type"` // an enum's: the kind its values are
	Fields       []Slot      `json:"fields"`
	Values       []EnumValue `json:"values"`
	// A JSON value's: the JSON Schema every value satisfies, of a document a statement builds the
	// JSON its database writes there. Without one, any JSON.
	Schema json.RawMessage `json:"schema"`
	// Whether the type is a SQLite column's declaration's (readDeclared), to which no value is held.
	declared bool
}

// Size is how many elements, characters or bytes a value holds: exactly Exact, or at most Max, where known.
type Size struct {
	Exact *int64 `json:"exact"`
	Max   *int64 `json:"max"`
}

type EnumValue struct {
	Value string `json:"value"`
	Name  string `json:"name"`
}

// UnmarshalJSON reads a literal as the enum of its one value, by which every reader reads it.
func (t *Type) UnmarshalJSON(data []byte) error {
	type plain Type
	if err := json.Unmarshal(data, (*plain)(t)); err != nil {
		return err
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
