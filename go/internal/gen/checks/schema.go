// Package checks holds what a generated package's reylo.go checks a value with before it is sent, each file
// written into it where a statement needs it.
package checks

import (
	"cmp"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"math"
	"math/big"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"unicode/utf8"
)

// reyloSchema is a JSON Schema as a statement's cast writes it. The database enforces none of it, so a value is
// checked as the JSON it is sent as.
type reyloSchema struct {
	root     any
	patterns map[string]*regexp.Regexp // each pattern as Go reads it
	formats  map[string]func(string) bool
	empty    map[*reyloKeys]any // what a nil slice or map is, by the schema of its place
	unread   error              // why the program's Go, whose Unicode may be older than the generator's, reads no pattern
}

// reyloSchemaOf reads a schema once, the first time its statement runs. empty holds the text of what a nil slice or
// map is, by the JSON pointer to the schema of each place that is one of Go's and takes no null.
func reyloSchemaOf(text string, patterns, empty map[string]string, formats map[string]func(string) bool) func() *reyloSchema {
	return sync.OnceValue(func() *reyloSchema {
		s := &reyloSchema{patterns: map[string]*regexp.Regexp{}, empty: map[*reyloKeys]any{}, formats: formats}
		s.root, _ = reyloTreeOf(text)
		for written, read := range patterns {
			var err error
			if s.patterns[written], err = regexp.Compile(read); err != nil {
				s.unread = fmt.Errorf("can't be held to the pattern %s: %w", written, err)
			}
		}
		for place, text := range empty {
			at := s.root
			for _, name := range strings.Split(place, "/")[1:] {
				at = at.(*reyloKeys).at[reyloUnpointer.Replace(name)]
			}
			if of, ok := at.(*reyloKeys); ok {
				s.empty[of], _ = reyloTreeOf(text)
			}
		}
		return s
	})
}

// checked is a document's text with the defaults its schema gives the keys it leaves out, or why the schema
// doesn't take it.
func (s *reyloSchema) checked(text string) (string, error) {
	if s.unread != nil {
		return "", s.unread
	}
	tree, err := reyloTreeOf(text)
	if err != nil {
		return "", err
	}
	filled := false
	tree = s.fill(s.root, tree, &filled)
	if _, err := s.check(s.root, tree, "", false); err != nil {
		return "", err
	}
	if !filled {
		return text, nil
	}
	if reyloHalf(text) {
		return "", errors.New("half of a surrogate pair can't be written again beside a default: give the document its defaults")
	}
	var b strings.Builder
	reyloWriteTree(&b, tree)
	return b.String(), nil
}

// given is the text of the default a schema gives the whole value, and whether it gives one.
func (s *reyloSchema) given() (string, bool) {
	of, _ := s.root.(*reyloKeys)
	if of == nil {
		return "", false
	}
	v, ok := of.at["default"]
	var b strings.Builder
	reyloWriteTree(&b, v)
	return b.String(), ok
}

// reyloHalf says whether JSON's text writes one half of a surrogate pair alone, as \ud800, which is no character.
func reyloHalf(text string) bool {
	unit := func(at int) (uint64, bool) {
		if at+6 > len(text) || text[at] != '\\' || text[at+1] != 'u' {
			return 0, false
		}
		v, err := strconv.ParseUint(text[at+2:at+6], 16, 16)
		return v, err == nil
	}
	for i := 0; i < len(text); i++ {
		if text[i] != '\\' {
			continue
		}
		first, ok := unit(i)
		if !ok {
			i++
			continue
		}
		if i += 5; first < 0xd800 || first > 0xdfff {
			continue
		}
		if second, ok := unit(i + 1); first > 0xdbff || !ok || second < 0xdc00 || second > 0xdfff {
			return true
		}
		i += 6
	}
	return false
}

// reyloKeys is an object inside a document, its keys in the order they are written.
type reyloKeys struct {
	names []string
	at    map[string]any
}

func (o *reyloKeys) put(name string, v any) {
	if _, ok := o.at[name]; !ok {
		o.names = append(o.names, name)
	}
	o.at[name] = v
}

