// Command reylo runs Reylo in a Go module. `reylo generate:go` writes each .sql file's Go code, and every
// other command runs the reylo engine binary of this module's version.
//
// Pin it in go.mod and run it through the go command:
//
//	go get -tool github.com/reylosql/reylo/go/cmd/reylo
//	go tool reylo generate:go ./...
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
	if len(args) > 0 && args[0] == gen.Command {
		os.Exit(gen.Main(args[1:], os.Stdout, os.Stderr))
	}
	if len(args) > 1 && args[0] == "generate" && (slices.Contains(args, "go-pgx") || slices.Contains(args, "go-sql")) {
		fmt.Fprintln(os.Stderr, "reylo generate: go-pgx and go-sql are now reylo generate:go, which picks the driver by the database (reylo generate:go --help)")
		os.Exit(2)
	}
	code, err := engine.Run(args)
	if err != nil {
		fmt.Fprintln(os.Stderr, "reylo:", err)
		os.Exit(2)
	}
	os.Exit(code)
}
