package gen

import (
	"fmt"
	"maps"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"
	"unicode"
)

// target is the Go database library a package's statements run on: pgx for Postgres, clickhouse-go's own
// interface for ClickHouse, and the standard library's database/sql for MySQL, SQLite and SQL Server.
type target string

const (
	pgx    target = "go-pgx"
	sqlLib target = "go-sql"
	chLib  target = "go-clickhouse"
)

// pkg is what one package's files share: the target, the database enums declared once in reylo.go,
// the helpers its statements use there, and every name the package declares.
type pkg struct {
	name       string
	target     target
	codecs     Codecs
	dialect    string
	enums      map[string]*enum       // by Go name
	uses       map[string]bool        // helpers reylo.go declares, by name
	shapes     map[string]string      // the first type declared of each shape a name takes (share)
	first      map[string]string      // each type that is another's alias, and that other
	labels     map[string][]EnumValue // each type of a MySQL ENUM's or SET's labels a statement writes, by Go name
	composites map[string]*composite  // by Go name
	imports    map[string]bool        // what the types reylo.go declares import
	names      map[string]string      // each name the package declares, and what declares it
}

// newPkg is a package with reylo.go's own names taken, every helper's among them, used or not.
func newPkg(name string, t target) *pkg {
	p := &pkg{name: name, target: t, enums: map[string]*enum{}, uses: map[string]bool{}, shapes: map[string]string{}, first: map[string]string{}, labels: map[string][]EnumValue{}, composites: map[string]*composite{}, imports: map[string]bool{}, names: map[string]string{}}
	shared := []string{"DBTX", "reyloAtMostOne", "reyloEach"}
	if t == pgx {
		shared = append(shared, "Queued", "ErrNotRun")
	} else {
		if t == chLib {
			shared = append(shared, "ErrNoRows", "reyloCHEntries", "errReyloCHKeys", "reyloCHText", "reyloCHEscapes", "reyloCHToken", "reyloCHColumn", "reyloCHRows", "reyloCHUUIDRaw", "reyloCHInverses", "reyloWith", "reyloQuery", "reyloExec", "clickhouse")
		}
		shared = append(shared, "ErrTooManyRows", "reyloExactlyOne", "reyloCollect", "reyloCloseRows")
	}
	shared = append(shared, "reyloParam", "reyloMaps", "reyloUnwritten", "reyloComposites", "reyloComposite", "reyloDatabase", "reyloType", "reyloAt", "reyloColumn", "reyloTypesSQL", "reyloReader", "reyloKey", "reyloAsk", "reyloBuilt", "reyloMember", "reyloObject", "reyloObjects", "reyloNewDocument", "reyloInvalid", "reyloMoneyText", "reyloCents", "reyloClockForm")
	for h := range helpers {
		shared = append(shared, h)
	}
	shared = append(shared, checkNames...)
	for _, n := range shared {
		p.names[n] = "reylo.go"
	}
	return p
}

// declare takes name for by, or says what already declares it.
func (p *pkg) declare(name, by string) error {
	if other, ok := p.names[name]; ok && other != by {
		return fmt.Errorf("%s would declare %s, which %s declares: rename one", by, name, other)
	}
	p.names[name] = by
	return nil
}

// share says which type of the package goName, the type of a value called name, is the same as: an
// earlier one of that name and shape, or "" where goName is the first. The two are then one Go type, so
// that what one statement reads goes into another as it is, while each keeps the name of its own
// statement, which no other statement's coming or going changes.
func (p *pkg) share(name, shape, goName string) string {
	key := name + "\x00" + shape
	if first, ok := p.shapes[key]; ok {
		p.first[goName] = first
		return first
	}
	p.shapes[key] = goName
	return ""
}

// canonical is a type as every statement of the package writes it, its own name for a shared type
// replaced with the first's.
func (p *pkg) canonical(typ string) string {
	return goIdentifier.ReplaceAllStringFunc(typ, func(name string) string {
		if first, ok := p.first[name]; ok {
			return first
		}
		return name
	})
}

var goIdentifier = regexp.MustCompile(`[\pL_][\pL\pN_]*`)

// reserveNames keeps the Go name of each enum and composite type slots hold, which enumType and
// compositeType declare.
func (p *pkg) reserveNames(slots []Slot) {
	for _, s := range slots {
		t := s.Type
		if t == nil {
			continue
		}
		if p.target == pgx && t.Label != "" && p.names[typeName(t)] == "" {
			switch {
			case t.Kind == "enum":
				p.names[typeName(t)] = "the enum " + t.Label
			case isComposite(t) && t.Label != "record":
				p.names[typeName(t)] = "the composite " + t.Label
			}
		}
		p.reserveNames(t.Fields)
		if t.Element != nil {
			p.reserveNames([]Slot{*t.Element})
		}
	}
}

