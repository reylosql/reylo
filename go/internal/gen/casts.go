package gen

import (
	"embed"
	"encoding/json"
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"path"
	"regexp"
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
			switch d := d.(type) {
			case *ast.FuncDecl:
				if d.Recv == nil {
					checkNames = append(checkNames, d.Name.Name)
				}
			case *ast.GenDecl:
				if d.Tok == token.IMPORT {
					start = int(d.End())
				}
				for _, spec := range d.Specs {
					switch spec := spec.(type) {
					case *ast.ImportSpec:
						imported, _ := strconv.Unquote(spec.Path.Value)
						h.imports = append(h.imports, imported)
					case *ast.TypeSpec:
						checkNames = append(checkNames, spec.Name.Name)
					case *ast.ValueSpec:
						for _, name := range spec.Names {
							checkNames = append(checkNames, name.Name)
						}
					}
				}
			}
		}
		h.src = strings.TrimLeft(string(src[start-1:]), "\n")
		helpers["checks/"+strings.TrimSuffix(e.Name(), ".go")] = h
	}
}

// casts declares the schemas a parameter's casts write that say more than its Go type does, the parameter's own
// under "" and a row's member's under its name, and gives the expression that reads each.
func (m *mapper) castSchemas(s Slot) (map[string][]string, error) {
	named := map[string][]string{}
	for _, c := range s.JSONCasts {
		if holdsNoMore(c.Schema) {
			continue
		}
		where := "parameter :" + s.Name
		if c.Member != "" {
			where += "'s member " + c.Member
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
		if n := len(named[c.Member]); n > 0 {
			name += strconv.Itoa(n + 1)
		}
		if err := m.pkg.declare(name, m.file.source); err != nil {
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

var goKey = regexp.MustCompile("^[A-Za-z][A-Za-z0-9_]*$")

// holdsNoMore says whether a schema says nothing its Go type doesn't hold every value to already: the kinds of its
// values, its keys, and notes.
func holdsNoMore(schema json.RawMessage) bool {
	var tree any
	if json.Unmarshal(schema, &tree) != nil {
		return false
	}
	var plain func(any) bool
	plain = func(schema any) bool {
		s, ok := schema.(map[string]any)
		if !ok {
			return schema != false
		}
		for key, sub := range s {
			switch key {
			case "$schema", "$comment", "title", "description", "examples", "deprecated", "readOnly", "writeOnly", "required":
			case "type":
				if _, one := sub.(string); !one {
					return false
				}
			case "items":
				if !plain(sub) {
					return false
				}
			case "additionalProperties":
				if _, whole := sub.(bool); !whole {
					return false
				}
			case "properties":
				for name, sub := range sub.(map[string]any) {
					// An object that takes other keys is raw JSON where Go can't name one.
					if !plain(sub) || s["additionalProperties"] != false && !goKey.MatchString(name) {
						return false
					}
				}
			default:
				return false
			}
		}
		// A value of any kind is raw JSON.
		_, typed := s["type"]
		return typed || len(s) == 0
	}
	return plain(tree)
}
