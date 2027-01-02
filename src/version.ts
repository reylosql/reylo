// The installed `reylo` package version, resolved statically from `package.json` so bundlers
// inline Reylo's own version rather than reading a downstream package's manifest at run time.
// `scripts/build.ts` enforces that `package.json`, `Cargo.toml` (`[workspace.package].version`),
// and `go/internal/engine/engine.go` (`Version`) always hold the same version, and writes the
// literal into `dist/reylo/src/version.js`.
import pkg from "../package.json" with { type: "json" };

/** The version of this `reylo` package. */
export const REYLO_VERSION: string = /* @__PURE__ */ (() => pkg.version)();
