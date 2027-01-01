package gen

func init() {
	for name, h := range clickhouseHelpers {
		if _, ok := helpers[name]; ok {
			panic("two helpers are called " + name)
		}
		helpers[name] = h
	}
}

// clickhouseHelpers are the readers of packages on clickhouse-go, each from what clickhouse-go fills to a program's type.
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
	"reyloCHDay": {imports: []string{"fmt", "time"}, src: `// reyloCHDay is a date at midnight in UTC. clickhouse-go gives it at midnight in the server's zone, or where the clocks
// there pass over midnight, at another hour of that day or of the one before.
func reyloCHDay(raw time.Time) (day time.Time, err error) {
	if raw.Location() == time.UTC {
		return raw, nil
	}
	found := 0
	for _, days := range []int{0, -1, 1} {
		year, month, d := raw.Date()
		if at := time.Date(year, month, d+days, 0, 0, 0, 0, time.UTC); time.Date(year, month, d+days, 0, 0, 0, 0, raw.Location()).Equal(raw) {
			day = at
			found++
		}
	}
	if found != 1 {
		return time.Time{}, fmt.Errorf("clickhouse-go can't tell this date from the one beside it in the zone %s, whose clocks passed over a day: select it as text, as toString(x)", raw.Location())
	}
	return day, nil
}
`},
	"reyloCHCivilDay": {imports: []string{"time", civilPath}, needs: []string{"reyloCHDay"}, src: `func reyloCHCivilDay(raw time.Time) (civil.Date, error) {
	day, err := reyloCHDay(raw)
	return civil.DateOf(day), err
}
`},
	"reyloCHInstant": {imports: []string{"errors", "math", "time"}, src: `// reyloCHInverses are the inverses modulo 2^64 of 5^9, 5^8 and so on to 5^0.
var reyloCHInverses = [...]uint64{10252389860571520109, 14368461155438497313, 16502073556063831717, 8723391485480952121, 6723469279985657373, 15170602326218735249, 2066035336255469781, 10330176681277348905, 14757395258967641293, 1}

// reyloCHInstant reads a DateTime64 of digits after its seconds, in UTC. clickhouse-go counts its nanoseconds in 64 bits,
// which wrap for a time before 1677 or after 2262 (https://github.com/ClickHouse/ch-go/issues/1322). The count was
// multiplied by a power of 10, so dividing by its powers of 5 modulo 2^64 gives back all but the count's highest
// bits, and the years ClickHouse has, 0 to 9999, say those.
func reyloCHInstant(digits int) func(time.Time) (time.Time, error) {
	const first, last = -62167219200, 253402300799
	twos, tick := 9-digits, int64(1)
	for range twos {
		tick *= 10
	}
	return func(raw time.Time) (v time.Time, err error) {
		low := int64(uint64(raw.UnixNano())>>twos*reyloCHInverses[digits]<<twos) >> twos
		ticks := [3]int64{low, low, low}
		switch {
		case twos == 1:
			ticks[1] = low ^ math.MinInt64
		case twos > 1:
			ticks[1], ticks[2] = low-1<<(64-twos), low+1<<(64-twos)
		}
		found := 0
		for i, n := range ticks {
			seconds, rest := n/(1e9/tick), n%(1e9/tick)
			if rest < 0 {
				seconds, rest = seconds-1, rest+1e9/tick
			}
			if seconds >= first && seconds <= last && (i == 0 || n != low) {
				v = time.Unix(seconds, rest*tick).UTC()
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
	"reyloCHBigOf": {imports: []string{"math/big"}, src: `// reyloCHBigOf is a wide integer inside another value.
func reyloCHBigOf(raw big.Int) (*big.Int, error) { return &raw, nil }
`},
	"reyloCHVariantOf": {imports: []string{"fmt", "github.com/ClickHouse/clickhouse-go/v2/lib/chcol", "strings"}, needs: []string{"reyloCHShape"}, src: `// reyloCHVariantOf reads a Variant's value by the type it is of, nil for a null.
func reyloCHVariantOf[T any](kinds map[string]func(*T, any) error) func(chcol.Variant) (*T, error) {
	return func(raw chcol.Variant) (*T, error) {
		if raw.Nil() {
			return nil, nil
		}
		read, ok := kinds[reyloCHShape(raw.Type())]
		if !ok {
			return nil, fmt.Errorf("it is %s, which it couldn't be when this code was generated: generate it again", strings.TrimSpace(raw.Type()))
		}
		v := new(T)
		return v, read(v, raw.Any())
	}
}

// reyloCHInto reads a value into the field of a struct that at finds.
func reyloCHInto[T, V any](at func(*T) **V, read func(any) (V, error)) func(*T, any) error {
	return func(to *T, raw any) error {
		v, err := read(raw)
		*at(to) = &v
		return err
	}
}
`},
	"reyloCHPoint": {imports: []string{"github.com/paulmach/orb"}, needs: []string{"reyloCHFloat"}, src: `func reyloCHPoint(v orb.Point, _ bool) (string, error) {
	x, _ := reyloCHFloat(v[0], false)
	y, _ := reyloCHFloat(v[1], false)
	return "(" + x + "," + y + ")", nil
}
`},
	"reyloCHSpan": {needs: []string{"reyloCHList"}, src: `// reyloCHSpan writes a geometry that is a list of others.
func reyloCHSpan[S ~[]T, T any](write func(T, bool) (string, error)) func(S, bool) (string, error) {
	return func(v S, top bool) (string, error) { return reyloCHList(write)(v, top) }
}
`},
	"reyloCHUUIDOf": {imports: []string{"guuid " + googleUUID}, src: `// reyloCHUUIDRaw is the UUID clickhouse-go fills.
type reyloCHUUIDRaw = guuid.UUID

func reyloCHUUIDOf[T ~[16]byte](raw reyloCHUUIDRaw) (T, error) { return T(raw), nil }
`},
	"reyloCHParam": {src: `// reyloCHParam is a parameter's text, as write gives it.
func reyloCHParam[T any](name string, v T, write func(T, bool) (string, error)) reyloCHText {
	text, err := write(v, true)
	return reyloCHText{name, text, err}
}
`},
	"reyloCHField": {src: `// reyloCHField is the text of one of a tuple's values.
func reyloCHField[T any](name string, v T, write func(T, bool) (string, error)) reyloCHText {
	text, err := write(v, false)
	return reyloCHText{name, text, err}
}
`},
	"reyloCHTuple": {imports: []string{"fmt", "strings"}, src: `// reyloCHTuple writes a tuple.
func reyloCHTuple(fields ...reyloCHText) (string, error) {
	texts := make([]string, len(fields))
	for i, f := range fields {
		if f.err != nil {
			return "", fmt.Errorf("%s: %w", f.name, f.err)
		}
		texts[i] = f.text
	}
	return "(" + strings.Join(texts, ",") + ")", nil
}
`},
	"reyloCHNull": {src: `// reyloCHNull is a null: a parameter's, or one inside another value.
func reyloCHNull(top bool) string {
	if top {
		return "\\N"
	}
	return "NULL"
}
`},
	"reyloCHOrNull": {needs: []string{"reyloCHNull"}, src: `// reyloCHOrNull writes a value that may be null.
func reyloCHOrNull[T any](write func(T, bool) (string, error)) func(*T, bool) (string, error) {
	return func(v *T, top bool) (string, error) {
		if v == nil {
			return reyloCHNull(top), nil
		}
		return write(*v, top)
	}
}
`},
	"reyloCHBool": {imports: []string{"strconv"}, src: `func reyloCHBool(v bool, _ bool) (string, error) { return strconv.FormatBool(v), nil }
`},
	"reyloCHInt": {imports: []string{"fmt"}, src: `func reyloCHInt[T int8 | int16 | int32 | int64 | uint8 | uint16 | uint32 | uint64](v T, _ bool) (string, error) {
	return fmt.Sprint(v), nil
}
`},
	"reyloCHBig": {imports: []string{"errors", "fmt", "math/big"}, needs: []string{"reyloCHNull"}, src: `// reyloCHBig writes an integer of more than 64 bits, or is an error for one its type doesn't hold, which ClickHouse
// would wrap.
func reyloCHBig(bits uint, unsigned, nullable bool) func(*big.Int, bool) (string, error) {
	return func(v *big.Int, top bool) (string, error) {
		switch {
		case v == nil && nullable:
			return reyloCHNull(top), nil
		case v == nil:
			return "", errors.New("it is null, and the statement takes no null for it")
		}
		first, end := new(big.Int), new(big.Int).Lsh(big.NewInt(1), bits)
		if !unsigned {
			end.Rsh(end, 1)
			first.Neg(end)
		}
		if v.Cmp(first) < 0 || v.Cmp(end) >= 0 {
			return "", fmt.Errorf("%s is past its type's integers, of %d bits", v, bits)
		}
		return v.String(), nil
	}
}
`},
	"reyloCHFloat": {imports: []string{"strconv", "strings"}, src: `func reyloCHFloat[T float32 | float64](v T, _ bool) (string, error) {
	bits := 64
	if _, ok := any(v).(float32); ok {
		bits = 32
	}
	return strings.ToLower(strings.TrimPrefix(strconv.FormatFloat(float64(v), 'g', -1, bits), "+")), nil
}
`},
	"reyloCHBFloat16": {imports: []string{"fmt", "math"}, needs: []string{"reyloCHFloat"}, src: `// reyloCHBFloat16 writes a BFloat16, the first 16 bits of a float32's 32, or is an error for a float32 with more, which
// ClickHouse would cut.
func reyloCHBFloat16(v float32, top bool) (string, error) {
	if v == v && math.Float32bits(v)&0xffff != 0 {
		return "", fmt.Errorf("%v is no BFloat16, which would cut it: declare the parameter Float32, and cast it in the statement", v)
	}
	return reyloCHFloat(v, top)
}
`},
	"reyloCHDecimalExact": {imports: []string{"github.com/shopspring/decimal"}, needs: []string{"reyloExact"}, src: `// reyloCHDecimalExact is a decimal as a float64 that is that number.
func reyloCHDecimalExact(raw decimal.Decimal) (float64, error) { return reyloExact(raw.String()) }
`},
	"reyloCHExact": {imports: []string{"fmt", "math"}, needs: []string{"reyloShortest", "reyloKeeps"}, src: `// reyloCHExact writes a float64 as the decimal it is, or is an error for one that ClickHouse would cut to its type.
func reyloCHExact(whole, scale int) func(float64, bool) (string, error) {
	return func(v float64, _ bool) (string, error) {
		if math.IsNaN(v) || math.IsInf(v, 0) {
			return "", fmt.Errorf("a decimal can't hold %v", v)
		}
		return reyloShortest(v), reyloKeeps(reyloShortest(v), whole, scale)
	}
}
`},
	"reyloCHDayText": {imports: []string{"time"}, needs: []string{"reyloCHDay"}, src: `func reyloCHDayText(raw time.Time) (string, error) {
	day, err := reyloCHDay(raw)
	return day.Format(time.DateOnly), err
}
`},
	"reyloCHDateText": {imports: []string{"fmt", "time"}, needs: []string{"reyloCHDate"}, src: `func reyloCHDateText(first, last string) func(string, bool) (string, error) {
	return func(v string, top bool) (string, error) {
		day, err := time.Parse(time.DateOnly, v)
		if err != nil {
			return "", fmt.Errorf("%q is no date's text, as 2026-12-29 is", v)
		}
		return reyloCHDate(first, last)(day, top)
	}
}
`},
	"reyloCHInstantText": {imports: []string{"time"}, needs: []string{"reyloCHInstant"}, src: `// reyloCHInstantText is a time's text, in UTC.
func reyloCHInstantText(digits int) func(time.Time) (string, error) {
	return func(raw time.Time) (string, error) {
		at, err := reyloCHInstant(digits)(raw)
		return at.UTC().Format("2006-01-02T15:04:05.999999999Z"), err
	}
}
`},
	"reyloCHTimeText": {imports: []string{"fmt", "strings", "time"}, src: `// reyloCHTimeText writes a time's text through write. One without an offset is an error, since the zone it is in is a guess.
func reyloCHTimeText(write func(time.Time, bool) (string, error)) func(string, bool) (string, error) {
	return func(v string, top bool) (string, error) {
		text := strings.Replace(v, " ", "T", 1)
		for _, clock := range []string{"2006-01-02T15:04:05", "2006-01-02T15:04"} {
			for _, zone := range []string{"Z07:00", "Z0700", "Z07"} {
				if at, err := time.Parse(clock+zone, text); err == nil {
					return write(at, top)
				}
			}
		}
		return "", fmt.Errorf("%q is no instant's text, as 2026-12-29T10:11:12.5Z is", v)
	}
}
`},
	"reyloCHNumber": {imports: []string{"fmt", "github.com/shopspring/decimal"}, needs: []string{"reyloKeeps"}, src: `// reyloCHNumber writes a decimal's text, or is an error for one that ClickHouse would cut to its type, or that is none.
func reyloCHNumber(whole, scale int) func(string, bool) (string, error) {
	return func(v string, _ bool) (string, error) {
		number, err := decimal.NewFromString(v)
		if err != nil {
			return "", fmt.Errorf("%q is no number", v)
		}
		// One text for each number, by which a map's keys are told apart.
		return number.String(), reyloKeeps(v, whole, scale)
	}
}
`},
	"reyloCHDecimal": {imports: []string{"github.com/shopspring/decimal"}, needs: []string{"reyloKeeps"}, src: `// reyloCHDecimal writes a decimal, or is an error for one that ClickHouse would cut to its type.
func reyloCHDecimal(whole, scale int) func(decimal.Decimal, bool) (string, error) {
	return func(v decimal.Decimal, _ bool) (string, error) { return v.String(), reyloKeeps(v.String(), whole, scale) }
}
`},
	"reyloCHQuoted": {src: `// reyloCHQuoted is text that needs no escape, in quotes inside another value.
func reyloCHQuoted(text string, top bool) string {
	if top {
		return text
	}
	return "'" + text + "'"
}
`},
	"reyloCHUUID": {imports: []string{"fmt"}, needs: []string{"reyloCHQuoted"}, src: `func reyloCHUUID[T fmt.Stringer](v T, top bool) (string, error) { return reyloCHQuoted(v.String(), top), nil }
`},
	"reyloCHIP": {imports: []string{"errors", "fmt", "net/netip"}, needs: []string{"reyloCHQuoted"}, src: `func reyloCHIP(four bool) func(netip.Addr, bool) (string, error) {
	return func(v netip.Addr, top bool) (string, error) {
		switch {
		case !v.IsValid():
			return "", errors.New("it is null, and the statement takes no null for it")
		case v.Is4() != four:
			return "", fmt.Errorf("%s is no address of its type", v)
		case v.Zone() != "":
			return "", fmt.Errorf("%s has a zone, which its type doesn't keep", v)
		}
		return reyloCHQuoted(v.String(), top), nil
	}
}
`},
	"reyloCHString": {imports: []string{"strings"}, src: `var reyloCHEscapes = strings.NewReplacer("\\", "\\\\", "\t", "\\t", "\n", "\\n", "\r", "\\r", "\x00", "\\0", "\b", "\\b", "\f", "\\f")

// reyloCHString writes a string, of any bytes.
func reyloCHString(v string, top bool) (string, error) {
	if v = reyloCHEscapes.Replace(v); top {
		return v, nil
	}
	return "'" + strings.ReplaceAll(v, "'", "\\'") + "'", nil
}
`},
	"reyloCHFixed": {needs: []string{"reyloCHString", "reyloHolds"}, src: `// reyloCHFixed writes a FixedString of n bytes. ClickHouse adds zero bytes to a shorter one, which is then another.
func reyloCHFixed(n int) func(string, bool) (string, error) {
	return func(v string, top bool) (string, error) {
		if err := reyloHolds(n, true, "bytes", v); err != nil {
			return "", err
		}
		return reyloCHString(v, top)
	}
}
`},
	"reyloCHLabel": {imports: []string{"fmt", "slices"}, needs: []string{"reyloCHString"}, src: `// reyloCHLabel writes an enum's label, or is an error for one it doesn't have.
func reyloCHLabel[T ~string](labels ...string) func(T, bool) (string, error) {
	return func(v T, top bool) (string, error) {
		if !slices.Contains(labels, string(v)) {
			return "", fmt.Errorf("%q is none of its labels", string(v))
		}
		return reyloCHString(string(v), top)
	}
}
`},
	"reyloCHDate": {imports: []string{"fmt", "time"}, needs: []string{"reyloCHQuoted"}, src: `// reyloCHDate writes a date, the value's own wall clock's, or is an error for one its type doesn't hold, which
// ClickHouse would read as another.
func reyloCHDate(first, last string) func(time.Time, bool) (string, error) {
	return func(v time.Time, top bool) (string, error) {
		text := v.Format(time.DateOnly)
		if v.Year() < 0 || v.Year() > 9999 || text < first || text > last {
			return "", fmt.Errorf("%s is not from %s to %s, as its type's dates are", text, first, last)
		}
		return reyloCHQuoted(text, top), nil
	}
}
`},
	"reyloCHCivilDate": {imports: []string{"cloud.google.com/go/civil", "fmt", "time"}, needs: []string{"reyloCHDate"}, src: `func reyloCHCivilDate(first, last string) func(civil.Date, bool) (string, error) {
	return func(v civil.Date, top bool) (string, error) {
		if !v.IsValid() {
			return "", fmt.Errorf("%v is no civil.Date", v)
		}
		return reyloCHDate(first, last)(v.In(time.UTC), top)
	}
}
`},
	"reyloCHTime": {imports: []string{"errors", "fmt", "math", "time"}, needs: []string{"reyloCHQuoted"}, src: `// reyloCHTime writes a time as its seconds since 1970, which no time zone changes, cut to digits of a second and never
// rounded up, or is an error for one its type doesn't hold, which ClickHouse would read as another.
func reyloCHTime(digits int, first, last string, utc bool) func(time.Time, bool) (string, error) {
	from, _ := time.Parse(time.RFC3339Nano, first)
	to, _ := time.Parse(time.RFC3339Nano, last)
	return func(v time.Time, top bool) (string, error) {
		tick := int64(math.Pow10(9 - digits))
		seconds, ticks := v.Unix(), int64(v.Nanosecond())/tick
		if cut := time.Unix(seconds, ticks*tick); cut.Before(from) || cut.After(to) {
			return "", fmt.Errorf("%s is not from %s to %s, as its type's times are", v.UTC().Format(time.RFC3339Nano), first, last)
		}
		if seconds == -1 && ticks > 0 {
			// ClickHouse reads -0.5 as half a second after 1970, and a date and time in the type's own zone.
			if !utc {
				return "", errors.New("it is in the second before 1970, which ClickHouse reads right only for a type that names UTC, as DateTime64(3, 'UTC') does")
			}
			return reyloCHQuoted(fmt.Sprintf("1969-12-31 23:59:59.%0*d", digits, ticks), top), nil
		}
		sign := ""
		if seconds < 0 {
			sign = "-"
			if ticks > 0 {
				seconds, ticks = seconds+1, 1e9/tick-ticks
			}
			seconds = -seconds
		}
		// Ten digits, since ClickHouse may read fewer as a date.
		text := fmt.Sprintf("%s%010d", sign, seconds)
		if digits > 0 {
			text += fmt.Sprintf(".%0*d", digits, ticks)
		}
		return text, nil
	}
}
`},
	"reyloCHList": {imports: []string{"fmt", "strings"}, src: `// reyloCHList writes an array, an empty one for a nil slice.
func reyloCHList[T any](write func(T, bool) (string, error)) func([]T, bool) (string, error) {
	return func(list []T, _ bool) (string, error) {
		texts := make([]string, len(list))
		for i, v := range list {
			text, err := write(v, false)
			if err != nil {
				return "", fmt.Errorf("element %d: %w", i+1, err)
			}
			texts[i] = text
		}
		return "[" + strings.Join(texts, ",") + "]", nil
	}
}
`},
	"reyloCHMap": {imports: []string{"fmt", "slices", "strings"}, src: `// reyloCHMap writes a Map, its entries in the order of their keys' text.
func reyloCHMap[K comparable, V any](key func(K, bool) (string, error), value func(V, bool) (string, error)) func(map[K]V, bool) (string, error) {
	return func(m map[K]V, _ bool) (string, error) {
		texts, keys := make([]string, 0, len(m)), make(map[string]bool, len(m))
		for k, v := range m {
			name, err := key(k, false)
			if err != nil {
				return "", fmt.Errorf("the key %v: %w", k, err)
			}
			if keys[name] {
				return "", fmt.Errorf("the key %v is %s to ClickHouse, which another is too", k, name)
			}
			keys[name] = true
			text, err := value(v, false)
			if err != nil {
				return "", fmt.Errorf("the key %v: %w", k, err)
			}
			texts = append(texts, name+":"+text)
		}
		slices.Sort(texts)
		return "{" + strings.Join(texts, ",") + "}", nil
	}
}
`},
	"reyloCHRows": {imports: []string{"context", "errors", "fmt", "github.com/ClickHouse/clickhouse-go/v2/lib/driver", "reflect", "slices", "strings"}, needs: []string{"reyloCHShape"}, src: `// reyloCHColumn is a column's name and the shape of its type.
type reyloCHColumn struct{ name, shape string }

// reyloCHRows are rows whose Scan fills columns by their names, wherever a select * has them, and which end before those
// that aren't the statement's: with the setting extremes on, clickhouse-go gives the least and the greatest value of each
// column as two rows more over its native protocol (https://github.com/ClickHouse/clickhouse-go/issues/2429).
//
// Closed before their end, they cancel the statement, since the driver would read the rest of its rows first.
type reyloCHRows struct {
	driver.Rows
	cancel  context.CancelFunc
	ended   bool
	places  []int         // the place of each column read, or nil where each is in its own
	block   reflect.Value // the driver's own field, which alone says what a row came in
	checked uintptr
	err     error
}

func (r *reyloCHRows) Next() bool {
	if r.err != nil || r.ended {
		return false
	}
	if r.ended = !r.Rows.Next(); r.ended {
		return false
	}
	if r.block.Kind() == reflect.Pointer && r.block.Pointer() != r.checked {
		r.checked = r.block.Pointer()
		const extremes = 8
		if packet := r.block.Elem().FieldByName("Packet"); packet.CanUint() && packet.Uint() == extremes {
			r.err = errors.New("the setting extremes is on, whose rows clickhouse-go gives as the statement's own: turn it off for this query")
			return false
		}
	}
	return true
}

func (r *reyloCHRows) Err() error {
	if r.err != nil {
		return r.err
	}
	return r.Rows.Err()
}

func (r *reyloCHRows) Close() error {
	defer r.cancel()
	if !r.ended {
		r.cancel()
		r.Rows.Close()
		return nil
	}
	return r.Rows.Close()
}

func (r *reyloCHRows) Scan(dest ...any) error {
	if r.places == nil {
		return r.Rows.Scan(dest...)
	}
	types := r.ColumnTypes()
	all := make([]any, len(types))
	for i, t := range types {
		all[i] = reflect.New(t.ScanType()).Interface()
	}
	for i, at := range r.places {
		all[at] = dest[i]
	}
	return r.Rows.Scan(all...)
}

// columns holds a result's columns to those this code was generated for. clickhouse-go converts a number inside
// another value to its field's type whatever it holds, and passes over a tuple's field it has no place for.
func (r *reyloCHRows) columns(want []reyloCHColumn) error {
	names, types := r.Columns(), r.ColumnTypes()
	if len(types) == 0 {
		// A result of no rows, over HTTP.
		return nil
	}
	places, inPlace := make([]int, len(want)), len(names) == len(want)
	for i, c := range want {
		at := slices.Index(names, c.name)
		if at < 0 {
			return fmt.Errorf("the statement returned no column %q, which it did when this code was generated: generate it again", c.name)
		}
		if got := reyloCHShape(types[at].DatabaseTypeName()); got != c.shape && "Nullable("+got+")" != c.shape {
			return fmt.Errorf("column %q is %s, not the %s it was when this code was generated: generate it again", c.name, types[at].DatabaseTypeName(), c.shape)
		}
		places[i], inPlace = at, inPlace && at == i
	}
	for i, name := range names {
		// A name that two of a join's tables have is the first's, and the other's is its table's too: orders.id beside id.
		if bare := name[strings.LastIndex(name, ".")+1:]; bare != name && !slices.Contains(places, i) && slices.ContainsFunc(want, func(c reyloCHColumn) bool { return c.name == bare }) {
			return fmt.Errorf("the statement returned a column %q that it didn't when this code was generated, so %q may be another table's now: generate it again", name, bare)
		}
	}
	if !inPlace {
		r.places = places
	}
	if own := reflect.ValueOf(r.Rows); own.Kind() == reflect.Pointer && own.Elem().Kind() == reflect.Struct {
		r.block = own.Elem().FieldByName("block")
	}
	return nil
}
`},
	"reyloCHShape": {imports: []string{"regexp", "slices", "strconv", "strings"}, src: `var reyloCHToken = regexp.MustCompile("\x60(?:[^\x60\\\\]|\\\\.)*\x60|'(?:[^'\\\\]|\\\\.)*'|[A-Za-z_0-9.]+|[(),=-]")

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
`},
}
