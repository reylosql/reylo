// The installed `reylo` package version, read once from its own `package.json`.
// `scripts/build.ts` enforces that `package.json`, `Cargo.toml` (`[workspace.package].version`),
// and `go/internal/engine/engine.go` (`Version`) always hold the same version.
import { readFileSync } from "node:fs";

/** The version of this `reylo` package, read from its own `package.json`. */
export const REYLO_VERSION: string = (() => {
  for (const at of ["../package.json", "./package.json"]) {
    try {
      const version = (JSON.parse(readFileSync(new URL(at, import.meta.url), "utf8")) as { version?: unknown }).version;
      if (typeof version === "string") return version;
    } catch {}
  }
  throw new Error("reylo cannot find the package.json of its own package");
})();