// typeName is the Go name of an enum or a composite type, its database name's.
func typeName(t *Type) string { return exported(strings.TrimPrefix(t.Label, "public.")) }

type enum struct {
	name   string
	label  string // the database's name for it, empty for a column's own list
	first  string // the type it is the same as, an earlier statement's, or empty
	values []EnumValue
}

// file collects one generated file's imports and the types it declares beside its query.
type file struct {
	source  string // the .sql file's base name
	imports map[string]bool
	known   map[string]bool // every package a type of the statement names, whether or not the file does
	decls   []string
}

func newFile(source string) *file {
	return &file{source: source, imports: map[string]bool{}, known: map[string]bool{}}
}

// mapper writes the Go type of each slot of one statement.
type mapper struct {
	pkg       *pkg
	file      *file
	query     string              // the statement's Go name, which names its nested types
	statement string              // what gives the text of a call's statement, where that isn't one constant (leavingOut)
	own       bool                // whether what is written is a row's member, whose type is the value's own (limits.go)
	lists     []list              // the types of the values its parameters, columns and fields allow
	casts     map[string][]string // the schemas the parameter being written is held to, its members' by name
	reads     map[string]reading  // how each ClickHouse value is read, by where it stands
	utc       bool                // whether the ClickHouse parameter being written names UTC in each time of its type
}

// list is the type of the values one name of a statement allows, before a number told it from
// another list of that name.
type list struct {
	name, goName string
	values       []string // sorted
}

// place is where a type stands: its name, how an error names it, and whether it is a parameter's
// or a value inside a JSON document, which encoding/json reads rather than the driver.
type place struct {
	name   string
	where  string
	param  bool
	inJSON bool
	// written is whether the value is a JSON parameter's, or an element of its list, which the
	// program alone writes.
	written bool
	member  bool // whether it is a member of a row parameter, which the statement reads from JSON
	one     bool // whether name is singular already, as in a list of lists, whose name is made so once
}

func (p place) inside(name, where string) place {
	return place{name: name, where: where, param: p.param, inJSON: p.inJSON, member: p.member}
}

// element is where one of the values of the list or the map at p stands; each says which, in an error.
func (p place) element(each string) place {
	name := p.name
	if !p.one {
		name = singular(name)
	}
	e := p.inside(name, each+" of "+p.where)
	e.one, e.written = true, p.written
	return e
}

// slotType is the Go type of a parameter, a column or a field: a pointer where it may be null or
// left out (a key a document may lack), except a slice, raw JSON or a value of no known type, whose
// nil is the null.
func (m *mapper) slotType(s Slot, at place) (string, error) {
	if m.pkg.target == chLib {
		return m.clickhouseSlot(s, at)
	}
	t, err := m.goType(s.Type, at)
	if err != nil {
		return "", err
	}
	nullable := s.Nullable || s.Optional || s.Type != nil && s.Type.Kind == "json" && admitsNull(s.Type.Schema)
	if nullable && !isSlice(t) && t != "json.RawMessage" && t != "any" {
		return "*" + t, nil
	}
	return t, nil
}

// isSlice says whether a Go type is a slice, or pgx's map of an hstore, whose nil is the null.
func isSlice(goType string) bool {
	return strings.HasPrefix(goType, "[]") || strings.HasPrefix(goType, "pgtype.Multirange[") || goType == hstore
}

// isMap says whether a Go type is a map, as a JSON object of no known keys is.
func isMap(goType string) bool { return strings.HasPrefix(goType, "map[") }

