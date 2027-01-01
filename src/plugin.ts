// `definePlugin`, which the root module exports: a lint rule, a code generator or any other program
// `reylo run` starts, handed the project's analysis from standard input. The root is in every app's
// bundle, so nothing here imports a `node:` module, and `process` is touched only when it is called.
import type { Analysis } from "./project-analysis.ts";
import { isCompatibleVersion } from "./version-range.ts";
import { REYLO_VERSION } from "./version.ts";

// Globals of every runtime a plugin runs on, typed here rather than through the DOM lib or Node's,
// which a project that type-checks Reylo's sources need not have.
type Process = { stdin: AsyncIterable<Uint8Array> & { isTTY?: boolean }; exitCode?: number };
type Host = { process: Process; console: { error(value: unknown): void }; TextDecoder: new () => { decode(bytes: Uint8Array, options: { stream: boolean }): string } };
const host = (): Host => globalThis as unknown as Host;

/** What ends a plugin whose input it can't run on, once `refuse` has said why. */
class Refused extends Error {}

/** Says why, as the input is read, so that a program of several plugins says it once. */
function refuse(message: string): never {
  host().console.error(message);
  throw new Refused(message);
}

/** Read once, since a program may define several plugins, and standard input gives its text to one reader. */
let analysis: Promise<Analysis> | undefined;

async function read(): Promise<Analysis> {
  const { stdin } = host().process;
  const decoder = new (host().TextDecoder)();
  let text = "";
  // Started by hand in a terminal, nothing is coming.
  if (!stdin.isTTY) for await (const chunk of stdin) text += decoder.decode(chunk, { stream: true });
  let input: Partial<Analysis> | null = null;
  try {
    input = JSON.parse(text) as Partial<Analysis> | null;
  } catch {}
  // `reylo generate` sends a JSON-RPC request, which holds neither.
  if (!input?.schema || !input.queries) refuse("✗ A plugin gets its input from reylo run\n  Run it with:\n    reylo run -- node <file>");
  if (!isCompatibleVersion(String(input.version))) refuse(`✗ This plugin uses reylo ${REYLO_VERSION}, and reylo ${input.version} ran it\n  Install one version for both`);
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
 *     if (table.kind === "table" && !table.primary_key) {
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
 * The program's exit code is the command's, and what the function returns is ignored. An error it
 * throws is printed, and exits with 1.
 */
export async function definePlugin(plugin: (analysis: Analysis) => unknown): Promise<void> {
  try {
    await plugin(await (analysis ??= read()));
  } catch (e) {
    if (!(e instanceof Refused)) host().console.error(e);
    host().process.exitCode = 1;
  }
}
