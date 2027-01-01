// `definePlugin`, which the root module exports: a lint rule, a code generator or any other program
// `reylo run` starts, handed the project's analysis from standard input. The root is in every app's
// bundle, so nothing here imports a `node:` module, and `process` is touched only when it is called.
import type { Analysis } from "./project-analysis.ts";
import { isCompatibleVersion } from "./version-range.ts";
import { REYLO_VERSION } from "./version.ts";

type Host = { stdin: AsyncIterable<Uint8Array> & { isTTY?: boolean }; exitCode?: number };

/** Input a plugin can't run on, whose message alone is printed: where it was thrown helps nobody. */
class Refused extends Error {}

/** Read once, since a program may define several plugins, and standard input gives its text to one reader. */
let analysis: Promise<Analysis> | undefined;

async function read(stdin: Host["stdin"]): Promise<Analysis> {
  const decoder = new TextDecoder();
  let text = "";
  // Started by hand in a terminal, nothing is coming.
  if (!stdin.isTTY) for await (const chunk of stdin) text += decoder.decode(chunk, { stream: true });
  let input: Partial<Analysis> | null = null;
  try {
    input = JSON.parse(text) as Partial<Analysis> | null;
  } catch {}
  // `reylo generate` sends a JSON-RPC request, which holds neither.
  if (!input?.schema || !input.queries) throw new Refused("A plugin gets its input from reylo run\n  To run it:\n    reylo run -- node <file>");
  if (!isCompatibleVersion(String(input.version))) throw new Refused(`This plugin uses reylo ${REYLO_VERSION}, and reylo ${input.version} ran it: install one version for both`);
  return input as Analysis;
}

/**
 * Defines a plugin: a lint rule, a code generator, or any other program that reads a project's
 * schema and queries. `reylo run` starts it and hands it both, analyzed.
 *
 * ```ts
 * import { definePlugin } from "reylo";
 *
 * definePlugin(({ schema }) => {
 *   for (const table of schema.tables) {
 *     if (!table.primary_key) {
 *       console.error(`${table.name} has no primary key`);
 *       process.exitCode = 1;
 *     }
 *   }
 * });
 * ```
 *
 * ```sh
 * reylo run -- node scripts/lint.ts
 * ```
 *
 * The program's exit code is the command's. An error the function throws is printed, and exits with 1.
 */
export async function definePlugin(plugin: (analysis: Analysis) => void | Promise<void>): Promise<void> {
  const host = (globalThis as unknown as { process: Host }).process;
  try {
    await plugin(await (analysis ??= read(host.stdin)));
  } catch (e) {
    console.error(e instanceof Refused ? e.message : e);
    host.exitCode = 1;
  }
}
