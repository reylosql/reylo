// Package results holds what reads a ClickHouse result whose column came back as another type than the statement's own.
package results

import (
	"database/sql"
	"errors"
	"fmt"
	"math/big"
	"reflect"
	"regexp"
	"slices"
	"strconv"
	"strings"
)

var reyloCHToken = regexp.MustCompile("\x60(?:[^\x60\\\\]|\\\\.)*\x60|'(?:[^'\\\\]|\\\\.)*'|[A-Za-z_0-9.]+|[(),=-]")

// reyloCHShape is a type's text without what its Go type doesn't turn on: an enum's labels, a decimal's digits, a time's
// zone, and LowCardinality.
func reyloCHShape(name string) string {
	tokens, at := reyloCHToken.FindAllString(name, -1), 0
	next := func() string {
		if at < len(tokens) {
			at++
			return tokens[at-1]
		}
		return ""
	}
	peek := func(n int) string {
		if at+n < len(tokens) {
			return tokens[at+n]
		}
		return ""
	}
	var read func() string
	read = func() string {
		outer := next()
		if peek(0) != "(" {
			return outer
		}
		next()
		if outer == "SimpleAggregateFunction" {
			// What it holds is of the type that follows the function's name, and its parameters.
			for depth := 0; depth > 0 || peek(0) != ","; {
				switch next() {
				case "(":
					depth++
				case ")":
					depth--
				case "":
					return outer
				}
			}
			next()
			inner := read()
			next()
			return inner
		}
		switch outer {
		case "Decimal32", "Decimal64", "Decimal128", "Decimal256":
			outer = "Decimal"
		case "DateTime64":
			outer += "(" + peek(0) + ")"
		case "Array", "Map", "Nullable", "LowCardinality", "Tuple", "Nested", "Variant":
			var parts []string
			for {
				field := ""
				if after := peek(1); after != "(" && after != ")" && after != "," && after != "" {
					if field = next(); field[0] == '\x60' {
						field = strings.NewReplacer("\\\x60", "\x60", "\\\\", "\\").Replace(field[1 : len(field)-1])
					}
					field = strconv.Quote(field) + " "
				}
				parts = append(parts, field+read())
				if next() != "," {
					break
				}
			}
			if outer == "Tuple" && len(parts) > 0 && parts[0][0] == '"' {
				// A struct's fields are filled by name, in any order.
				slices.Sort(parts)
			}
			switch inner := strings.Join(parts, ", "); outer {
			case "LowCardinality":
				return inner
			case "Nested":
				return "Array(Tuple(" + inner + "))"
			default:
				return outer + "(" + inner + ")"
			}
		}
		for depth := 1; depth > 0; {
			switch next() {
			case "(":
				depth++
			case ")", "":
				depth--
			}
		}
		return outer
	}
	return read()
}

// reyloCHFloats are the bits of a whole number each float holds.
var reyloCHFloats = map[string]int{"BFloat16": 8, "Float32": 24, "Float64": 53}

// reyloCHKeeps says whether a column of the shape want holds every value of the shape got. ClickHouse folds a value it
// knows as a statement runs, so an if that a parameter settles comes back as its branch's type, and a 0 there as a UInt8.
// The relation is engine/clickhouse/src/types.rs's, kept.
func reyloCHKeeps(want, got string) bool {
	if got == want || got == "Nothing" {
		return true
	}
	inside := func(shape, outer string) (string, bool) {
		inner, ok := strings.CutPrefix(shape, outer+"(")
		return strings.TrimSuffix(inner, ")"), ok
	}
	if into, ok := inside(want, "Nullable"); ok {
		if inner, ok := inside(got, "Nullable"); ok {
			got = inner
		}
		return reyloCHKeeps(into, got)
	}
	if into, ok := inside(want, "Array"); ok {
		inner, ok := inside(got, "Array")
		return ok && reyloCHKeeps(into, inner)
	}
	if digits, ok := inside(want, "DateTime64"); ok {
		held, finer := inside(got, "DateTime64")
		return got == "DateTime" || finer && held < digits && digits < "9"
	}
	whole := func(shape string) (int, bool) {
		digits, unsigned := strings.CutPrefix(shape, "UInt")
		if !unsigned {
			digits, _ = strings.CutPrefix(shape, "Int")
		}
		bits, err := strconv.Atoi(digits)
		if err != nil {
			return 0, false
		}
		return bits, unsigned
	}
	bits, unsigned := whole(got)
	into, intoUnsigned := whole(want)
	switch float := reyloCHFloats[want]; {
	case want == "Date32":
		return got == "Date"
	case want == "Enum16":
		return got == "Enum8"
	case got == "Bool":
		return into > 0
	case bits == 0:
		return reyloCHFloats[got] > 0 && reyloCHFloats[got] < float
	case into > 0 && unsigned == intoUnsigned:
		return bits <= into
	case into > 0:
		return unsigned && bits < into
	case float > 0 && unsigned:
		return bits <= float
	case float > 0:
		return bits-1 <= float
	}
	return want == "Decimal"
}

// reyloCHWiden puts a value that clickhouse-go read as one type in dst, which it reads a type that keeps it into.
func reyloCHWiden(dst, src reflect.Value) error {
	if src.Type() == dst.Type() {
		dst.Set(src)
		return nil
	}
	if src.Kind() == reflect.Pointer {
		if !src.IsNil() {
			return reyloCHWiden(dst, src.Elem())
		}
		if dst.Kind() != reflect.Pointer {
			return errors.New("it is null, and the statement's own is never null")
		}
		dst.SetZero()
		return nil
	}
	if src.Kind() == reflect.Bool && (dst.CanInt() || dst.CanUint() || dst.Type() == reflect.TypeFor[*big.Int]()) {
		n := uint8(0)
		if src.Bool() {
			n = 1
		}
		src = reflect.ValueOf(n)
	}
	text := ""
	if n, ok := src.Interface().(big.Int); ok {
		text = n.String()
	} else if src.CanInt() || src.CanUint() {
		text = fmt.Sprint(src.Interface())
	}
	if n, ok := new(big.Int).SetString(text, 10); ok && dst.Type() == reflect.TypeFor[*big.Int]() {
		dst.Set(reflect.ValueOf(n))
		return nil
	}
	switch {
	case dst.Kind() == reflect.Pointer:
		v := reflect.New(dst.Type().Elem())
		dst.Set(v)
		return reyloCHWiden(v.Elem(), src)
	case dst.Kind() == reflect.Slice && src.Kind() == reflect.Slice:
		list := reflect.MakeSlice(dst.Type(), src.Len(), src.Len())
		dst.Set(list)
		for i := range src.Len() {
			if err := reyloCHWiden(list.Index(i), src.Index(i)); err != nil {
				return err
			}
		}
		return nil
	case dst.CanInt() || dst.CanUint() || dst.CanFloat():
		if src.CanInt() || src.CanUint() || src.CanFloat() {
			dst.Set(src.Convert(dst.Type()))
			return nil
		}
	case text != "":
		if decimal, ok := dst.Addr().Interface().(sql.Scanner); ok {
			return decimal.Scan(text)
		}
	}
	return fmt.Errorf("can't read %s as %s", src.Type(), dst.Type())
}
