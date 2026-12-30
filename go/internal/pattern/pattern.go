// Package pattern reads the regular expressions of a JSON Schema, which are ECMAScript's, as Go's.
package pattern

import (
	"bytes"
	"encoding/json"
	"fmt"
	"maps"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"unicode/utf16"
)

// treeOf is a schema's tree, whose numbers may be past a float64's.
func treeOf(schema json.RawMessage) (tree any, err error) {
	d := json.NewDecoder(bytes.NewReader(schema))
	d.UseNumber()
	err = d.Decode(&tree)
	return tree, err
}

// In is each pattern of a schema, by pattern or patternProperties, as Go reads it.
func In(schema json.RawMessage) (map[string]string, error) {
	tree, err := treeOf(schema)
	if err != nil {
		return nil, err
	}
	patterns := map[string]string{}
	var unread error
	add := func(p string) {
		read, err := Go(p)
		if patterns[p] = read; err != nil && unread == nil {
			unread = err
		}
	}
	each(tree, func(s map[string]any) {
		if p, ok := s["pattern"].(string); ok {
			add(p)
		}
		named, _ := s["patternProperties"].(map[string]any)
		for p := range named {
			add(p)
		}
	})
	return patterns, unread
}

// Formats are the formats a schema names, sorted.
func Formats(schema json.RawMessage) []string {
	tree, _ := treeOf(schema)
	found := map[string]bool{}
	each(tree, func(s map[string]any) {
		if format, ok := s["format"].(string); ok {
			found[format] = true
		}
	})
	return slices.Sorted(maps.Keys(found))
}

// each calls visit with every schema of a schema.
func each(schema any, visit func(map[string]any)) {
	switch s := schema.(type) {
	case []any:
		for _, sub := range s {
			each(sub, visit)
		}
	case map[string]any:
		visit(s)
		for key, sub := range s {
			switch key {
			case "properties", "patternProperties", "dependentSchemas":
				named, _ := sub.(map[string]any)
				for _, sub := range named {
					each(sub, visit)
				}
			case "items", "additionalProperties", "contains", "propertyNames", "not", "if", "then", "else", "unevaluatedProperties", "allOf", "anyOf", "oneOf", "prefixItems":
				each(sub, visit)
			}
		}
	}
}