func (m *mapper) goType(t *Type, at place) (string, error) {
	if t == nil {
		return "", fmt.Errorf("%s has no type", at.where)
	}
	if t.Kind == "never" {
		return "", fmt.Errorf("%s is never, which holds no value and has no Go type", at.where)
	}
	if t.Kind == "array" && t.Label == "bit" && !at.inJSON && m.pkg.dialect == "mysql" {
		// The integer its bits make, a BIT(1) as a truth value. What the statement computes may have more bits
		// than MySQL says, and no size.
		if t.Size != nil && t.Size.Exact != nil && *t.Size.Exact == 1 {
			return "bool", nil
		}
		return "uint64", nil
	}
	if at.member {
		if g, err := m.memberType(t, at); g != "" || err != nil {
			return g, err
		}
	}
	if at.inJSON {
		if g, ok := m.inDocument(t); ok {
			return g, nil
		}
	} else if one := either(t); at.param && !at.member && m.pkg.target == pgx && one != "" {
		return "", fmt.Errorf("%s is %s, a domain that may be over a %s: cast it to the one it is", at.where, t.Label, one)
	} else if g := m.pkg.builtIn(t); g != "" {
		return m.file.named(g), nil
	}
	if c := m.pkg.codec(t); c != "" {
		return m.file.named(c), nil
	}
	if !at.inJSON && isVector(t) && (m.pkg.target == pgx || m.pkg.dialect == "mysql") {
		return "[]float32", nil
	}
	if !at.inJSON && m.pkg.target == pgx && isComposite(t) {
		return m.compositeType(t, at)
	}
	switch t.Kind {
	case "boolean":
		return "bool", nil
	case "integer":
		if t.Label == "tinyint(1)" && !t.Unsigned && !at.inJSON && m.pkg.dialect == "mysql" {
			// What MySQL calls a BOOLEAN, which is signed. The driver refuses a number that is neither 1 nor 0.
			return "bool", nil
		}
		bits := t.Bits
		// An integer of no stated width, or past 64 bits, has no Go integer.
		if bits > 64 || bits == 0 {
			break
		}
		switch {
		case bits <= 8:
			bits = 8
		case bits <= 16:
			bits = 16
		case bits <= 32:
			bits = 32
		default:
			bits = 64
		}
		if t.Unsigned {
			return fmt.Sprintf("uint%d", bits), nil
		}
		return fmt.Sprintf("int%d", bits), nil
	case "float":
		if t.MantissaBits > 52 {
			break
		}
		if t.MantissaBits > 0 && t.MantissaBits <= 23 {
			return "float32", nil
		}
		return "float64", nil
	case "string":
		return "string", nil
	case "bytes":
		if m.pkg.target == pgx && t.hardware() != "" {
			return m.file.named("net.HardwareAddr"), nil
		}
		return "[]byte", nil
	case "enum":
		if t.Of != nil && t.Of.Kind != "string" {
			// Constants of a number or a boolean, `select 1 as one`: the value is its kind's, which no
			// driver reads into a string type.
			return m.goType(t.Of, at)
		}
		return m.enumType(t, at)
	case "array":
		if t.Element == nil {
			return "", fmt.Errorf("%s is an array with no element type", at.where)
		}
		if m.pkg.target == sqlLib && !at.inJSON && !isSet(t) && !(at.param && structured(t)) {
			// database/sql reads no array but MySQL's SET, whose members it splits.
			break
		}
		if m.wired(t) && !at.inJSON && nested(t) {
			return "", fmt.Errorf("%s is an array of arrays, which has no Go type here: read it as JSON, with to_jsonb(...) in the statement", at.where)
		}
		el := *t.Element
		if at.param {
			// A slice bound as a parameter holds no nulls.
			el.Nullable = false
		}
		inner, err := m.slotType(el, at.element("each element"))
		if err != nil {
			return "", err
		}
		if m.pkg.deep(t) {
			m.file.imports[pgtypePath] = true
			return "pgtype.Array[" + inner + "]", nil
		}
		return "[]" + inner, nil
	case "range", "multirange":
		if c := compositeIn(t.Subtype); m.pkg.target == pgx && c != nil {
			return "", fmt.Errorf("%s is a range of the composite %s, whose fields another database may order otherwise: cast it to text in the statement", at.where, c.Label)
		}
		if m.pkg.target != pgx || t.Subtype == nil {
			break
		}
		bound, err := m.goType(t.Subtype, at.inside(at.name, "each bound of "+at.where))
		if err != nil {
			return "", err
		}
		m.file.imports[pgtypePath] = true
		if t.Kind == "multirange" {
			return "pgtype.Multirange[pgtype.Range[" + bound + "]]", nil
		}
		return "pgtype.Range[" + bound + "]", nil
	case "struct":
		// A row parameter's fields travel as JSON, which the statement reads back into its columns.
		inner := at
		inner.member = at.param
		return m.structType(t.Fields, nil, inner)
	case "json":
		if t.Schema == nil {
			m.file.imports["encoding/json"] = true
			return "json.RawMessage", nil
		}
		// A parameter has the type a column of its schema does, so that a value read goes back in.
		inner := at
		inner.inJSON, inner.written, inner.param, inner.member = true, at.written || at.param, false, false
		return m.schemaType(t.Schema, inner)
	case "unknown":
		// A parameter nothing types is one only where the project file says allow_untyped_params.
		if at.inJSON {
			m.file.imports["encoding/json"] = true
			return "json.RawMessage", nil
		}
		// A value whose type the analysis can't infer: whatever the driver gives.
		return "any", nil
	}
	if at.member && m.pkg.target == pgx {
		// Its text, which Postgres reads a member of any type from.
		return "string", nil
	}
	if m.pkg.dialect == "sqlite" && t.number() {
		return m.file.named("encoding/json.Number"), nil
	}
	if m.pkg.dialect == "sqlite" && t.Kind == "union" {
		if at.member {
			// A number or text, as the row gives it.
			m.file.imports["encoding/json"] = true
			return "json.RawMessage", nil
		}
		return "", undecided(t, at)
	}
	if m.pkg.dialect == "sqlserver" && (t.Label == "geometry" || t.Label == "geography") {
		if at.param {
			return "", fmt.Errorf("%s is %s, a CLR type: pass its bytes, as %s::STGeomFromWKB(:%s, 4326) with the SRID its column has", at.where, t.Label, t.Label, at.name)
		}
		return "", fmt.Errorf("%s is %s, a CLR type: select its bytes, as %s.STAsBinary(), or its text, as %[3]s.ToString()", at.where, t.Label, at.name)
	}
	label := t.Label
	if label == "" {
		label = t.Kind
	}
	return "", fmt.Errorf("%s is %s, which has no Go type yet: %s", at.where, label, m.pkg.asText())
}