// reyloTreeOf reads a document: nil, a bool, a json.Number, a string, an []any or a *reyloKeys.
func reyloTreeOf(text string) (any, error) {
	switch {
	case strings.TrimSpace(text) == "":
		return nil, errors.New("is empty, where JSON was expected")
	case !utf8.ValidString(text):
		return nil, errors.New("is text that isn't valid UTF-8")
	case !json.Valid([]byte(text)):
		// More than 10,000 levels too, which encoding/json reads none of.
		return nil, errors.New("isn't JSON")
	}
	d := json.NewDecoder(strings.NewReader(text))
	d.UseNumber()
	return reyloReadTree(d)
}

func reyloReadTree(d *json.Decoder) (any, error) {
	t, err := d.Token()
	if err != nil {
		return nil, err
	}
	switch t {
	case json.Delim('{'):
		o := &reyloKeys{at: map[string]any{}}
		for d.More() {
			name, err := d.Token()
			if err != nil {
				return nil, err
			}
			v, err := reyloReadTree(d)
			if err != nil {
				return nil, err
			}
			if _, twice := o.at[name.(string)]; twice {
				// Which of them a database reads differs.
				return nil, fmt.Errorf("has the key %q twice", name)
			}
			o.put(name.(string), v)
		}
		_, err = d.Token()
		return o, err
	case json.Delim('['):
		list := []any{}
		for d.More() {
			v, err := reyloReadTree(d)
			if err != nil {
				return nil, err
			}
			list = append(list, v)
		}
		_, err = d.Token()
		return list, err
	}
	return t, nil
}

func reyloWriteTree(b *strings.Builder, v any) {
	switch v := v.(type) {
	case *reyloKeys:
		b.WriteByte('{')
		for i, name := range v.names {
			if i > 0 {
				b.WriteByte(',')
			}
			reyloWriteTree(b, name)
			b.WriteByte(':')
			reyloWriteTree(b, v.at[name])
		}
		b.WriteByte('}')
	case []any:
		b.WriteByte('[')
		for i, item := range v {
			if i > 0 {
				b.WriteByte(',')
			}
			reyloWriteTree(b, item)
		}
		b.WriteByte(']')
	default:
		text, _ := json.Marshal(v)
		b.Write(text)
	}
}

// fill gives each key the schema names and an object leaves out its default, and each item prefixItems names
// past an array's end. What anyOf, oneOf, not, contains and propertyNames say isn't known until they are checked,
// and fills nothing. A nil slice or map, which encoding/json writes as null, is an empty one.
func (s *reyloSchema) fill(schema, v any, filled *bool) any {
	of, ok := schema.(*reyloKeys)
	if !ok {
		return v
	}
	if empty, ok := s.empty[of]; ok && v == nil {
		v, *filled = empty, true
	}
	switch value := v.(type) {
	case *reyloKeys:
		o := &reyloKeys{names: slices.Clone(value.names), at: maps.Clone(value.at)}
		properties, _ := of.at["properties"].(*reyloKeys)
		if properties != nil {
			for _, name := range properties.names {
				if sub, ok := properties.at[name].(*reyloKeys); ok {
					if given, ok := sub.at["default"]; ok {
						if _, has := o.at[name]; !has {
							o.put(name, given)
							*filled = true
						}
					}
				}
			}
		}
		for _, name := range o.names {
			for _, sub := range s.schemasOf(of, name) {
				o.at[name] = s.fill(sub, o.at[name], filled)
			}
		}
		if dependent, ok := of.at["dependentSchemas"].(*reyloKeys); ok {
			for _, name := range dependent.names {
				if _, has := o.at[name]; has {
					o = s.fill(dependent.at[name], o, filled).(*reyloKeys)
				}
			}
		}
		v = o
	case []any:
		list := slices.Clone(value)
		prefix, _ := of.at["prefixItems"].([]any)
		for i, sub := range prefix {
			if sub, ok := sub.(*reyloKeys); ok && len(list) == i {
				if given, ok := sub.at["default"]; ok {
					list = append(list, given)
					*filled = true
				}
			}
		}
		for i := range list {
			sub := of.at["items"]
			if i < len(prefix) {
				sub = prefix[i]
			}
			list[i] = s.fill(sub, list[i], filled)
		}
		v = list
	}
	all, _ := of.at["allOf"].([]any)
	for _, sub := range all {
		v = s.fill(sub, v, filled)
	}
	if when, ok := of.at["if"]; ok {
		branch := "then"
		if _, err := s.check(when, v, reyloQuiet, false); err != nil {
			branch = "else"
		}
		v = s.fill(of.at[branch], v, filled)
	}
	return v
}

