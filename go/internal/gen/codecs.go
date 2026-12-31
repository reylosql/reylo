package gen

import (
	"fmt"
	"path"
	"slices"
	"strings"
)

// Codecs are the Go types go.codecs in the project file gives a family of values, each its import path
// and its name, as `go doc` takes it. A family left out is empty and keeps its default. The engine
// checks each is one its family takes (GoCodecs in engine/core/src/codecs.rs).
type Codecs struct {
	Decimal  string `json:"decimal"`
	UUID     string `json:"uuid"`
	Date     string `json:"date"`
	Time     string `json:"time"`
	Datetime string `json:"datetime"`
	Instant  string `json:"instant"`
	Duration string `json:"duration"`
	Inet     string `json:"inet"`
	Vector   string `json:"vector"`
	Geometry string `json:"geometry"`

	// Nested is allow_nested_arrays: a Postgres array is read and written with its dimensions.
	Nested bool `json:"-"`
}

const (
	pgtypePath = "github.com/jackc/pgx/v5/pgtype"
	googleUUID = "github.com/google/uuid"
	civilPath  = "cloud.google.com/go/civil"
	shopspring = "github.com/shopspring/decimal.Decimal"
	pgvector   = "github.com/pgvector/pgvector-go"
	goGeom     = "github.com/twpayne/go-geom"
)

// packageNames are the names of the packages whose import path ends in another.
var packageNames = map[string]string{pgvector: "pgvector", goGeom: "geom"}

// check refuses a type the generator t can't write: pgx's own on database/sql, and pgvector-go's.
func (c Codecs) check(t target) error {
	for _, f := range []struct{ family, typ string }{
		{"decimal", c.Decimal}, {"uuid", c.UUID}, {"date", c.Date}, {"time", c.Time},
		{"datetime", c.Datetime}, {"instant", c.Instant}, {"duration", c.Duration}, {"inet", c.Inet}, {"vector", c.Vector},
	} {
		if t != pgx && (strings.HasPrefix(f.typ, pgtypePath+".") || strings.HasPrefix(f.typ, pgvector+".")) {
			return fmt.Errorf("go.codecs.%s is %s in the project file, which is for Postgres alone: delete it for this database's default", f.family, f.typ)
		}
		if t == chLib && f.typ == "net/netip.Prefix" {
			return fmt.Errorf("go.codecs.inet is net/netip.Prefix in the project file, and ClickHouse's addresses have no prefix: delete it, and each is a netip.Addr")
		}
	}
	return nil
}

// codec is the Go type of a value of t, its import path and its name, where t's family has a choice
// of them, or "" where it has none.
func (p *pkg) codec(t *Type) string {
	choice := func(named, onPgx, onSQL string) string {
		switch {
		case named != "":
			return named
		case p.target == pgx:
			return onPgx
		}
		return onSQL
	}
	kind := t.Kind
	if p.money(t) {
		kind = "decimal"
	}
	switch kind {
	case "decimal":
		// Exact on both, with infinity and NaN where the database holds them: on database/sql, the number
		// as the database writes it, which it reads back the same way.
		return choice(p.codecs.Decimal, pgtypePath+".Numeric", "string")
	case "uuid":
		return choice(p.codecs.UUID, googleUUID+".UUID", googleUUID+".UUID")
	case "date":
		return choice(p.codecs.Date, "time.Time", "time.Time")
	case "time":
		if t.Offset {
			// A time that keeps its offset, which neither pgx nor Go has a type for: its text.
			return "string"
		}
		return choice(p.codecs.Time, pgtypePath+".Time", "string")
	case "datetime":
		return choice(p.codecs.Datetime, "time.Time", "time.Time")
	case "zoned_datetime":
		// Its offset too.
		return "time.Time"
	case "instant":
		if p.dialect == "mysql" {
			// A TIMESTAMP, which MySQL describes a parameter for as a DATETIME.
			return choice(p.codecs.Datetime, "", "time.Time")
		}
		return choice(p.codecs.Instant, "time.Time", "time.Time")
	case "duration":
		// Exact on pgx: months, days and microseconds apart, since a month has no fixed length. MySQL's
		// TIME has neither.
		return choice(p.codecs.Duration, pgtypePath+".Interval", "time.Duration")
	case "geometry":
		// As the database sends it, which it reads back the same.
		return choice(p.codecs.Geometry, "[]byte", "[]byte")
	}
	if p.target == pgx && t.network() == "inet" {
		// An address and its prefix length, IPv4 or IPv6: pgx's own choice for both.
		return choice(p.codecs.Inet, "net/netip.Prefix", "")
	}
	if p.target == pgx && t.network() == "cidr" {
		return "net/netip.Prefix"
	}
	return ""
}

// money says whether t is Postgres's money, a decimal its server writes in the session's locale.
func (p *pkg) money(t *Type) bool { return p.target == pgx && t.Kind == "opaque" && t.Label == "money" }

// holdsMoney says whether s holds money at any depth.
func (p *pkg) holdsMoney(s Slot) bool {
	t := s.Type
	return t != nil && (p.money(t) || t.Subtype != nil && p.holdsMoney(Slot{Type: t.Subtype}) || slices.ContainsFunc(t.Fields, p.holdsMoney) || t.Element != nil && p.holdsMoney(*t.Element))
}

// named is a type's name in the file's code, from its import path and its name, the import taken.
func (f *file) named(codec string) string {
	from, name := splitType(codec)
	if from == "" {
		return name
	}
	f.imports[from], f.known[from] = true, true
	if p := packageNames[from]; p != "" {
		return p + "." + name
	}
	return path.Base(from) + "." + name
}

// splitType is a type's import path, "" for one Go declares itself, and its name.
func splitType(codec string) (from, name string) {
	i := strings.LastIndex(codec, ".")
	if i < 0 {
		return "", codec
	}
	return codec[:i], codec[i+1:]
}
