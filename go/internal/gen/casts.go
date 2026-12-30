package gen

import (
	"bytes"
	"cmp"
	"embed"
	"encoding/json"
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"maps"
	"math/big"
	"path"
	"slices"
	"strconv"
	"strings"

	"github.com/reylosql/reylo/go/internal/pattern"
)

// checkFiles are the Go files a package's reylo.go takes what checks a JSON parameter from, each a helper named
// after its file.
//
//go:embed checks/schema.go checks/dates.go checks/addresses.go checks/uuid.go checks/email.go checks/uri.go checks/hostname.go
var checkFiles embed.FS

// formatChecks are the formats a JSON Schema's text is held to, as TypeScript's run time holds it
// (src/json-formats.ts): the function that checks each and its file. Any other format checks nothing.
var formatChecks = map[string][2]string{
	"date": {"reyloIsDate", "dates"}, "time": {"reyloIsTime", "dates"}, "date-time": {"reyloIsDateTime", "dates"}, "ipv4": {"reyloIsIPv4", "addresses"}, "ipv6": {"reyloIsIPv6", "addresses"},
	"uuid": {"reyloIsUUID", "uuid"}, "email": {"reyloIsEmail", "email"}, "uri": {"reyloIsURI", "uri"}, "hostname": {"reyloIsHostname", "hostname"},
}

// checkNames are the names those files declare, which no type of a statement takes.
var checkNames []string

func init() {
	needs := map[string][]string{"email": {"checks/addresses"}, "uri": {"checks/addresses"}}
	entries, _ := checkFiles.ReadDir("checks")
	for _, e := range entries {
		src, _ := checkFiles.ReadFile(path.Join("checks", e.Name()))
		f, err := parser.ParseFile(token.NewFileSet(), e.Name(), src, parser.SkipObjectResolution)
		if err != nil {
			panic(err)
		}
		h := helper{needs: needs[strings.TrimSuffix(e.Name(), ".go")]}
		start := int(f.Name.End())
		for _, d := range f.Decls {
			if d, ok := d.(*ast.GenDecl); ok && d.Tok == token.IMPORT {
				start = int(d.End())
				for _, spec := range d.Specs {
					imported, _ := strconv.Unquote(spec.(*ast.ImportSpec).Path.Value)
					h.imports = append(h.imports, imported)
				}
			}
		}
		checkNames = append(checkNames, declared(f)...)
		h.src = strings.TrimLeft(string(src[start-1:]), "\n")
		helpers["checks/"+strings.TrimSuffix(e.Name(), ".go")] = h
	}
}

// declared is each name a file declares, a method's aside.
func declared(f *ast.File) (names []string) {
	for _, d := range f.Decls {
		switch d := d.(type) {
		case *ast.FuncDecl:
			if d.Recv == nil {
				names = append(names, d.Name.Name)
			}
		case *ast.GenDecl:
			for _, spec := range d.Specs {
				switch spec := spec.(type) {
				case *ast.TypeSpec:
					names = append(names, spec.Name.Name)
				case *ast.ValueSpec:
					for _, name := range spec.Names {
						names = append(names, name.Name)
					}
				}
			}
		}
	}
	return names
}

