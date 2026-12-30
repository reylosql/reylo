// Command reylo runs Reylo in a Go module. `reylo generate go-pgx`, `reylo generate go-sql` and
// `reylo generate go-clickhouse` write each .sql file's Go code, and every other command runs the
// reylo engine binary of this module's version.
//
// Pin it in go.mod and run it through the go command:
//
//	go get -tool github.com/reylosql/reylo/go/cmd/reylo
//	go tool reylo generate go-pgx ./...
package main

import (
	"fmt"
	"os"
	"slices"

	"github.com/reylosql/reylo/go/internal/engine"
	"github.com/reylosql/reylo/go/internal/gen"
)

func main() {
	args := os.Args[1:]
	// A Go generator named anywhere after generate, its flags before it or after: the rest is reylo's.
	if len(args) >= 2 && args[0] == "generate" {
		for i, a := range args[1:] {
			if slices.Contains(gen.Targets, a) {
				rest := append(slices.Clone(args[1:i+1]), args[i+2:]...)
				os.Exit(gen.Main(a, rest, os.Stdout, os.Stderr))
			}
		}
	}
	code, err := engine.Run(args)
	if err != nil {
		fmt.Fprintln(os.Stderr, "reylo:", err)
		os.Exit(2)
	}
	os.Exit(code)
}