// Go is a pattern, which is ECMAScript's with Unicode on, as Go's regexp reads the same text, or why Go has
// none: it has no lookahead, no lookbehind and no backreference.
func Go(pattern string) (string, error) {
	const space = `\t\n\v\f\r \x{a0}\x{feff}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}`
	const rest = `\x00-\x08\x0e-\x1f!-\x{9f}\x{a1}-\x{167f}\x{1681}-\x{1fff}\x{200b}-\x{2027}\x{202a}-\x{202e}\x{2030}-\x{205e}\x{2060}-\x{2fff}\x{3001}-\x{fefe}\x{ff00}-\x{10ffff}`
	var out strings.Builder
	in, at := []rune(pattern), 0
	refuse := func(what string) (string, error) {
		return "", fmt.Errorf("the pattern %s has %s, which Go's regexp doesn't read", pattern, what)
	}
	hex := func(n int) (rune, bool) {
		if at+n > len(in) {
			return 0, false
		}
		v, err := strconv.ParseUint(string(in[at:at+n]), 16, 32)
		if err != nil {
			return 0, false
		}
		at += n
		return rune(v), true
	}
	inClass := false
	// Where the last atom starts in what's written, and each open group's, for what is repeated.
	atom, groups := 0, []int{}
	for at < len(in) {
		c := in[at]
		at++
		if !inClass && !strings.ContainsRune("*+?{)|", c) {
			atom = out.Len()
		}
		switch {
		case c == '\\' && at < len(in):
			c = in[at]
			at++
			switch {
			case c == 'd' || c == 'D' || c == 'w' || c == 'W':
				out.WriteString(`\` + string(c))
				if inClass && at < len(in) && in[at] == '-' {
					// No range starts with a class, so what follows is the hyphen itself.
					out.WriteString(`\-`)
					at++
				}
			case (c == 's' || c == 'S') && inClass:
				out.WriteString(map[rune]string{'s': space, 'S': rest}[c])
				if at < len(in) && in[at] == '-' {
					out.WriteString(`\-`)
					at++
				}
			case c == 's':
				out.WriteString("[" + space + "]")
			case c == 'S':
				out.WriteString("[^" + space + "]")
			case c == 'b' && inClass:
				out.WriteString(`\x08`)
			case c == 'b' || c == 'B':
				out.WriteString(`\` + string(c))
			case strings.ContainsRune("fnrtv", c):
				out.WriteString(`\` + string(c))
			case c == '0' && (at >= len(in) || in[at] < '0' || in[at] > '9'):
				out.WriteString(`\x00`)
			case c >= '0' && c <= '9' || c == 'k':
				return refuse("a backreference")
			case c == 'c' && at < len(in):
				fmt.Fprintf(&out, `\x{%x}`, in[at]%32)
				at++
			case c == 'x':
				v, ok := hex(2)
				if !ok {
					return refuse(`a \x with no two digits`)
				}
				fmt.Fprintf(&out, `\x{%x}`, v)
			case c == 'u':
				var v rune
				ok := false
				if at < len(in) && in[at] == '{' {
					if end := strings.IndexRune(string(in[at:]), '}'); end > 0 {
						at++
						v, ok = hex(end - 1)
						at++
					}
				} else if v, ok = hex(4); ok && utf16.IsSurrogate(v) && at+6 <= len(in) && in[at] == '\\' && in[at+1] == 'u' {
					at += 2
					var low rune
					if low, ok = hex(4); ok {
						v = utf16.DecodeRune(v, low)
					}
				}
				if !ok {
					return refuse(`a \u with no digits`)
				}
				fmt.Fprintf(&out, `\x{%x}`, v)
			case (c == 'p' || c == 'P') && at < len(in) && in[at] == '{':
				end := strings.IndexRune(string(in[at:]), '}')
				if end < 0 {
					return refuse(`a \p with no end`)
				}
				name := string(in[at+1 : at+end])
				at += end + 1
				for _, prefix := range []string{"Script=", "sc=", "General_Category=", "gc="} {
					name = strings.TrimPrefix(name, prefix)
				}
				if short, ok := unicodeCategories[name]; ok {
					name = short
				}
				ranges := unicodeRanges[name]
				if name == "ASCII" && c == 'P' {
					ranges, c = `\x{80}-\x{10ffff}`, 'p'
				}
				switch {
				case ranges != "" && inClass && c == 'P':
					return refuse(`\P{` + name + "} inside a class")
				case ranges != "" && inClass:
					out.WriteString(ranges)
				case ranges != "":
					out.WriteString(map[rune]string{'p': "[", 'P': "[^"}[c] + ranges + "]")
				case name == "Cn" || name == "Unassigned" || name == "Assigned":
					// Go knows the category from one release on.
					return refuse(`\p{` + name + "}")
				default:
					fmt.Fprintf(&out, `\%c{%s}`, c, name)
				}
			case inClass && c < 0x80:
				// A hyphen or a caret means itself so, where one with no backslash may not.
				out.WriteString(`\` + string(c))
			default:
				out.WriteString(regexp.QuoteMeta(string(c)))
			}
		case inClass && c == ']':
			inClass = false
			out.WriteRune(c)
		case inClass && c == '[':
			out.WriteString(`\[`)
		case inClass && c == '&', inClass && c == '~':
			out.WriteString(`\` + string(c))
		case inClass:
			out.WriteRune(c)
		case c == '[':
			switch rest := string(in[at:]); {
			case strings.HasPrefix(rest, "^]"):
				out.WriteString(`(?s:.)`)
				at += 2
			case strings.HasPrefix(rest, "]"):
				out.WriteString(`[^\x00-\x{10ffff}]`)
				at++
			default:
				inClass = true
				out.WriteRune(c)
				if at < len(in) && in[at] == '^' {
					out.WriteRune('^')
					at++
				}
			}
		case c == '.':
			out.WriteString(`[^\n\r\x{2028}\x{2029}]`)
		case c == '(' && at+1 < len(in) && in[at] == '?':
			switch next := in[at+1]; {
			case next == '=' || next == '!':
				return refuse("a lookahead")
			case next == '<' && at+2 < len(in) && (in[at+2] == '=' || in[at+2] == '!'):
				return refuse("a lookbehind")
			case next != ':' && next != '<':
				return refuse("a flag inside it")
			}
			groups = append(groups, out.Len())
			out.WriteRune(c)
		case c == '(':
			groups = append(groups, out.Len())
			out.WriteRune(c)
		case c == ')' && len(groups) > 0:
			atom, groups = groups[len(groups)-1], groups[:len(groups)-1]
			out.WriteRune(c)
		case c == '{':
			m := repeated.FindStringSubmatch(string(in[at-1:]))
			if m == nil {
				atom = out.Len()
				out.WriteRune(c)
				break
			}
			at += len(m[0]) - 1
			least, _ := strconv.Atoi(m[1])
			most, _ := strconv.Atoi(m[3])
			if max(least, most) <= 1000 {
				out.WriteString(m[0])
				break
			}
			switch {
			case m[2] == "":
				most = least
			case m[3] == "":
				most = -1
			}
			if max(least, most) > 50000 {
				return refuse("a repeat of more than 50,000")
			}
			// Go repeats a thousand times at most, and one after another as often as it's written.
			one, written := out.String()[atom:], out.String()[:atom]
			out.Reset()
			out.WriteString(written + "(?:")
			for {
				from, to := min(least, 1000), min(most, 1000)
				switch {
				case most < 0 && least <= 1000:
					fmt.Fprintf(&out, "%s{%d,}", one, from)
				case most < 0:
					fmt.Fprintf(&out, "%s{1000}", one)
				default:
					fmt.Fprintf(&out, "%s{%d,%d}", one, from, to)
				}
				least -= from
				if most < 0 && least <= 0 {
					break
				}
				if most >= 0 {
					if most -= to; most == 0 {
						break
					}
				}
			}
			out.WriteString(")")
		default:
			out.WriteRune(c)
		}
	}
	if _, err := regexp.Compile(out.String()); err != nil {
		return "", fmt.Errorf("the pattern %s: %w", pattern, err)
	}
	return out.String(), nil
}

// repeated is a count of repeats.
var repeated = regexp.MustCompile(`^\{([0-9]{1,9})(,([0-9]{0,9}))?\}`)

// unicodeRanges are the sets that Go names in no release, or from one on, as a class has them.
var unicodeRanges = map[string]string{"ASCII": `\x00-\x7f`, "Any": `\x00-\x{10ffff}`, "LC": `\p{Lu}\p{Ll}\p{Lt}`}

// unicodeCategories are the long names of Unicode's general categories, which Go knows by their short ones.
var unicodeCategories = map[string]string{
	"Letter": "L", "Lowercase_Letter": "Ll", "Uppercase_Letter": "Lu", "Titlecase_Letter": "Lt", "Modifier_Letter": "Lm", "Other_Letter": "Lo",
	"Mark": "M", "Nonspacing_Mark": "Mn", "Spacing_Mark": "Mc", "Enclosing_Mark": "Me",
	"Number": "N", "Decimal_Number": "Nd", "digit": "Nd", "Letter_Number": "Nl", "Other_Number": "No",
	"Punctuation": "P", "punct": "P", "Connector_Punctuation": "Pc", "Dash_Punctuation": "Pd", "Open_Punctuation": "Ps", "Close_Punctuation": "Pe",
	"Initial_Punctuation": "Pi", "Final_Punctuation": "Pf", "Other_Punctuation": "Po",
	"Symbol": "S", "Math_Symbol": "Sm", "Currency_Symbol": "Sc", "Modifier_Symbol": "Sk", "Other_Symbol": "So",
	"Separator": "Z", "Space_Separator": "Zs", "Line_Separator": "Zl", "Paragraph_Separator": "Zp",
	"Cased_Letter": "LC", "Other": "C", "Control": "Cc", "cntrl": "Cc", "Format": "Cf", "Surrogate": "Cs", "Private_Use": "Co",
}