// casts declares the schemas a parameter's casts write that say more than its Go type does, the parameter's own
// under "" and a row's member's under its name, and gives the expression that reads each.
func (m *mapper) castSchemas(s Slot) (map[string][]string, error) {
	named := map[string][]string{}
	for _, c := range s.JSONCasts {
		if holdsNoMore(c.Schema, typeOf(s, c.Member)) && !given(s, c) {
			continue
		}
		where := "parameter :" + s.Name
		if c.Member != "" {
			where += "'s member " + c.Member
		}
		if err := wellFormed(c.Schema); err != nil {
			return nil, fmt.Errorf("%s: %w", where, err)
		}
		patterns, err := pattern.In(c.Schema)
		if err != nil {
			return nil, fmt.Errorf("%s: %w: check it before calling the query, and leave it out of the cast", where, err)
		}
		var used []string
		for _, format := range pattern.Formats(c.Schema) {
			if format == "regex" {
				return nil, fmt.Errorf("%s: Go can't check the format regex, an ECMAScript pattern: check it before calling the query, and leave it out of the cast", where)
			}
			if check, ok := formatChecks[format]; ok {
				m.pkg.uses["checks/"+check[1]] = true
				used = append(used, fmt.Sprintf("%q: %s", format, check[0]))
			}
		}
		name := unexported(m.query) + exported(s.Name)
		if c.Member != "" {
			name += exported(c.Member)
		}
		name += "Schema"
		name, err = m.fresh(name, where)
		if err != nil {
			return nil, err
		}
		read := "nil"
		if len(patterns) > 0 {
			var each []string
			for p, as := range patterns {
				each = append(each, fmt.Sprintf("%q: %q", p, as))
			}
			slices.Sort(each)
			read = "map[string]string{" + strings.Join(each, ", ") + "}"
		}
		formats := "nil"
		if len(used) > 0 {
			formats = "map[string]func(string) bool{" + strings.Join(used, ", ") + "}"
		}
		text := "`" + string(c.Schema) + "`"
		if strings.Contains(text[1:len(text)-1], "`") {
			text = strconv.Quote(string(c.Schema))
		}
		m.file.decls = append(m.file.decls, fmt.Sprintf("// %s is what the cast of the %s takes, which the database doesn't check.\nvar %[1]s = reyloSchemaOf(%[3]s, %[4]s, %[5]s)\n", name, where, text, read, formats))
		m.pkg.uses["checks/schema"] = true
		named[c.Member] = append(named[c.Member], name)
	}
	return named, nil
}

// given says whether a parameter left out has a default that its cast's schema gives it.
func given(s Slot, c JSONCast) bool { return c.Member == "" && s.Optional && !s.Nullable }

// typeOf is the JSON Schema that the Go type of a parameter, or of its row's member, is made from.
func typeOf(s Slot, member string) json.RawMessage {
	switch t := s.Type; {
	case t == nil:
		return nil
	case member == "":
		return t.Schema
	case t.Element != nil:
		return typeOf(*t.Element, member)
	}
	for _, f := range s.Type.Fields {
		if f.Name == member {
			return f.Type.Schema
		}
	}
	return nil
}

// holdsNoMore says whether a cast's schema says nothing that its Go type, made from the schema typ, doesn't hold
// every value to already: the kinds of its values, its keys, and notes.
func holdsNoMore(schema, typ json.RawMessage) bool {
	var said, held any
	if json.Unmarshal(schema, &said) != nil || json.Unmarshal(typ, &held) != nil {
		return false
	}
	return plain(said, held, true)
}

// plain is holdsNoMore of a schema's tree. A nil list or map inside a value is written as a null, which the check
// makes an empty one, and a parameter's own list never is.
func plain(schema, typ any, whole bool) bool {
	s, ok := schema.(map[string]any)
	if !ok {
		return schema != false
	}
	t, _ := typ.(map[string]any)
	if s["type"] != nil {
		if kind, _ := s["type"].(string); kind == "" || t["type"] != kind {
			// Raw JSON, or one of Go's types for several kinds.
			return false
		}
	}
	properties, _ := s["properties"].(map[string]any)
	fields, _ := t["properties"].(map[string]any)
	for key, sub := range s {
		switch key {
		case "$schema", "$comment", "title", "description", "examples", "deprecated", "readOnly", "writeOnly", "type":
		case "items":
			if !plain(sub, t["items"], false) {
				return false
			}
		case "additionalProperties":
			if _, all := sub.(bool); !all {
				return false
			}
		case "required":
			names, _ := sub.([]any)
			if slices.ContainsFunc(names, func(name any) bool { _, ok := fields[fmt.Sprint(name)]; return !ok }) {
				return false
			}
		case "properties":
			for name, sub := range properties {
				if !plain(sub, fields[name], false) {
					return false
				}
			}
			if t["additionalProperties"] != false && !fieldPerKey(slices.Collect(maps.Keys(fields))) {
				// Raw JSON.
				return false
			}
		default:
			return false
		}
	}
	switch s["type"] {
	case "string", "boolean", "number", "integer":
		return true
	case "array":
		return whole
	case "object":
		// A struct, where the Go type has a field.
		return len(fields) > 0
	case nil:
		// Any value at all, where nothing else is said.
		return s["items"] == nil && s["properties"] == nil && s["required"] == nil && s["additionalProperties"] == nil
	}
	return false
}

