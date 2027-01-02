package results

import (
	"encoding/json"
	"math/big"
	"os"
	"reflect"
	"strings"
	"testing"
	"time"
)

// TestKeeps holds which types a column may come back as to the engine's table of them, engine/clickhouse/kept.json.
func TestKeeps(t *testing.T) {
	b, err := os.ReadFile("../../../../engine/clickhouse/kept.json")
	if err != nil {
		t.Fatal(err)
	}
	type pair struct {
		from string
		to   []string
	}
	var table struct {
		Kept, Changed []struct{ Pairs [][2]json.RawMessage }
	}
	if err := json.Unmarshal(b, &table); err != nil {
		t.Fatal(err)
	}
	read := func(raw [2]json.RawMessage) (p pair) {
		if err := json.Unmarshal(raw[0], &p.from); err != nil {
			t.Fatal(err)
		}
		if err := json.Unmarshal(raw[1], &p.to); err != nil {
			t.Fatal(err)
		}
		return p
	}
	kept, changed := 0, 0
	// A struct, or a value of any type, is read only as the type it was: another is an error that says so.
	whole := func(name string) bool {
		for _, of := range []string{"Tuple", "Nested", "Point", "Map", "Variant", "Dynamic", "JSON"} {
			if strings.Contains(name, of) {
				return true
			}
		}
		return false
	}
	for _, group := range table.Kept {
		for _, raw := range group.Pairs {
			for p, i := read(raw), 0; i < len(p.to); i++ {
				if whole(p.from) || whole(p.to[i]) {
					continue
				}
				kept++
				if !reyloCHKeeps(reyloCHShape(p.to[i]), reyloCHShape(p.from)) {
					t.Errorf("%s in %s is refused", p.from, p.to[i])
				}
			}
		}
	}
	for _, group := range table.Changed {
		for _, raw := range group.Pairs {
			for p, i := read(raw), 0; i < len(p.to); i++ {
				want, got := reyloCHShape(p.to[i]), reyloCHShape(p.from)
				// A decimal.Decimal holds any, and a string any label.
				if want == got || want == "Decimal" {
					continue
				}
				changed++
				if reyloCHKeeps(want, got) {
					t.Errorf("%s in %s is taken", p.from, p.to[i])
				}
			}
		}
	}
	if kept < 50 || changed < 50 {
		t.Errorf("read %d kept and %d changed", kept, changed)
	}
}

func TestWiden(t *testing.T) {
	ptr := func(v any) any {
		p := reflect.New(reflect.TypeOf(v))
		p.Elem().Set(reflect.ValueOf(v))
		return p.Interface()
	}
	var none *any
	at := time.Unix(1, 0)
	for _, c := range []struct{ src, want any }{
		{uint8(200), uint64(200)}, {int8(-3), int64(-3)}, {uint32(4294967295), float64(4294967295)}, {float32(0.5), 0.5}, {true, uint8(1)}, {false, int64(0)},
		{true, ptr(true)}, {true, ptr(uint8(1))}, {true, big.NewInt(1)}, {[]bool{true}, []*bool{ptr(true).(*bool)}},
		{uint8(7), ptr(uint64(7))}, {ptr(uint8(7)), ptr(uint64(7))}, {(*uint8)(nil), (*uint64)(nil)}, {none, (*float64)(nil)}, {none, (*string)(nil)},
		{uint64(18446744073709551615), new(big.Int).SetUint64(18446744073709551615)}, {ptr(int8(-3)), big.NewInt(-3)}, {none, (*big.Int)(nil)}, {at, ptr(at)}, {"a", ptr("a")},
		{[]uint8{1, 2}, []uint64{1, 2}}, {[]*any{}, []string{}}, {[]*uint8{nil, ptr(uint8(3)).(*uint8)}, []*int64{nil, ptr(int64(3)).(*int64)}},
	} {
		dst := reflect.New(reflect.TypeOf(c.want)).Elem()
		if err := reyloCHWiden(dst, reflect.ValueOf(c.src)); err != nil || !reflect.DeepEqual(dst.Interface(), c.want) {
			t.Errorf("%T %v as %T: %v %v", c.src, c.src, c.want, dst.Interface(), err)
		}
	}
	var n uint64
	if err := reyloCHWiden(reflect.ValueOf(&n).Elem(), reflect.ValueOf(none)); err == nil {
		t.Error("a null was read into a uint64")
	}
}