// memberType is the Go type of a row parameter's member where it isn't the one a parameter of its own
// has, or "".
func (m *mapper) memberType(t *Type, at place) (string, error) {
	if m.pkg.dialect != "mysql" {
		return "", nil
	}
	switch {
	case t.Kind == "array" && t.Label == "bit":
		return "uint64", nil
	case isSet(t) && (t.Element == nil || t.Element.Type == nil || len(t.Element.Type.Values) == 0):
		// A SET whose labels nothing says, joined by commas.
		return "string", nil
	case (t.Kind == "datetime" || t.Kind == "instant") && m.pkg.codec(t) == "time.Time":
		// MySQL's driver writes a time.Time in the zone its DSN names, which nothing here knows.
		return "string", nil
	}
	return "", nil
}

// docForm is the JSON a database reads a row parameter's field from, which a statement reads its
// values out of: "string", "number", "boolean", "any" for a value of any shape, or "" for a
// structure whose parts answer for themselves (an array, a row, an enum, a document). A document a
// statement returns is typed by the JSON Schema the engine writes for it (schemaType).
func docForm(dialect string, t *Type) string {
	if isSet(t) {
		// MySQL writes a SET as its members joined by commas.
		return "string"
	}
	switch dialect {
	case "sqlite":
		// A value as its storage class: a number, text, or a NUMERIC's either. A BOOLEAN holds 0 and 1.
		switch t.Kind {
		case "integer", "float", "decimal":
			return "number"
		case "boolean":
			return "boolean"
		case "string":
			return "string"
		case "enum", "array", "tuple", "struct", "json", "table", "intersection", "tagged_union", "null", "unknown":
			return ""
		}
		return "any"
	case "postgres":
		switch t.Kind {
		case "array", "struct", "union":
			if postgresText(t) {
				return "string"
			}
			if t.Kind == "union" {
				return "any"
			}
			return ""
		case "integer":
			if postgresText(t) {
				return "string"
			}
			return "number"
		case "bytes", "duration", "range", "multirange", "xml":
			return "string"
		case "opaque", "map", "geometry", "zoned_datetime":
			if postgresText(t) {
				return "string"
			}
			return "any"
		}
	case "mysql":
		if t.Kind == "bytes" || t.Kind == "array" && t.Label == "bit" {
			// Its base64.
			return "string"
		}
	}
	switch t.Kind {
	case "boolean":
		return "boolean"
	case "integer", "float", "decimal":
		return "number"
	case "string", "uuid", "bytes", "date", "instant", "datetime", "zoned_datetime", "time", "duration", "range", "multirange", "xml":
		return "string"
	case "array", "struct", "enum", "json":
		return ""
	}
	return "any"
}

// inDocument is the Go type encoding/json reads a value inside a document into, from the JSON its
// database writes there, or false for a structure goType answers for.
func (m *mapper) inDocument(t *Type) (string, bool) {
	postgres := m.pkg.dialect == "postgres"
	switch docForm(m.pkg.dialect, t) {
	case "string":
		switch {
		case t.Kind == "uuid":
			// A UUID's text, which each package's UUID reads.
			return m.file.named(m.pkg.codec(t)), true
		case t.Kind == "bytes" && postgres && t.Label != "macaddr" && t.Label != "macaddr8":
			// Postgres writes a bytea as \x and its hex, and reads one back from that text.
			m.pkg.uses["JSONBytes"] = true
			return "JSONBytes", true
		case t.Kind == "instant" && postgres:
			// A timestamptz, as the text Postgres reads and writes.
			m.pkg.uses["JSONTime"] = true
			return "JSONTime", true
		}
		return "string", true
	case "number":
		switch {
		case t.Kind == "float" && (t.NaN || t.Infinity):
			// Postgres writes NaN and the infinities as text, and SQLite an infinity as a number past float64.
			return m.jsonFloat(), true
		case t.Kind == "decimal":
			return m.jsonDecimal(), true
		}
		return "", false
	case "boolean":
		return "bool", true
	case "any":
		m.file.imports["encoding/json"] = true
		return "json.RawMessage", true
	}
	switch t.Kind {
	case "array", "struct", "enum", "json", "unknown":
		return "", false
	}
	// A union, a tuple and the like, which Go has no type for: any JSON.
	m.file.imports["encoding/json"] = true
	return "json.RawMessage", true
}

