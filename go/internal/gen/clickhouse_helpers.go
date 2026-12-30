package gen

func init() {
	for name, h := range clickhouseHelpers {
		if _, ok := helpers[name]; ok {
			panic("two helpers are called " + name)
		}
		helpers[name] = h
	}
}

// clickhouseHelpers are the readers of go-clickhouse's packages, each from what clickhouse-go fills to a program's type.
var clickhouseHelpers = map[string]helper{
	"reyloCHMaybe": {src: `// reyloCHMaybe reads a value that may be null.
func reyloCHMaybe[R, T any](read func(R) (T, error)) func(*R) (*T, error) {
	return func(raw *R) (*T, error) {
		if raw == nil {
			return nil, nil
		}
		v, err := read(*raw)
		return &v, err
	}
}
`},
	"reyloCHEachOf": {imports: []string{"fmt"}, src: `// reyloCHEachOf reads an array.
func reyloCHEachOf[R, T any](read func(R) (T, error)) func([]R) ([]T, error) {
	return func(raw []R) (_ []T, err error) {
		out := make([]T, len(raw))
		for i, r := range raw {
			if out[i], err = read(r); err != nil {
				return nil, fmt.Errorf("element %d: %w", i+1, err)
			}
		}
		return out, nil
	}
}
`},
	"reyloCHAs": {imports: []string{"fmt"}, src: `// reyloCHAs is a key or a value of a map, which clickhouse-go gives as any, nil for a null.
func reyloCHAs[T any](raw any) (v T, err error) {
	if raw == nil {
		return v, nil
	}
	v, ok := raw.(T)
	if !ok {
		return v, fmt.Errorf("clickhouse-go gave a %T, not a %T", raw, v)
	}
	return v, nil
}
`},
	"reyloCHThen": {needs: []string{"reyloCHAs"}, src: `// reyloCHThen reads a key or a value of a map.
func reyloCHThen[R, T any](read func(R) (T, error)) func(any) (T, error) {
	return func(raw any) (v T, err error) {
		r, err := reyloCHAs[R](raw)
		if err != nil {
			return v, err
		}
		return read(r)
	}
}
`},
	"reyloCHMapOf": {imports: []string{"errors", "fmt"}, src: `// reyloCHEntries takes a Map's entries as they are stored: a Map may hold a key twice.
type reyloCHEntries struct{ list [][2]any }

func (e *reyloCHEntries) Put(key, value any)      { e.list = append(e.list, [2]any{key, value}) }
func (e *reyloCHEntries) Get(key any) (any, bool) { return nil, false }
func (e *reyloCHEntries) Keys() <-chan any        { return nil }

var errReyloCHKeys = errors.New("which a Go map can't hold: cast it in the statement, as x::Array(Tuple(key K, value V))")

// reyloCHMapOf reads a Map, or is an error where a key comes twice.
func reyloCHMapOf[K comparable, V any](key func(any) (K, error), value func(any) (V, error)) func(reyloCHEntries) (map[K]V, error) {
	return func(raw reyloCHEntries) (map[K]V, error) {
		out := make(map[K]V, len(raw.list))
		for _, entry := range raw.list {
			k, err := key(entry[0])
			if err != nil {
				return nil, fmt.Errorf("a key: %w", err)
			}
			if _, ok := out[k]; ok {
				return nil, fmt.Errorf("the key %v comes twice, %w", k, errReyloCHKeys)
			}
			if out[k], err = value(entry[1]); err != nil {
				return nil, fmt.Errorf("the key %v: %w", k, err)
			}
		}
		return out, nil
	}
}
`},
	"reyloCHDay": {imports: []string{"time"}, src: `// reyloCHDay is a date at midnight in UTC, which clickhouse-go gives at midnight in the machine's zone.
func reyloCHDay(raw time.Time) (time.Time, error) {
	return time.Date(raw.Year(), raw.Month(), raw.Day(), 0, 0, 0, 0, time.UTC), nil
}
`},
	"reyloCHCivilDay": {imports: []string{"time", civilPath}, src: `// reyloCHCivilDay is a date, which clickhouse-go gives at midnight in the machine's zone.
func reyloCHCivilDay(raw time.Time) (civil.Date, error) { return civil.DateOf(raw), nil }
`},
	"reyloCHInstant": {imports: []string{"errors", "math", "time"}, src: `// reyloCHInstant reads a DateTime64 of digits after its seconds, in UTC. clickhouse-go counts its nanoseconds in 64 bits,
// which wrap for a time before 1677 or after 2262 (https://github.com/ClickHouse/ch-go/issues/1322). The count was
// multiplied by a power of 10, so dividing by its powers of 5 modulo 2^64 gives back all but the count's highest
// bits, and the years ClickHouse has, 0 to 9999, say those.
func reyloCHInstant(digits int) func(time.Time) (time.Time, error) {
	twos, second, inverse := 9-digits, int64(math.Pow10(digits)), uint64(1)
	odd := uint64(math.Pow(5, float64(twos)))
	for range 6 {
		inverse *= 2 - odd*inverse
	}
	first, last := time.Date(0, 1, 1, 0, 0, 0, 0, time.UTC).Unix(), time.Date(9999, 12, 31, 23, 59, 59, 0, time.UTC).Unix()
	return func(raw time.Time) (v time.Time, err error) {
		low := int64(uint64(raw.UnixNano())>>twos*inverse<<twos) >> twos
		ticks := []int64{low}
		switch {
		case twos == 1:
			ticks = append(ticks, low^math.MinInt64)
		case twos > 1:
			ticks = append(ticks, low-1<<(64-twos), low+1<<(64-twos))
		}
		found := 0
		for _, n := range ticks {
			seconds, rest := n/second, n%second
			if rest < 0 {
				seconds, rest = seconds-1, rest+second
			}
			if seconds >= first && seconds <= last {
				v = time.Unix(seconds, rest*int64(math.Pow10(twos))).UTC()
				found++
			}
		}
		if found != 1 {
			return time.Time{}, errors.New("clickhouse-go can't tell this time from another: select it as text, as toString(x)")
		}
		return v, nil
	}
}
`},
	"reyloCHAddr": {imports: []string{"net", "net/netip"}, src: `// reyloCHAddr reads an IPv4, or an IPv6, which may hold an IPv4 address and stays one of 16 bytes.
func reyloCHAddr(four bool) func(net.IP) (netip.Addr, error) {
	return func(raw net.IP) (netip.Addr, error) {
		addr, _ := netip.AddrFromSlice(raw.To16())
		if four {
			addr = addr.Unmap()
		}
		return addr, nil
	}
}
`},
	"reyloCHLabelOf": {src: `// reyloCHLabelOf reads an enum's label.
func reyloCHLabelOf[T ~string](raw string) (T, error) { return T(raw), nil }
`},
	"reyloCHDecimalString": {imports: []string{"github.com/shopspring/decimal"}, src: `// reyloCHDecimalString is a decimal's exact text.
func reyloCHDecimalString(raw decimal.Decimal) (string, error) { return raw.String(), nil }
`},
}