// schemasOf is each schema of an object's schema that a key's value is held to.
func (s *reyloSchema) schemasOf(of *reyloKeys, name string) (schemas []any) {
	if properties, ok := of.at["properties"].(*reyloKeys); ok {
		if sub, ok := properties.at[name]; ok {
			schemas = append(schemas, sub)
		}
	}
	if patterns, ok := of.at["patternProperties"].(*reyloKeys); ok {
		for _, p := range patterns.names {
			if s.patterns[p].MatchString(name) {
				schemas = append(schemas, patterns.at[p])
			}
		}
	}
	if others, ok := of.at["additionalProperties"]; ok && schemas == nil {
		schemas = append(schemas, others)
	}
	return schemas
}

// reyloQuiet is the path of a check whose reason nobody reads, as each of an anyOf's is, and errReyloQuiet its error.
const reyloQuiet = "\x00"

var errReyloQuiet = errors.New("a value the schema doesn't take")

// reyloPointer writes a key as a JSON pointer has it.
var (
	reyloPointer   = strings.NewReplacer("~", "~0", "/", "~1")
	reyloUnpointer = strings.NewReplacer("~0", "~", "~1", "/")
)

// reyloIn is the path of a key or an item at path.
func reyloIn(path, name string) string {
	if path == reyloQuiet {
		return path
	}
	return path + "/" + reyloPointer.Replace(name)
}