// jsonDecimal is the Go type of a decimal inside a document, a JSON number there: the project's own
// where it reads one, as pgx's does Postgres's "NaN" and infinities too, else the number as written.
func (m *mapper) jsonDecimal() string {
	if c := m.pkg.codec(&Type{Kind: "decimal"}); c != "string" {
		return m.file.named(c)
	}
	if m.pkg.target == pgx {
		// Postgres writes NaN and the infinities there as text.
		m.pkg.uses["JSONDecimal"] = true
		return "JSONDecimal"
	}
	return m.file.named("encoding/json.Number")
}

// valueKind is the type a value of t has: an enum's own kind where its values are a number, a
// date or the like, which every reader and writer then treats as that kind.
func valueKind(t *Type) *Type {
	if t != nil && t.Kind == "enum" && t.Of != nil && t.Of.Kind != "string" {
		return t.Of
	}
	return t
}

// structured says whether t is a row parameter's, `::row(…)` or `::rows(…)`: a row, or an array of
// rows, which the statement reads from the JSON it is bound as.
func structured(t *Type) bool {
	row := func(t *Type) bool { return t != nil && t.Kind == "struct" && t.Label == "" }
	return row(t) || t.Kind == "array" && t.Element != nil && row(t.Element.Type)
}

// isSet says whether t is MySQL's SET, which its label names: a distinct array of its members.
func isSet(t *Type) bool {
	return t.Kind == "array" && t.Label == "set"
}

// hstore is pgx's type of one, a map whose values may be null.
const hstore = "pgtype.Hstore"

// pgxTypes are pgx's own types for those of Postgres's it holds that Go has none for.
var pgxTypes = map[string]string{
	"point": "Point", "line": "Line", "lseg": "Lseg", "box": "Box", "path": "Path", "polygon": "Polygon", "circle": "Circle", "bit": "Bits", "varbit": "Bits",
}

// pgxType is the name pgx knows a type of pgxTypes by, or a domain over a bit string, or "".
func pgxType(t *Type) string {
	switch {
	case pgxTypes[t.Label] != "":
		return t.Label
	case listDomain(t) && t.Element.Type.Kind == "boolean":
		return "varbit"
	}
	return ""
}

// builtIn is the Go type of a type of Postgres's, or of an extension's, that has none by its kind: pgx's, or
// its text, as the other languages have it.
func (p *pkg) builtIn(t *Type) string {
	switch {
	case p.target != pgx:
		return ""
	case pgxType(t) != "":
		return pgtypePath + "." + pgxTypes[pgxType(t)]
	case t.Kind == "map" && strings.HasSuffix(t.Label, "hstore"):
		return pgtypePath + ".Hstore"
	case t.Kind == "integer" || t.Kind == "geometry" || t.Label == "void" || t.network() != "" || isVector(t) || p.money(t):
		return ""
	case postgresText(t) || t.Kind == "opaque" || t.Kind == "xml" || t.Kind == "string" && t.Label == "char":
		// pgx reads a "char" of no value as a zero byte.
		return "string"
	}
	return ""
}

// deep says whether t is a Postgres array read whatever its dimensions, as allow_nested_arrays has every one
// but a row parameter's rows.
func (p *pkg) deep(t *Type) bool {
	return p.codecs.Nested && p.target == pgx && t.Kind == "array" && !structured(t) && !isVector(t) && !postgresText(t) && pgxType(t) == "" && joiner(t) == ""
}

// oneLine is a name as a line comment holds it, whatever line breaks it has.
func oneLine(name string) string {
	return strings.NewReplacer("\n", " ", "\r", " ").Replace(name)
}

// postgresText says whether Postgres writes a value of t inside a JSON document as its text, where
// its kind would say a number, an array, an object or several: an oid, and each type
// postgresTextInJSON names. A built-in's label is unqualified; a composite of the user's named
// public.point is no built-in. The same rule as postgres_text_in_json in engine/core/src/schema.rs.
func postgresText(t *Type) bool {
	bare := t.Label[strings.LastIndex(t.Label, ".")+1:]
	switch t.Kind {
	case "integer":
		return bare == "oid"
	case "array":
		if bare == "vector" || bare == "halfvec" || bare == "sparsevec" {
			return true
		}
		return postgresTextInJSON[t.Label]
	case "struct", "union":
		return postgresTextInJSON[t.Label]
	case "opaque", "geometry", "map", "zoned_datetime":
		return postgresTextInJSON[bare]
	}
	return false
}

