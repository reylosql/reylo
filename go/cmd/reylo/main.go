// Command reylo runs Reylo in a Go module. `reylo generate go` writes each .sql file's Go code, and
// every other command runs the reylo engine binary of this module's version.
//
// Pin it in go.mod and run it through the go command:
//
//	go get -tool github.com/reylosql/reylo/go/cmd/reylo
//	go tool reylo generate go ./...
package main

import (
	"fmt"
	"os"

	"github.com/reylosql/reylo/go/internal/engine"
	"github.com/reylosql/reylo/go/internal/gen"
)

func main() {
	args := os.Args[1:]
	if len(args) >= 2 && args[0] == "generate" && args[1] == "go" {
		os.Exit(gen.Main(args[2:], os.Stdout, os.Stderr))
	}
	code, err := engine.Run(args)
	if err != nil {
		fmt.Fprintln(os.Stderr, "reylo:", err)
		os.Exit(2)
	}
	os.Exit(code)
}
