#!/usr/bin/env node
// The `reylo` command: the native `reylo` binary (src/native.ts finds it), run with this process's
// arguments, standard streams and exit code, but for `reylo play`, the playground's server
// (src/play.ts), and `reylo generate typescript` (src/generate.ts), which render each statement's
// types as TypeScript and so run here.
//
// npm's `bin` must name a file in the package itself, so this file stands between the command and
// the binary. It waits for the binary rather than replacing itself, which Node cannot do: a signal
// that ends this process (Ctrl-C, a container's stop) is passed on to the binary, and the binary's
// own end is this process's, a signal's as 128 and its number, as a shell reports it.
import { spawn, type ChildProcess } from "node:child_process";
import { constants } from "node:os";
import { nativeBinary } from "./native.ts";

const args = process.argv.slice(2);

/**
 * Extracts the remaining arguments when `reylo generate` selects only the built-in `typescript`
 * generator via `-g typescript` / `--generator typescript` (with no `-- <command>` or other `-g`).
 * Any malformed or multi-generator invocation falls through to the binary for uniform error reporting.
 */
function typescriptGeneratorArgs(genArgs: string[]): string[] | undefined {
  const stop = genArgs.indexOf("--");
  if (stop !== -1) return undefined;
  const rest: string[] = [];
  let matched = false;
  for (let i = 0; i < genArgs.length; i++) {
    const a = genArgs[i]!;
    if (a === "--out" || a === "-o" || a === "--url") {
      rest.push(a);
      if (i + 1 < genArgs.length) rest.push(genArgs[++i]!);
      continue;
    }
    if (a === "-g" || a === "--generator") {
      if (genArgs[i + 1] === "typescript" && !matched) {
        matched = true;
        i++;
        continue;
      }
      return undefined;
    }
    if (a === "-g=typescript" || a === "--generator=typescript") {
      if (matched) return undefined;
      matched = true;
      continue;
    }
    if (a.startsWith("-g=") || a.startsWith("--generator=")) return undefined;
    rest.push(a);
  }
  return matched ? rest : undefined;
}

const tsArgs = args[0] === "generate" ? typescriptGeneratorArgs(args.slice(1)) : undefined;

if (args[0] === "play") {
  const { play } = await import("./play.ts");
  process.exitCode = await play(args.slice(1));
} else if (tsArgs !== undefined) {
  const { generateTypescript } = await import("./generate.ts");
  process.exitCode = await generateTypescript(tsArgs);
} else {
  let binary: string;
  try {
    binary = nativeBinary();
  } catch (e) {
    console.error(`reylo: ${(e as Error).message}`);
    process.exit(1);
  }
  // The handlers go in before the binary starts: once it can answer, a signal has to reach it, rather
  // than end this process and leave it running. A handler runs on a later turn of the event loop, by
  // which time `child` is set.
  let child: ChildProcess;
  const forward = (signal: NodeJS.Signals) => {
    if (child.exitCode === null && child.signalCode === null) child.kill(signal);
  };
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) process.on(signal, forward);
  // The package pins the binary's version itself, so the binary runs as it is, even in a Rust
  // project whose Cargo.lock locks the reylo crate at another (engine/cli/src/matched.rs).
  child = spawn(binary, args, { stdio: "inherit", windowsHide: true, env: { ...process.env, REYLO_VERSION_MATCHED: "1", REYLO_NODE: process.execPath } });
  child.on("error", (e) => {
    console.error(`reylo: cannot start ${binary}: ${e.message}`);
    process.exit(1);
  });
  child.on("exit", (code, signal) => process.exit(signal ? 128 + (constants.signals[signal] ?? 0) : (code ?? 1)));
}