// postgresTextInJSON is engine/core/src/schema.rs's POSTGRES_TEXT_IN_JSON, which TestPostgresTextInJSON holds it to.
var postgresTextInJSON = set(
	"bit", "varbit", "vector", "halfvec", "sparsevec", "point", "line", "lseg", "box", "path", "polygon", "circle", "inet", "cidr", "money", "tsvector", "tsquery", "regclass", "regtype", "ltree", "lquery", "ltxtquery",
	"oid", "pg_lsn", "jsonpath", "xid", "xid8", "oid8", "regdatabase", "regproc", "regprocedure", "regoper", "regoperator", "regnamespace", "regrole", "regcollation", "regconfig", "regdictionary",
	"tid", "cid", "aclitem", "refcursor", "pg_snapshot", "txid_snapshot",
	"geography", "box2d", "box3d", "spheroid", "raster", "cube", "seg", "ean13", "isbn", "isbn13", "ismn", "ismn13", "issn", "issn13", "upc", "query_int", "h3index", "hll", "hll_hashval",
	"ip4", "ip4r", "ip6", "ip6r", "ipaddress", "iprange", "ulid", "prefix_range", "mol", "qmol", "xqmol", "reaction", "bfp", "sfp", "roaringbitmap", "s3vec",
	"semver", "semverrange", "semvermultirange", "unit", "unitrange", "unitmultirange", "rabitq8", "rabitq4",
)

func set(names ...string) map[string]bool {
	m := make(map[string]bool, len(names))
	for _, n := range names {
		m[n] = true
	}
	return m
}

// jsonTag accepts only names encoding/json reads literally. An invalid name falls back
// to the Go field name, a comma starts options, and "-" alone hides the field. A tag's option,
// where it has one, says when a nil field's key is left out.
func jsonTag(key, option string) (string, error) {
	invalid := strings.IndexFunc(key, func(r rune) bool {
		return !unicode.IsLetter(r) && !unicode.IsDigit(r) && !strings.ContainsRune("!#$%&()*+-./:;<=>?@[]^_{|}~ ", r)
	})
	if key == "" || invalid >= 0 {
		return "", fmt.Errorf("encoding/json cannot represent %q as a struct tag name", key)
	}
	if option != "" {
		key += "," + option
	} else if key == "-" {
		key += ","
	}
	return fmt.Sprintf("`json:%q`", key), nil
}