// check is why a schema doesn't take a value, with its place in the document, or nil and the keys of the value the
// schema evaluated, gathered where an unevaluatedProperties around it reads them.
func (s *reyloSchema) check(schema, v any, path string, gather bool) (map[string]bool, error) {
	fail := func(format string, args ...any) (map[string]bool, error) {
		if path == reyloQuiet {
			return nil, errReyloQuiet
		}
		if path != "" {
			format = strings.ReplaceAll(path, "%", "%%") + " " + format
		}
		return nil, fmt.Errorf(format, args...)
	}
	of, ok := schema.(*reyloKeys)
	if !ok {
		if schema == false {
			return fail("is no value the schema allows")
		}
		return nil, nil
	}
	if types, ok := of.at["type"]; ok {
		list, ok := types.([]any)
		if !ok {
			list = []any{types}
		}
		if !slices.ContainsFunc(list, func(t any) bool { return reyloIsA(t.(string), v) }) {
			if path == reyloQuiet {
				return nil, errReyloQuiet
			}
			names := make([]string, len(list))
			for i, t := range list {
				names[i] = t.(string)
			}
			return fail("must be %s, and is %s", strings.Join(names, " or "), reyloKindOf(v))
		}
	}
	if values, ok := of.at["enum"].([]any); ok && !slices.ContainsFunc(values, func(e any) bool { return reyloSame(e, v) }) {
		if path == reyloQuiet {
			return nil, errReyloQuiet
		}
		texts := make([]string, len(values))
		for i, e := range values {
			texts[i] = reyloCanonical(e)
		}
		return fail("must be %s", strings.Join(texts, " or "))
	}
	if value, ok := of.at["const"]; ok && !reyloSame(value, v) {
		return fail("must be %s", reyloCanonical(value))
	}
	count := func(key string) (int, bool) {
		n, ok := of.at[key].(json.Number)
		if !ok {
			return 0, false
		}
		most, err := strconv.Atoi(string(n))
		if d := reyloNumberOf(n); err != nil && d.point < 19 {
			most, _ = strconv.Atoi(d.digits + strings.Repeat("0", max(0, d.point-len(d.digits))))
		} else if err != nil {
			most = math.MaxInt
		}
		return most, true
	}
	gather = gather || of.at["unevaluatedProperties"] == false
	var evaluated map[string]bool
	if gather {
		evaluated = map[string]bool{}
	}
	add := func(more map[string]bool) {
		if gather {
			maps.Copy(evaluated, more)
		}
	}
	switch value := v.(type) {
	case json.Number:
		if by, ok := of.at["multipleOf"].(json.Number); ok && !reyloNumberOf(value).multipleOf(reyloNumberOf(by)) {
			return fail("must be a multiple of %s", by)
		}
		if most, ok := of.at["maximum"].(json.Number); ok && reyloCompare(value, most) > 0 {
			return fail("must be at most %s", most)
		}
		if most, ok := of.at["exclusiveMaximum"].(json.Number); ok && reyloCompare(value, most) >= 0 {
			return fail("must be less than %s", most)
		}
		if least, ok := of.at["minimum"].(json.Number); ok && reyloCompare(value, least) < 0 {
			return fail("must be at least %s", least)
		}
		if least, ok := of.at["exclusiveMinimum"].(json.Number); ok && reyloCompare(value, least) <= 0 {
			return fail("must be more than %s", least)
		}
	case string:
		if most, ok := count("maxLength"); ok && utf8.RuneCountInString(value) > most {
			return fail("must be at most %d characters long", most)
		}
		if least, ok := count("minLength"); ok && utf8.RuneCountInString(value) < least {
			return fail("must be at least %d characters long", least)
		}
		if pattern, ok := of.at["pattern"].(string); ok && !s.patterns[pattern].MatchString(value) {
			return fail("must match the pattern %s", pattern)
		}
		if name, ok := of.at["format"].(string); ok {
			if is, ok := s.formats[name]; ok && !is(value) {
				return fail("must be a %s", name)
			}
		}
	case []any:
		if most, ok := count("maxItems"); ok && len(value) > most {
			return fail("must have at most %d items, and has %d", most, len(value))
		}
		if least, ok := count("minItems"); ok && len(value) < least {
			return fail("must have at least %d items, and has %d", least, len(value))
		}
		if of.at["uniqueItems"] == true {
			seen := map[string]int{}
			for i, item := range value {
				text := reyloCanonical(item)
				if first, ok := seen[text]; ok {
					return fail("must have no two equal items, and items %d and %d are", first+1, i+1)
				}
				seen[text] = i
			}
		}
		prefix, _ := of.at["prefixItems"].([]any)
		for i, item := range value {
			sub := of.at["items"]
			if i < len(prefix) {
				sub = prefix[i]
			}
			if _, err := s.check(sub, item, reyloIn(path, strconv.Itoa(i)), false); err != nil {
				return nil, err
			}
		}
		if sub, ok := of.at["contains"]; ok {
			matched := 0
			for _, item := range value {
				if _, err := s.check(sub, item, reyloQuiet, false); err == nil {
					matched++
				}
			}
			least, ok := count("minContains")
			if !ok {
				least = 1
			}
			if matched < least {
				return fail("must contain at least %d items its contains schema takes, and contains %d", least, matched)
			}
			if most, ok := count("maxContains"); ok && matched > most {
				return fail("must contain at most %d items its contains schema takes, and contains %d", most, matched)
			}
		}
	case *reyloKeys:
		if most, ok := count("maxProperties"); ok && len(value.names) > most {
			return fail("must have at most %d keys, and has %d", most, len(value.names))
		}
		if least, ok := count("minProperties"); ok && len(value.names) < least {
			return fail("must have at least %d keys, and has %d", least, len(value.names))
		}
		required, _ := of.at["required"].([]any)
		for _, name := range required {
			if _, has := value.at[name.(string)]; !has {
				return fail("must have the key %q", name)
			}
		}
		if dependent, ok := of.at["dependentRequired"].(*reyloKeys); ok {
			for _, name := range dependent.names {
				if _, has := value.at[name]; !has {
					continue
				}
				for _, need := range dependent.at[name].([]any) {
					if _, has := value.at[need.(string)]; !has {
						return fail("must have the key %q beside %q", need, name)
					}
				}
			}
		}
		for _, name := range value.names {
			at := reyloIn(path, name)
			for _, sub := range s.schemasOf(of, name) {
				if _, err := s.check(sub, value.at[name], at, false); err != nil {
					if sub == false && at != reyloQuiet {
						return nil, fmt.Errorf("%s is a key the schema doesn't allow", at)
					}
					return nil, err
				}
				if gather {
					evaluated[name] = true
				}
			}
			if sub, ok := of.at["propertyNames"]; ok {
				if _, err := s.check(sub, name, "", false); err != nil {
					return nil, fmt.Errorf("%s is a key whose name the schema doesn't allow: it %w", at, err)
				}
			}
		}
		if dependent, ok := of.at["dependentSchemas"].(*reyloKeys); ok {
			for _, name := range dependent.names {
				if _, has := value.at[name]; has {
					more, err := s.check(dependent.at[name], v, path, gather)
					if err != nil {
						return nil, err
					}
					add(more)
				}
			}
		}
	}
	// What a schema inside this one evaluates counts where it takes the value.
	all, _ := of.at["allOf"].([]any)
	for _, sub := range all {
		more, err := s.check(sub, v, path, gather)
		if err != nil {
			return nil, err
		}
		add(more)
	}
	for _, key := range []string{"anyOf", "oneOf"} {
		subs, ok := of.at[key].([]any)
		if !ok {
			continue
		}
		matched, at := 0, path
		if len(subs) > 1 {
			at = reyloQuiet
		}
		var why error
		for _, sub := range subs {
			more, err := s.check(sub, v, at, gather)
			if err != nil {
				why = err
				continue
			}
			matched++
			add(more)
		}
		if matched == 0 && len(subs) == 1 {
			return nil, why
		}
		if matched == 0 {
			return fail("must be one of the %d its %s allows", len(subs), key)
		}
		if matched > 1 && key == "oneOf" {
			return fail("must be only one of those its oneOf allows, and is %d", matched)
		}
	}
	if sub, ok := of.at["not"]; ok {
		if _, err := s.check(sub, v, reyloQuiet, false); err == nil {
			return fail("must be none its not schema takes")
		}
	}
	if when, ok := of.at["if"]; ok {
		more, err := s.check(when, v, reyloQuiet, gather)
		branch := "then"
		if err != nil {
			branch = "else"
		}
		add(more)
		if more, err = s.check(of.at[branch], v, path, gather); err != nil {
			return nil, err
		}
		add(more)
	}
	if value, ok := v.(*reyloKeys); ok && gather {
		for _, name := range value.names {
			if of.at["unevaluatedProperties"] == false && !evaluated[name] {
				if path == reyloQuiet {
					return nil, errReyloQuiet
				}
				return nil, fmt.Errorf("%s is a key the schema doesn't allow", reyloIn(path, name))
			}
			if of.at["unevaluatedProperties"] == true {
				evaluated[name] = true
			}
		}
	}
	return evaluated, nil
}