// wellFormed is what JSON Schema doesn't take of a schema, whose check would otherwise mean nothing.
func wellFormed(schema json.RawMessage) error {
	var tree any
	d := json.NewDecoder(bytes.NewReader(schema))
	d.UseNumber()
	if err := d.Decode(&tree); err != nil {
		return err
	}
	return formed(tree, "")
}

func formed(schema any, at string) error {
	if _, ok := schema.(bool); ok {
		return nil
	}
	s, ok := schema.(map[string]any)
	wrong := func(key, what string) error { return fmt.Errorf("the schema's %s/%s must be %s", at, key, what) }
	if !ok {
		return fmt.Errorf("the schema's %s must be an object, true or false", cmp.Or(at, "text"))
	}
	names := func(v any) bool {
		list, ok := v.([]any)
		return ok && !slices.ContainsFunc(list, func(one any) bool { _, ok := one.(string); return !ok })
	}
	kinds := []string{"null", "boolean", "integer", "number", "string", "array", "object"}
	for _, key := range slices.Sorted(maps.Keys(s)) {
		v := s[key]
		switch key {
		case "type":
			list, ok := v.([]any)
			if !ok {
				list = []any{v}
			}
			if len(list) == 0 || slices.ContainsFunc(list, func(one any) bool { return !slices.Contains(kinds, fmt.Sprint(one)) }) {
				return wrong(key, "one of "+strings.Join(kinds, ", ")+", or a list of them")
			}
		case "enum":
			if _, ok := v.([]any); !ok {
				return wrong(key, "a list")
			}
		case "required":
			if !names(v) {
				return wrong(key, "a list of names")
			}
		case "pattern", "format":
			if _, ok := v.(string); !ok {
				return wrong(key, "a string")
			}
		case "uniqueItems":
			if _, ok := v.(bool); !ok {
				return wrong(key, "true or false")
			}
		case "multipleOf", "maximum", "exclusiveMaximum", "minimum", "exclusiveMinimum":
			if _, ok := v.(json.Number); !ok {
				return wrong(key, "a number")
			}
		case "maxLength", "minLength", "maxItems", "minItems", "maxContains", "minContains", "maxProperties", "minProperties":
			n, _ := v.(json.Number)
			if r, ok := new(big.Rat).SetString(string(n)); !ok || !r.IsInt() || r.Sign() < 0 {
				return wrong(key, "a whole number")
			}
		case "properties", "patternProperties", "dependentSchemas", "dependentRequired":
			named, ok := v.(map[string]any)
			if !ok {
				return wrong(key, "an object")
			}
			for _, name := range slices.Sorted(maps.Keys(named)) {
				if key == "dependentRequired" {
					if !names(named[name]) {
						return wrong(key+"/"+name, "a list of names")
					}
				} else if err := formed(named[name], at+"/"+key+"/"+name); err != nil {
					return err
				}
			}
		case "allOf", "anyOf", "oneOf", "prefixItems":
			list, ok := v.([]any)
			if !ok {
				return wrong(key, "a list of schemas")
			}
			for i, sub := range list {
				if err := formed(sub, fmt.Sprintf("%s/%s/%d", at, key, i)); err != nil {
					return err
				}
			}
		case "items", "additionalProperties", "contains", "propertyNames", "not", "if", "then", "else", "unevaluatedProperties":
			if err := formed(v, at+"/"+key); err != nil {
				return err
			}
		}
	}
	return nil
}
