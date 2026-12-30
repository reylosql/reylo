package gen

import (
	"os"
	"strings"
	"testing"
)

// TestClickHouseRefusals gives the generator what clickhouse-go would read as another value, or not at all, each with a
// statement's descriptors as the engine prints them for the SQL they hold.
func TestClickHouseRefusals(t *testing.T) {
	cast := "x::Array(Tuple(key K, value V))"
	want := map[string]string{
		"map_in_map.sql":        "is a Map inside another value, of which clickhouse-go drops a repeated key's entries: cast it in the statement, as " + cast,
		"map_of_tuples.sql":     `column "m" is a Map keyed by an address, or that holds a tuple, which clickhouse-go can't read whole: cast it in the statement, as ` + cast,
		"map_by_address.sql":    `column "m" is a Map keyed by an address`,
		"map_by_list.sql":       `column "m" is a Map whose keys are []uint8, by whose value no Go map finds one: cast it in the statement, as ` + cast,
		"map_by_decimal.sql":    `column "m" is a Map whose keys are decimal.Decimal`,
		"take_map_by_wide.sql":  "parameter :m is a Map whose keys are *big.Int, by whose value no Go map finds one: declare it as Array(Tuple(K, V)), and cast it to the Map",
		"take_map_by_tuple.sql": "parameter :m is a Map whose keys are ",
		"nullable_tuple.sql":    `column "t" is a Nullable(Tuple), which clickhouse-go can't read yet: select its elements, as x.a`,
		"unnamed_in_tuple.sql":  "is a Tuple of unnamed elements inside another, which clickhouse-go can't read: name them in the statement",
		"unnamed_wide.sql":      `column "t" holds another tuple, or an integer of more than 64 bits, and its elements have no names`,
		"variant_of_list.sql":   `column "v" is a Variant that may hold a list or a tuple, which has no Go type yet: select one of its types, as x.String`,
		"only_null.sql":         `column "n" is null, which has no Go type yet`,
	}
	out, err := os.ReadFile("testdata/clickhouse/refused.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	var files []string
	for f := range want {
		files = append(files, f)
	}
	descs, err := parse(out, files)
	if err != nil {
		t.Fatal(err)
	}
	for f, want := range want {
		if _, err := Generate(chLib, Codecs{}, "db", []string{f}, []Descriptor{descs[f]}); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%s: %v, not %s", f, err, want)
		}
	}
}