func reyloIsA(typ string, v any) bool {
	switch v := v.(type) {
	case nil:
		return typ == "null"
	case bool:
		return typ == "boolean"
	case string:
		return typ == "string"
	case []any:
		return typ == "array"
	case *reyloKeys:
		return typ == "object"
	case json.Number:
		if typ == "integer" {
			d := reyloNumberOf(v)
			return len(d.digits) <= d.point
		}
		return typ == "number"
	}
	return false
}

// reyloNumber is a number's exact value: its digits, with no zero before or after them, and how many of them, or
// of zeros after them, come before the point. A number of a huge exponent takes no more room than its text.
type reyloNumber struct {
	negative bool
	digits   string
	point    int
}

func reyloNumberOf(n json.Number) reyloNumber {
	text, negative := strings.CutPrefix(string(n), "-")
	number, exponent := text, 0
	if at := strings.IndexAny(text, "eE"); at >= 0 {
		const past = 1 << 30 // any other number's
		var err error
		if exponent, err = strconv.Atoi(text[at+1:]); err != nil || exponent > past || exponent < -past {
			if exponent = past; text[at+1] == '-' {
				exponent = -past
			}
		}
		number = text[:at]
	}
	whole, fraction, _ := strings.Cut(number, ".")
	digits := whole + fraction
	significant := strings.TrimLeft(digits, "0")
	d := reyloNumber{negative, strings.TrimRight(significant, "0"), len(whole) - (len(digits) - len(significant)) + exponent}
	if d.digits == "" {
		return reyloNumber{}
	}
	return d
}