// structType declares a struct for an object inside JSON or a row of a rows parameter, named after
// the statement and the field that holds it. An object that admits keys no field names, each a value
// of others, keeps them in a map.
func (m *mapper) structType(fields []Slot, others *Slot, at place) (string, error) {
	goName, err := m.fresh(m.query+nameSuffix(at.name), at.where)
	if err != nil {
		return "", err
	}
	// What the fields' types import, which an alias of another struct doesn't.
	imports := m.file.imports
	m.file.imports = map[string]bool{}
	defer func() { m.file.imports = imports }()
	var b, shape, members strings.Builder
	fmt.Fprintf(&b, "// %s is %s.\ntype %s struct {\n", goName, describe(at.where), goName)
	seen := map[string]string{}
	for _, f := range fields {
		if f.Pattern != nil {
			return "", fmt.Errorf("%s has a field for every key %q matches, which no Go struct field names", at.where, *f.Pattern)
		}
		field := exported(f.Name)
		if other, ok := seen[field]; ok {
			return "", fmt.Errorf("%s has the keys %q and %q, which are both the Go field %s", at.where, other, f.Name, field)
		}
		seen[field] = f.Name
		ft, err := m.slotType(f, at.inside(f.Name, fmt.Sprintf("%s's key %q", at.where, f.Name)))
		if err != nil {
			return "", err
		}
		leftOut, option := f.Optional && !f.Nullable, ""
		switch {
		case leftOut && at.param:
			option = "omitempty"
		case leftOut || !at.param && f.Optional:
			// A key a document leaves out: nil, and left out again where the row is written as JSON. An
			// empty array there is a value, and so is a null read as any JSON, whose bytes are there.
			option = "omitzero"
			if f.Nullable && ft != "json.RawMessage" {
				// One that may be null too says which it is: a patch clears a column by the one and keeps it by
				// the other.
				m.pkg.uses["JSONOptional"] = true
				ft = "JSONOptional[" + strings.TrimPrefix(ft, "*") + "]"
			}
		}
		tag, err := jsonTag(f.Name, option)
		if err != nil {
			return "", fmt.Errorf("%s: %w", at.where, err)
		}
		if leftOut && at.param {
			// A `?` member, not null with a default: nil leaves the key out, so the default applies. A
			// member that may be null is nil for NULL.
			if isSlice(ft) {
				// omitempty leaves out an empty slice too, which a row gives to mean an empty array.
				ft = "*" + ft
			}
		}
		if f.Comment != "" {
			b.WriteString(comment(f.Comment, "\t"))
		}
		fmt.Fprintf(&b, "\t%s %s %s\n", field, ft, tag)
		fmt.Fprintf(&shape, "%s %s %s\n", field, m.pkg.canonical(ft), tag)
		if at.member {
			fmt.Fprintf(&members, "\t\t%s,\n", m.member(f, ft, "r."+field, false))
		}
	}
	if others != nil {
		vt, err := m.slotType(*others, at.inside(others.Name, "each other key of "+at.where))
		if err != nil {
			return "", err
		}
		rest := "AdditionalProperties"
		for seen[rest] != "" {
			rest += "_"
		}
		fmt.Fprintf(&b, "\t// %s holds the keys the fields above don't name.\n\t%s map[string]%s `json:\"-\"`\n}\n", rest, rest, vt)
		fmt.Fprintf(&shape, "others %s\n", m.pkg.canonical(vt))
		// encoding/json alone drops such a key, or, matching names in any case, reads it into a field.
		fmt.Fprintf(&b, "\nfunc (o *%s) UnmarshalJSON(b []byte) error {\n\treturn reyloReadObject(b, &o.%s, map[string]any{\n", goName, rest)
		for _, f := range fields {
			fmt.Fprintf(&b, "\t\t%q: &o.%s,\n", f.Name, exported(f.Name))
		}
		fmt.Fprintf(&b, "\t})\n}\n\nfunc (o %s) MarshalJSON() ([]byte, error) {\n\ttype fields %s\n\treturn reyloWriteObject(fields(o), o.%s)\n}\n", goName, goName, rest)
		m.pkg.uses["reyloReadObject"], m.pkg.uses["reyloWriteObject"] = true, true
	} else {
		b.WriteString("}\n")
	}
	if at.member {
		fmt.Fprintf(&b, "\nfunc (r %s) reyloMembers() []reyloMember {\n\treturn []reyloMember{\n%s\t}\n}\n", goName, &members)
		shape.WriteString(m.pkg.canonical(members.String()))
		m.pkg.uses["reyloDocument"] = true
		if leaves := func(f Slot) bool { return f.Optional && !f.Nullable }; m.pkg.dialect == "mysql" && slices.ContainsFunc(fields, leaves) {
			fmt.Fprintf(&b, "\n// reyloAbsent is the row's members with none of their values, which say what it leaves out.\nfunc (r %s) reyloAbsent() []reyloMember {\n\treturn []reyloMember{\n", goName)
			for _, f := range fields {
				absent := ""
				if leaves(f) {
					absent = fmt.Sprintf(", absent: r.%s == nil", exported(f.Name))
				}
				fmt.Fprintf(&b, "\t\t{name: %q%s},\n", f.Name, absent)
			}
			b.WriteString("\t}\n}\n")
		}
	}
	decl := b.String()
	if first := m.pkg.share(at.name, shape.String(), goName); first != "" {
		decl = fmt.Sprintf("// %s is %s, the same type as %s.\ntype %[1]s = %[3]s\n", goName, describe(at.where), first)
	} else {
		maps.Copy(imports, m.file.imports)
	}
	m.file.decls = append(m.file.decls, decl)
	return goName, nil
}

// fresh is name, or name with a number after it where the statement, the database or the package's own
// code already declares name. A name another statement declares is an error: a number would go to
// whichever is read second, so that a new file would rename an old one's type.
func (m *mapper) fresh(name, where string) (string, error) {
	taken := func(name string) bool { _, ok := m.pkg.names[name]; return ok }
	if by := m.pkg.names[name]; by != m.file.source && strings.HasSuffix(by, ".sql") {
		return "", fmt.Errorf("%s would declare the Go type %s, which %s declares: rename one of the two files, or alias one of the columns", where, name, by)
	}
	if taken(name) {
		i := 2
		for taken(fmt.Sprintf("%s%d", name, i)) {
			i++
		}
		name = fmt.Sprintf("%s%d", name, i)
	}
	m.pkg.names[name] = m.file.source
	return name, nil
}

// asText says how a statement gives a value no Go type holds another way.
func (p *pkg) asText() string {
	switch p.dialect {
	case "mysql":
		return "convert it in the statement, as cast(x as char) for text or cast(x as unsigned) for a BIT"
	case "sqlserver":
		return "convert it in the statement, as cast(x as nvarchar(max))"
	}
	return "cast it to text in the statement"
}

