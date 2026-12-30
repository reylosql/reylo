// Package checks holds what a generated package's reylo.go checks a value with before it is sent, each file
// written into it where a statement needs it.
package checks

import (
	"encoding/json"
	"fmt"
	"maps"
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
}

// reyloSchemaOf reads a schema once, the first time its statement runs.
func reyloSchemaOf(text string, patterns map[string]string, formats map[string]func(string) bool) func() *reyloSchema {
	return sync.OnceValue(func() *reyloSchema {
		s := &reyloSchema{patterns: map[string]*regexp.Regexp{}, formats: formats}
		s.root, _ = reyloTreeOf(text)
		for written, read := range patterns {
			s.patterns[written] = regexp.MustCompile(read)
		}
		return s
	})
}

// checked is a document's text with the defaults its schema gives the keys it leaves out, or why the schema
// doesn't take it.
func (s *reyloSchema) checked(text string) (string, error) {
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
	var b strings.Builder
	reyloWriteTree(&b, tree)
	return b.String(), nil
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
// and fills nothing.
func (s *reyloSchema) fill(schema, v any, filled *bool) any {
	of, ok := schema.(*reyloKeys)
	if !ok {
		return v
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
		if _, err := s.check(when, v, "", false); err != nil {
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

// check is why a schema doesn't take a value, with its place in the document, or nil and the keys of the value the
// schema evaluated, gathered where an unevaluatedProperties around it reads them.
func (s *reyloSchema) check(schema, v any, path string, gather bool) (map[string]bool, error) {
	fail := func(format string, args ...any) (map[string]bool, error) {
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
			names := make([]string, len(list))
			for i, t := range list {
				names[i] = t.(string)
			}
			return fail("must be %s, and is %s", strings.Join(names, " or "), reyloKindOf(v))
		}
	}
	if values, ok := of.at["enum"].([]any); ok && !slices.ContainsFunc(values, func(e any) bool { return reyloSame(e, v) }) {
		texts := make([]string, len(values))
		for i, e := range values {
			texts[i] = reyloCanonical(e)
		}
		return fail("must be %s", strings.Join(texts, " or "))
	}
	if value, ok := of.at["const"]; ok && !reyloSame(value, v) {
		return fail("must be %s", reyloCanonical(value))
	}
	number := func(key string) *big.Rat { n, _ := of.at[key].(json.Number); return reyloRat(n) }
	count := func(key string) (int, bool) {
		r := number(key)
		if r == nil || !r.IsInt() || !r.Num().IsInt64() {
			return 0, false
		}
		return int(r.Num().Int64()), true
	}
	evaluated := map[string]bool{}
	gather = gather || of.at["unevaluatedProperties"] == false
	add := func(more map[string]bool) {
		if gather {
			maps.Copy(evaluated, more)
		}
	}
	switch value := v.(type) {
	case json.Number:
		n := reyloRat(value)
		if n == nil {
			return fail("has too many digits to check")
		}
		if by := number("multipleOf"); by != nil && (by.Sign() == 0 || !new(big.Rat).Quo(n, by).IsInt()) {
			return fail("must be a multiple of %s", of.at["multipleOf"])
		}
		if most := number("maximum"); most != nil && n.Cmp(most) > 0 {
			return fail("must be at most %s", of.at["maximum"])
		}
		if most := number("exclusiveMaximum"); most != nil && n.Cmp(most) >= 0 {
			return fail("must be less than %s", of.at["exclusiveMaximum"])
		}
		if least := number("minimum"); least != nil && n.Cmp(least) < 0 {
			return fail("must be at least %s", of.at["minimum"])
		}
		if least := number("exclusiveMinimum"); least != nil && n.Cmp(least) <= 0 {
			return fail("must be more than %s", of.at["exclusiveMinimum"])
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
			if _, err := s.check(sub, item, path+"/"+strconv.Itoa(i), false); err != nil {
				return nil, err
			}
		}
		if sub, ok := of.at["contains"]; ok {
			matched := 0
			for _, item := range value {
				if _, err := s.check(sub, item, "", false); err == nil {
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
			at := path + "/" + strings.NewReplacer("~", "~0", "/", "~1").Replace(name)
			for _, sub := range s.schemasOf(of, name) {
				if _, err := s.check(sub, value.at[name], at, false); err != nil {
					if sub == false {
						return nil, fmt.Errorf("%s is a key the schema doesn't allow", at)
					}
					return nil, err
				}
				add(map[string]bool{name: true})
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
		matched := 0
		var why error
		for _, sub := range subs {
			more, err := s.check(sub, v, path, gather)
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
		if _, err := s.check(sub, v, path, false); err == nil {
			return fail("must be none its not schema takes")
		}
	}
	if when, ok := of.at["if"]; ok {
		more, err := s.check(when, v, path, gather)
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
				return nil, fmt.Errorf("%s/%s is a key the schema doesn't allow", path, strings.NewReplacer("~", "~0", "/", "~1").Replace(name))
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
			n := reyloRat(v)
			return n != nil && n.IsInt()
		}
		return typ == "number"
	}
	return false
}

// reyloRat is a number's exact value, or nil for none, and for one whose exponent would take the memory of a
// million digits.
func reyloRat(n json.Number) *big.Rat {
	if n == "" {
		return nil
	}
	if at := strings.IndexAny(string(n), "eE"); at >= 0 {
		if exponent, err := strconv.Atoi(string(n[at+1:])); err != nil || exponent > 9999 || exponent < -9999 {
			return nil
		}
	}
	r, _ := new(big.Rat).SetString(string(n))
	return r
}

// reyloSame says whether two values are equal as JSON's are: 1 and 1.0, and objects whatever their keys' order.
func reyloSame(a, b any) bool { return reyloCanonical(a) == reyloCanonical(b) }

func reyloCanonical(v any) string {
	switch v := v.(type) {
	case json.Number:
		if n := reyloRat(v); n != nil {
			return n.RatString()
		}
		return string(v)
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