// reyloCompare is less than, equal to or more than 0, as a is of b.
func reyloCompare(a, b json.Number) int {
	x, y := reyloNumberOf(a), reyloNumberOf(b)
	sign := func(d reyloNumber) int {
		switch {
		case d.digits == "":
			return 0
		case d.negative:
			return -1
		}
		return 1
	}
	if by := cmp.Compare(sign(x), sign(y)); by != 0 || sign(x) == 0 {
		return by
	}
	return sign(x) * cmp.Or(cmp.Compare(x.point, y.point), strings.Compare(x.digits, y.digits))
}

// multipleOf says whether d is by times an integer.
func (d reyloNumber) multipleOf(by reyloNumber) bool {
	if d.digits == "" || by.digits == "" {
		return d.digits == "" && by.digits != ""
	}
	// As integers, of which d is 10^zeros times as many as by. d's has no zero at its end, so it's no multiple of 10.
	zeros := (d.point - len(d.digits)) - (by.point - len(by.digits))
	if zeros < 0 {
		return false
	}
	m, _ := new(big.Int).SetString(by.digits, 10)
	left := new(big.Int).Exp(big.NewInt(10), big.NewInt(int64(zeros)), m)
	n := new(big.Int)
	if len(by.digits) < 19 {
		// A digit at a time, since a number may have millions.
		rest := uint64(0)
		for _, digit := range []byte(d.digits) {
			rest = (rest*10 + uint64(digit-'0')) % m.Uint64()
		}
		n.SetUint64(rest)
	} else {
		n.SetString(d.digits, 10)
	}
	return left.Mul(left, n).Rem(left, m).Sign() == 0
}

// reyloSame says whether two values are equal as JSON's are: 1 and 1.0, and objects whatever their keys' order.
func reyloSame(a, b any) bool {
	switch a := a.(type) {
	case json.Number:
		b, ok := b.(json.Number)
		return ok && (a == b || reyloNumberOf(a) == reyloNumberOf(b))
	case []any:
		b, ok := b.([]any)
		return ok && slices.EqualFunc(a, b, reyloSame)
	case *reyloKeys:
		b, ok := b.(*reyloKeys)
		return ok && maps.EqualFunc(a.at, b.at, reyloSame)
	}
	switch b.(type) {
	case []any, *reyloKeys:
		return false
	}
	return a == b
}

// reyloCanonical is a value's text, the same for two that are equal.
func reyloCanonical(v any) string {
	switch v := v.(type) {
	case json.Number:
		d := reyloNumberOf(v)
		sign := ""
		if d.negative {
			sign = "-"
		}
		switch {
		case d.digits == "":
			return "0"
		case d.point >= len(d.digits) && d.point <= 21:
			return sign + d.digits + strings.Repeat("0", d.point-len(d.digits))
		case d.point > 0 && d.point < len(d.digits):
			return sign + d.digits[:d.point] + "." + d.digits[d.point:]
		case d.point <= 0 && d.point > -6:
			return sign + "0." + strings.Repeat("0", -d.point) + d.digits
		}
		return fmt.Sprintf("%s0.%se%d", sign, d.digits, d.point)
	case []any:
		texts := make([]string, len(v))
		for i, item := range v {
			texts[i] = reyloCanonical(item)
		}
		return "[" + strings.Join(texts, ",") + "]"
	case *reyloKeys:
		texts := make([]string, 0, len(v.names))
		for _, name := range slices.Sorted(slices.Values(v.names)) {
			texts = append(texts, reyloCanonical(name)+":"+reyloCanonical(v.at[name]))
		}
		return "{" + strings.Join(texts, ",") + "}"
	}
	text, _ := json.Marshal(v)
	return string(text)
}

// reyloKindOf is what kind of value v is, as an error says it: the value itself may be private.
func reyloKindOf(v any) string {
	for _, kind := range []string{"null", "boolean", "integer", "number", "string", "array", "object"} {
		if reyloIsA(kind, v) {
			return kind
		}
	}
	return "nothing"
}