// enumType is the Go type of an enum: a Postgres enum type, declared once per package in reylo.go and
// named after it, or the values one column allows (a MySQL ENUM, a CHECK's list, a constant),
// declared beside its statement and named after the statement and the column, which no other
// statement's names or the package's own code can take. A parameter and a column of one name with
// the same values share the type, so a value read goes back in as it is.
func (m *mapper) enumType(t *Type, at place) (string, error) {
	if m.pkg.target == pgx && t.Label != "" {
		goName := typeName(t)
		if e, ok := m.pkg.enums[goName]; ok {
			if e.label != t.Label {
				return "", fmt.Errorf("the enums %s and %s are both the Go type %s: read each from a package of its own", e.label, t.Label, goName)
			}
			// A statement may hold some of its values alone, as one with role = 'admin' does.
			for _, v := range t.Values {
				if !slices.ContainsFunc(e.values, func(o EnumValue) bool { return o.Value == v.Value }) {
					e.values = append(e.values, v)
				}
			}
			return goName, nil
		}
		if err := m.pkg.declare(goName, "the enum "+t.Label); err != nil {
			return "", err
		}
		m.pkg.enums[goName] = &enum{name: goName, label: t.Label, values: slices.Clone(t.Values)}
		return goName, nil
	}
	l := list{name: m.query + nameSuffix(at.name)}
	for _, v := range t.Values {
		l.values = append(l.values, v.Value)
	}
	slices.Sort(l.values)
	for _, other := range m.lists {
		if other.name == l.name && slices.Equal(other.values, l.values) {
			return other.goName, nil
		}
	}
	var err error
	if l.goName, err = m.fresh(l.name, at.where); err != nil {
		return "", err
	}
	m.lists = append(m.lists, l)
	first := m.pkg.share(at.name, strings.Join(l.values, "\x00"), l.goName)
	m.file.decls = append(m.file.decls, enumDecl(&enum{name: l.goName, first: first, values: t.Values}, m.pkg.names, m.file.source))
	return l.goName, nil
}

// quotedValues is an enum's values as Go strings, joined by commas.
func quotedValues(values []EnumValue) string {
	quoted := make([]string, len(values))
	for i, v := range values {
		quoted[i] = strconv.Quote(v.Value)
	}
	return strings.Join(quoted, ", ")
}

// enumDecl declares an enum's type and its constants, each a name by takes in names, the package's.
func enumDecl(e *enum, names map[string]string, by string) string {
	var b strings.Builder
	if e.label != "" {
		fmt.Fprintf(&b, "// %s is the database enum %s.\n", e.name, oneLine(e.label))
	} else {
		fmt.Fprintf(&b, "// %s is one of the values its column allows.\n", e.name)
	}
	if e.first != "" {
		fmt.Fprintf(&b, "// It is the same type as %s.\ntype %s = %s\n\nconst (\n", e.first, e.name, e.first)
	} else {
		fmt.Fprintf(&b, "type %s string\n\nconst (\n", e.name)
	}
	for _, v := range e.values {
		c := e.name + nameSuffix(v.Value)
		if v.Value == "" {
			c = e.name + "Empty"
		}
		for names[c] != "" {
			c += "_"
		}
		names[c] = by
		fmt.Fprintf(&b, "\t%s %s = %q\n", c, e.name, v.Value)
	}
	b.WriteString(")\n")
	return b.String()
}

// labelChecks declares, for each type whose labels reyloLabel or reyloLabels checks, the method it asks: here, since a
// type two statements share takes a method once.
func labelChecks(p *pkg) string {
	var b strings.Builder
	for _, name := range slices.Sorted(maps.Keys(p.labels)) {
		if len(p.labels[name]) == 0 {
			fmt.Fprintf(&b, "\n// known is true for any label: the database didn't say which there are.\nfunc (label %s) known() bool { return true }\n", name)
			continue
		}
		fmt.Fprintf(&b, "\nfunc (label %s) known() bool {\n\tswitch label {\n\tcase %s:\n\t\treturn true\n\t}\n\treturn false\n}\n", name, quotedValues(p.labels[name]))
	}
	return b.String()
}

func sortedEnums(p *pkg) []*enum {
	out := make([]*enum, 0, len(p.enums))
	for _, e := range p.enums {
		out = append(out, e)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].name < out[j].name })
	return out
}

// describe turns an error's name for a place into a doc comment's: column "profile" is the object
// in the column profile, and each element of parameter :users is each element of the parameter :users.
func describe(where string) string {
	where = strings.ReplaceAll(where, `"`, "")
	where = strings.Replace(where, "column ", "the column ", 1)
	where = oneLine(strings.Replace(where, "parameter ", "the parameter ", 1))
	if strings.HasPrefix(where, "each element of ") {
		return "each element of " + strings.TrimPrefix(where, "each element of ")
	}
	return "the object in " + where
}

// comment writes text as a Go comment, a line per line.
func comment(text, indent string) string {
	var b strings.Builder
	for _, line := range strings.Split(strings.TrimSpace(text), "\n") {
		line = strings.TrimRight(line, " \t")
		if line == "" {
			b.WriteString(indent + "//\n")
			continue
		}
		b.WriteString(indent + "// " + line + "\n")
	}
	return b.String()
}
