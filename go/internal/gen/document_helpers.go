package gen

// The readers of a value in a document that a statement builds, each a func(dst *T, b []byte) error of the JSON
// it is written as, nil for a document that is SQL's NULL.
func init() {
	for name, h := range map[string]helper{
		"reyloNull": {imports: []string{"errors"}, src: `// reyloIsNull says whether b is a null.
func reyloIsNull(b []byte) bool { return len(b) == 0 || string(b) == "null" }

var errReyloNull = errors.New("reylo: null read into a value inferred never to be null")
`},
		"reyloJSON": {imports: []string{"bytes", "encoding/json", "strconv"}, needs: []string{"reyloNull"}, src: `// reyloJSON reads a value in a document as encoding/json does.
func reyloJSON[T any](dst *T, b []byte) error {
	if reyloIsNull(b) {
		return errReyloNull
	}
	// The commonest ones, with no decoder of their own.
	switch dst := any(dst).(type) {
	case *string:
		if b[0] == '"' && bytes.IndexByte(b, '\\') < 0 {
			*dst = string(b[1 : len(b)-1])
			return nil
		}
	case *int64:
		if n, err := strconv.ParseInt(string(b), 10, 64); err == nil {
			*dst = n
			return nil
		}
	}
	return json.Unmarshal(b, dst)
}
`},
		"reyloJSONRaw": {imports: []string{"bytes", "encoding/json"}, src: `// reyloJSONRaw reads a value in a document as its JSON.
func reyloJSONRaw(dst *json.RawMessage, b []byte) error {
	*dst = bytes.Clone(b)
	return nil
}
`},
		"reyloJSONOrNil": {needs: []string{"reyloNull"}, src: `// reyloJSONOrNil reads a value that may be null into a pointer, nil for the null.
func reyloJSONOrNil[T any](read func(*T, []byte) error) func(**T, []byte) error {
	return func(dst **T, b []byte) error {
		if reyloIsNull(b) {
			*dst = nil
			return nil
		}
		v := new(T)
		*dst = v
		return read(v, b)
	}
}
`},
		"reyloJSONOrZero": {needs: []string{"reyloNull"}, src: `// reyloJSONOrZero reads a list that may be null, nil for the null.
func reyloJSONOrZero[T any](read func(*T, []byte) error) func(*T, []byte) error {
	return func(dst *T, b []byte) error {
		if reyloIsNull(b) {
			*dst = *new(T)
			return nil
		}
		return read(dst, b)
	}
}
`},
		"reyloJSONKept": {needs: []string{"JSONOptional", "reyloNull"}, src: `// reyloJSONKept reads a key that may be left out, or null.
func reyloJSONKept[T any](read func(*T, []byte) error) func(*JSONOptional[T], []byte) error {
	return func(dst *JSONOptional[T], b []byte) error {
		if *dst = (JSONOptional[T]{Null: reyloIsNull(b)}); dst.Null {
			return nil
		}
		dst.Value = new(T)
		return read(dst.Value, b)
	}
}
`},
		"reyloJSONEach": {src: `// reyloJSONEach calls each with every member of an object or element of a list, in valid JSON: a member's name as it is
// written there, and its value.
func reyloJSONEach(b []byte, each func(name, value []byte) error) error {
	object, i := b[0] == '{', reyloSpace(b, 1)
	for b[i] != '}' && b[i] != ']' {
		var name []byte
		if object {
			end := reyloSkip(b, i)
			name, i = b[i:end], reyloSpace(b, reyloSpace(b, end)+1)
		}
		end := reyloSkip(b, i)
		if err := each(name, b[i:end]); err != nil {
			return err
		}
		if i = reyloSpace(b, end); b[i] == ',' {
			i = reyloSpace(b, i+1)
		}
	}
	return nil
}

// reyloSpace is the place after the space at i.
func reyloSpace(b []byte, i int) int {
	for b[i] == ' ' || b[i] == '\n' || b[i] == '\r' || b[i] == '\t' {
		i++
	}
	return i
}

// reyloSkip is the place after the value at i.
func reyloSkip(b []byte, i int) int {
	depth := 0
	for ; i < len(b); i++ {
		switch b[i] {
		case '"':
			for i++; b[i] != '"'; i++ {
				if b[i] == '\\' {
					i++
				}
			}
			if depth == 0 {
				return i + 1
			}
		case '{', '[':
			depth++
		case '}', ']':
			if depth == 0 {
				return i
			}
			if depth--; depth == 0 {
				return i + 1
			}
		case ',', ' ', '\n', '\r', '\t', ':':
			if depth == 0 {
				return i
			}
		}
	}
	return i
}
`},
		"reyloJSONList": {imports: []string{"fmt"}, needs: []string{"reyloJSONEach", "reyloNull"}, src: `// reyloJSONList reads a list, each element through read.
func reyloJSONList[T any](read func(*T, []byte) error) func(*[]T, []byte) error {
	return func(dst *[]T, b []byte) error {
		if reyloIsNull(b) {
			return errReyloNull
		}
		if b[0] != '[' {
			return fmt.Errorf("reylo: %.40s is no list", b)
		}
		*dst = []T{}
		return reyloJSONEach(b, func(_, element []byte) error {
			var v T
			if err := read(&v, element); err != nil {
				return fmt.Errorf("element %d: %w", len(*dst)+1, err)
			}
			*dst = append(*dst, v)
			return nil
		})
	}
}
`},
		"reyloJSONMap": {imports: []string{"encoding/json", "fmt"}, needs: []string{"reyloJSONEach", "reyloNull"}, src: `// reyloJSONMap reads an object whose keys the statement doesn't name, each value through read.
func reyloJSONMap[T any](read func(*T, []byte) error) func(*map[string]T, []byte) error {
	return func(dst *map[string]T, b []byte) error {
		if reyloIsNull(b) {
			return errReyloNull
		}
		if b[0] != '{' {
			return fmt.Errorf("reylo: %.40s is no object", b)
		}
		*dst = map[string]T{}
		return reyloJSONEach(b, func(name, value []byte) error {
			var key string
			var v T
			if err := json.Unmarshal(name, &key); err != nil {
				return err
			}
			if err := read(&v, value); err != nil {
				return fmt.Errorf("key %q: %w", key, err)
			}
			(*dst)[key] = v
			return nil
		})
	}
}
`},
		"reyloJSONArray": {imports: []string{"errors", "fmt", pgtypePath}, needs: []string{"reyloJSONEach", "reyloNull"}, src: `// reyloJSONArray reads an array of any dimensions, a list of lists for each past the first.
func reyloJSONArray[T any](read func(*T, []byte) error) func(*pgtype.Array[T], []byte) error {
	return func(dst *pgtype.Array[T], b []byte) error {
		if reyloIsNull(b) {
			return errReyloNull
		}
		*dst = pgtype.Array[T]{Elements: []T{}, Dims: []pgtype.ArrayDimension{}, Valid: true}
		level := [][]byte{b}
		for level[0][0] == '[' {
			var next [][]byte
			for i, list := range level {
				if list[0] != '[' {
					return errors.New("reylo: an array holds a list beside a value")
				}
				if err := reyloJSONEach(list, func(_, element []byte) error {
					next = append(next, element)
					return nil
				}); err != nil {
					return err
				}
				if len(next)%(i+1) != 0 {
					return errors.New("reylo: the lists in an array are of two lengths")
				}
			}
			if len(next) == 0 {
				return nil
			}
			dst.Dims = append(dst.Dims, pgtype.ArrayDimension{Length: int32(len(next) / len(level)), LowerBound: 1})
			level = next
		}
		dst.Elements = make([]T, len(level))
		for i, element := range level {
			if err := read(&dst.Elements[i], element); err != nil {
				return fmt.Errorf("element %d: %w", i+1, err)
			}
		}
		return nil
	}
}
`},
		"reyloJSONArrayOfJSON": {imports: []string{pgtypePath}, needs: []string{"reyloJSONList"}, src: `// reyloJSONArrayOfJSON reads an array of JSON, of one dimension: a list in it is a value.
func reyloJSONArrayOfJSON[T any](read func(*T, []byte) error) func(*pgtype.Array[T], []byte) error {
	list := reyloJSONList(read)
	return func(dst *pgtype.Array[T], b []byte) error {
		var elements []T
		if err := list(&elements, b); err != nil {
			return err
		}
		*dst = pgtype.Array[T]{Elements: elements, Dims: []pgtype.ArrayDimension{}, Valid: true}
		if len(elements) > 0 {
			dst.Dims = append(dst.Dims, pgtype.ArrayDimension{Length: int32(len(elements)), LowerBound: 1})
		}
		return nil
	}
}
`},
		"reyloReadKeys": {imports: []string{"bytes", "encoding/json", "fmt"}, needs: []string{"reyloJSONEach", "reyloNull"}, src: `// reyloJSONKey is a key of an object that a statement builds, and what reads its value into the object's struct.
type reyloJSONKey[T any] struct {
	name     string
	read     func(*T, []byte) error
	optional bool
}

func reyloKeyOf[T, F any](name string, field func(*T) *F, read func(*F, []byte) error, optional bool) reyloJSONKey[T] {
	return reyloJSONKey[T]{name, func(v *T, b []byte) error { return read(field(v), b) }, optional}
}

// reyloReadKeys reads an object that a statement builds. A key it has twice has its last value.
func reyloReadKeys[T any](dst *T, b []byte, keys []reyloJSONKey[T]) error {
	if reyloIsNull(b) {
		return errReyloNull
	}
	if b[0] != '{' {
		return fmt.Errorf("reylo: %.40s is no object", b)
	}
	// The keys read, a bit for each of the first 64: a struct of more looks for them all again.
	next, seen, found := 0, uint64(0), make([]bool, max(0, len(keys)-64))
	if err := reyloJSONEach(b, func(name, value []byte) error {
		name = name[1 : len(name)-1]
		if bytes.IndexByte(name, '\\') >= 0 {
			var s string
			if err := json.Unmarshal(append(append([]byte{'"'}, name...), '"'), &s); err != nil {
				return err
			}
			name = []byte(s)
		}
		// They come in the order they're written, but a jsonb's.
		for range keys {
			i := next % len(keys)
			if next = i + 1; keys[i].name == string(name) {
				if i < 64 {
					seen |= 1 << i
				} else {
					found[i-64] = true
				}
				if err := keys[i].read(dst, value); err != nil {
					return fmt.Errorf("key %q: %w", name, err)
				}
				break
			}
		}
		return nil
	}); err != nil {
		return err
	}
	for i, key := range keys {
		if read := i < 64 && seen&(1<<i) != 0 || i >= 64 && found[i-64]; !read && !key.optional {
			return fmt.Errorf("reylo: the object has no key %q", key.name)
		}
	}
	return nil
}
`},
		"reyloJSONText": {imports: []string{"bytes", "encoding/json"}, needs: []string{"reyloNull"}, src: `// reyloJSONText is the text a value in a document is written as: a string's, or a number's digits.
func reyloJSONText(b []byte) ([]byte, error) {
	switch {
	case reyloIsNull(b):
		return nil, errReyloNull
	case b[0] != '"':
		return b, nil
	case bytes.IndexByte(b, '\\') < 0:
		return b[1 : len(b)-1], nil
	}
	var s string
	err := json.Unmarshal(b, &s)
	return []byte(s), err
}
`},
		"reyloDocumentOf": {imports: []string{"bytes", "encoding/json", "errors", "unicode/utf8"}, src: `// reyloDocumentOf is a document as the readers of its values take it: valid JSON, which each splits with no check of
// its own, or nil for SQL's NULL.
func reyloDocumentOf(b []byte) ([]byte, error) {
	switch {
	case b == nil:
		return nil, nil
	case !utf8.Valid(b):
		return nil, errors.New("reylo: the document isn't UTF-8")
	case !json.Valid(b):
		return nil, errors.New("reylo: the document isn't JSON")
	}
	return bytes.TrimSpace(b), nil
}
`},
		"reyloReadDocument": {imports: []string{pgtypePath}, needs: []string{"reyloDocumentOf"}, src: `// reyloReadDocument reads a document that a statement builds.
func reyloReadDocument[T any](read func(*T, []byte) error) func(int16, []byte, *T) error {
	return func(format int16, src []byte, dst *T) error {
		if format == pgtype.BinaryFormatCode && len(src) > 0 && src[0] == 1 {
			// A jsonb's version, before its text.
			src = src[1:]
		}
		b, err := reyloDocumentOf(src)
		if err != nil {
			return err
		}
		return read(dst, b)
	}
}
`},
		"reyloInJSON": {imports: []string{pgtypePath}, needs: []string{"reyloJSONText"}, src: `// reyloInJSON reads a value in a document as read does its column's text.
func reyloInJSON[T any](read func(int16, []byte, *T) error) func(*T, []byte) error {
	return func(dst *T, b []byte) error {
		text, err := reyloJSONText(b)
		if err != nil {
			return err
		}
		return read(pgtype.TextFormatCode, text, dst)
	}
}
`},
		"reyloSpaced": {imports: []string{"bytes"}, src: `// reyloSpaced reads a date and time that has a T between the two, as JSON has them.
func reyloSpaced[T any](read func(int16, []byte, *T) error) func(int16, []byte, *T) error {
	return func(format int16, src []byte, dst *T) error {
		return read(format, bytes.Replace(src, []byte("T"), []byte(" "), 1), dst)
	}
}
`},
		"reyloReadBytea": {imports: []string{"bytes", "encoding/hex", "fmt"}, src: `// reyloReadBytea reads a bytea's text in either form its session's bytea_output has it: hexadecimal after a \x,
// or each byte that is no printable ASCII as three octal digits.
func reyloReadBytea(_ int16, src []byte, dst *[]byte) error {
	if digits, ok := bytes.CutPrefix(src, []byte("\\x")); ok {
		v, err := hex.DecodeString(string(digits))
		*dst = v
		return err
	}
	v := make([]byte, 0, len(src))
	for i := 0; i < len(src); i++ {
		switch rest := src[i:]; {
		case rest[0] != '\\':
			v = append(v, rest[0])
		case len(rest) > 1 && rest[1] == '\\':
			v = append(v, '\\')
			i++
		case len(rest) > 3 && rest[1] >= '0' && rest[1] <= '3' && rest[2] >= '0' && rest[2] <= '7' && rest[3] >= '0' && rest[3] <= '7':
			v = append(v, (rest[1]-'0')<<6|(rest[2]-'0')<<3|(rest[3]-'0'))
			i += 3
		default:
			return fmt.Errorf("reylo: %q is no bytea's text", src)
		}
	}
	*dst = v
	return nil
}
`},
		"reyloScanDocument": {imports: []string{"database/sql"}, needs: []string{"reyloDocumentOf", "reyloScanFunc", "reyloText"}, src: `// reyloScanDocument fills a field from a document that a statement builds.
func reyloScanDocument[T any](dst *T, read func(*T, []byte) error) sql.Scanner {
	return reyloScanFunc(func(src any) error {
		if src == nil {
			return read(dst, nil)
		}
		s, err := reyloText(src)
		if err != nil {
			return err
		}
		b, err := reyloDocumentOf([]byte(s))
		if err != nil {
			return err
		}
		return read(dst, b)
	})
}
`},
		"reyloJSONTruth": {needs: []string{"reyloJSON"}, src: `// reyloJSONTruth reads a truth value, which a document may have as 1 or 0.
func reyloJSONTruth(dst *bool, b []byte) error {
	if len(b) == 1 && (b[0] == '0' || b[0] == '1') {
		*dst = b[0] == '1'
		return nil
	}
	return reyloJSON(dst, b)
}
`},
		"reyloJSONDigits": {needs: []string{"reyloJSONText"}, src: `// reyloJSONDigits reads a decimal as its digits.
func reyloJSONDigits(dst *string, b []byte) error {
	text, err := reyloJSONText(b)
	*dst = string(text)
	return err
}
`},
		"reyloJSONReal": {imports: []string{"errors", "strconv"}, needs: []string{"reyloNull"}, src: `// reyloJSONReal reads a float, an infinite one from the number past a float64's range that SQLite writes.
func reyloJSONReal[T ~float32 | ~float64](dst *T, b []byte) error {
	if reyloIsNull(b) {
		return errReyloNull
	}
	v, err := strconv.ParseFloat(string(b), 64)
	if errors.Is(err, strconv.ErrRange) {
		err = nil
	}
	*dst = T(v)
	return err
}
`},
		"reyloJSONExact": {needs: []string{"reyloJSONText", "reyloExact"}, src: `// reyloJSONExact reads a decimal in a document as a float64 that is that number.
func reyloJSONExact(dst *float64, b []byte) error {
	text, err := reyloJSONText(b)
	if err == nil {
		*dst, err = reyloExact(string(text))
	}
	return err
}
`},
		"reyloOfText": {imports: []string{"strconv"}, needs: []string{"reyloJSONText"}, src: `// reyloOfText reads a value in a document as parse does what a driver gives for its column.
func reyloOfText[T any](parse func(any) (T, error)) func(*T, []byte) error {
	return func(dst *T, b []byte) error {
		text, err := reyloJSONText(b)
		if err != nil {
			return err
		}
		var src any = string(text)
		if n, err := strconv.ParseInt(string(b), 10, 64); err == nil {
			src = n
		} else if n, err := strconv.ParseFloat(string(b), 64); err == nil {
			src = n
		}
		*dst, err = parse(src)
		return err
	}
}
`},
		"reyloOfBytes": {imports: []string{"bytes", "encoding/base64", "regexp"}, needs: []string{"reyloJSONText"}, src: `// reyloCoded is how MySQL writes bytes in a document, by their type there and in base64: base64:type15:AAE=.
var reyloCoded = regexp.MustCompile("^base64:type[0-9]+:")

// reyloOfBytes reads bytes in a document that MySQL builds as parse does its column's. Text of no such form is an
// argument of another type, which a coalesce picked, whose bytes a column has.
func reyloOfBytes[T any](parse func(any) (T, error)) func(*T, []byte) error {
	return func(dst *T, b []byte) error {
		v, err := reyloJSONText(b)
		if err != nil {
			return err
		}
		// Copied, since the driver writes over a document's memory. base64 of any length may hold line breaks.
		if of := reyloCoded.Find(v); of == nil {
			v = bytes.Clone(v)
		} else if v, err = base64.StdEncoding.DecodeString(string(v[len(of):])); err != nil {
			return err
		}
		*dst, err = parse(v)
		return err
	}
}
`},
		"reyloParseBytes": {imports: []string{"fmt"}, src: `// reyloParseBytes is the bytes a document holds.
func reyloParseBytes(src any) ([]byte, error) {
	b, ok := src.([]byte)
	if !ok {
		return nil, fmt.Errorf("reylo: %T is no bytes", src)
	}
	return b, nil
}
`},
		"reyloParseWrittenClock": {imports: []string{"time"}, needs: []string{"reyloParseClock"}, src: `// reyloParseWrittenClock reads a time of day a document holds as its column's text, with no zeros after its last digit.
func reyloParseWrittenClock(src any) (string, error) {
	s, err := reyloText(src)
	if err != nil {
		return "", err
	}
	t, err := time.Parse("15:04:05.9999999", s)
	if err != nil {
		return "", err
	}
	return reyloParseClock(t)
}
`},
	} {
		if _, taken := helpers[name]; taken {
			panic("two helpers are called " + name)
		}
		helpers[name] = h
	}
}
