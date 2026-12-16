package gen

import (
	"os"
	"regexp"
	"strings"
)

// envName is an env file line's name, before its `=`: `export ` before it or not.
var envName = regexp.MustCompile(`^[ \t]*(?:export[ \t]+)?([A-Za-z_][A-Za-z0-9_]*)[ \t]*$`)

// envTail is what may follow a quoted value's closing quote on its line: blanks and a comment.
var envTail = regexp.MustCompile(`^[ \t]*(?:#.*)?$`)

// readEnvFile is an env file's variables, none when it is missing or cannot be read, read as dotenv
// reads them, so that Reylo reads the value the app does. A line ends at \n, \r\n or \r, and is
// NAME=value, `export ` before it or not; a line whose first character is #, or that has no =, sets
// nothing. A value in double, single or back quotes is what lies between them, lines included, when
// nothing but blanks and a comment follows the closing quote on its line; any other value is its line
// up to the first #, spaces and tabs trimmed, less a quote at each end. In a value that starts with a
// double quote, \n and \r are a newline and a carriage return. The engine (parse_env in
// engine/native/src/project.rs) and the type check (readEnvFile in src/project.ts) read env files
// the same way, and all three are held to engine/native/src/env-file-cases.json.
func readEnvFile(path string) map[string]string {
	bytes, err := os.ReadFile(path)
	if err != nil {
		return map[string]string{}
	}
	return parseEnv(string(bytes))
}

func parseEnv(text string) map[string]string {
	text = strings.TrimPrefix(text, "\uFEFF")
	text = strings.ReplaceAll(strings.ReplaceAll(text, "\r\n", "\n"), "\r", "\n")
	lineEnd := func(from int) int {
		if n := strings.IndexByte(text[from:], '\n'); n >= 0 {
			return from + n
		}
		return len(text)
	}
	vars := map[string]string{}
	for at := 0; at < len(text); {
		end := lineEnd(at)
		line := text[at:end]
		eq := strings.IndexByte(line, '=')
		if strings.HasPrefix(strings.TrimLeft(line, " \t"), "#") {
			eq = -1
		}
		if eq < 0 {
			at = end + 1
			continue
		}
		name := ""
		if m := envName.FindStringSubmatch(line[:eq]); m != nil {
			name = m[1]
		}
		start := at + eq + 1 + len(line[eq+1:]) - len(strings.TrimLeft(line[eq+1:], " \t"))
		raw, _, _ := strings.Cut(text[start:end], "#")
		raw = strings.TrimRight(raw, " \t")
		if start < len(text) && strings.ContainsRune("\"'`", rune(text[start])) {
			quote := text[start]
			// The quote closes, as in dotenv, at the first quote of its kind that no backslash
			// escapes, or else at an escaped one before it, the last first: at the first of these
			// that nothing but blanks and a comment follows on its line.
			next := func(from int) int {
				if n := strings.IndexByte(text[from:], quote); n >= 0 {
					return from + n
				}
				return -1
			}
			var escaped []int
			close := next(start + 1)
			for close >= 0 && text[close-1] == '\\' {
				escaped = append(escaped, close)
				close = next(close + 1)
			}
			var candidates []int
			if close >= 0 {
				candidates = append(candidates, close)
			}
			for i := len(escaped) - 1; i >= 0; i-- {
				candidates = append(candidates, escaped[i])
			}
			for _, p := range candidates {
				if envTail.MatchString(text[p+1 : lineEnd(p)]) {
					raw = text[start : p+1]
					end = lineEnd(p)
					break
				}
			}
		}
		value := raw
		if len(raw) > 1 && strings.ContainsRune("\"'`", rune(raw[0])) && raw[len(raw)-1] == raw[0] {
			value = raw[1 : len(raw)-1]
		}
		if strings.HasPrefix(raw, "\"") {
			value = strings.ReplaceAll(strings.ReplaceAll(value, `\n`, "\n"), `\r`, "\r")
		}
		if name != "" {
			vars[name] = value
		}
		at = end + 1
	}
	return vars
}
