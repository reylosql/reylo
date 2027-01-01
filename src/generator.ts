// Helper and TypeScript types for third-party Reylo code generators (`reylo/generator`).
//
// A generator is a script `reylo run` starts, with the project's analysis as one JSON object on
// standard input. `reylo generate`, the command's first name, sends the same object in a one-shot
// NDJSON JSON-RPC 2.0 request and reads a reply, so a generator written with `defineGenerator` runs
// under both:
//
//   import { writeFileSync } from "node:fs";
//   import { defineGenerator } from "reylo/generator";
//
//   defineGenerator(({ schema, queries }) => {
//     writeFileSync("src/generated.ts", render(schema, queries));
//     return { files: ["src/generated.ts"] };
//   });
//
// `defineGenerator` redirects `console.log` (and other stdout-writing console methods) to stderr
// so stray logs never corrupt the JSON-RPC stream on stdout.
import { Console } from "node:console";
import { createInterface } from "node:readline";
import type { Readable, Writable } from "node:stream";
import type { Analysis } from "./project-analysis.ts";
import { REYLO_VERSION } from "./version.ts";

export type * from "../spec/index.ts";
export type * from "./project-analysis.ts";
export { REYLO_VERSION };

const SEMVER = /^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

function parseSemver(value: string): [number, number, number] | undefined {
  const match = SEMVER.exec(value);
  if (!match) return undefined;
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

/**
 * Checks a received Reylo package version against `expected` (defaults to the installed
 * `REYLO_VERSION`), matching `0.minor` before 1.0 and `major` from 1.0 onward. Descriptor fields
 * may still change within that range.
 */
export function isCompatibleVersion(received: string, expected: string = REYLO_VERSION): boolean {
  const got = parseSemver(received);
  const want = parseSemver(expected);
  if (!got || !want) return false;
  return want[0] === 0 ? got[0] === 0 && got[1] === want[1] : got[0] === want[0];
}

function expectedVersionRange(expected: string): string {
  const want = parseSemver(expected);
  if (!want) return expected;
  return want[0] === 0 ? `0.${want[1]}.x` : `${want[0]}.x`;
}

/** The `params` object sent in a JSON-RPC 2.0 `generate` request, by `reylo generate`. */
export type GenerateParams = Analysis;

/** The optional `result` returned from a generator handler. */
export interface GenerateResult {
  /** Paths written (relative to the generator's working directory, or absolute), printed by `reylo generate`. */
  files?: string[];
  /** Non-fatal warnings printed by `reylo generate`. */
  warnings?: string[];
}

export type GeneratorHandler = (params: GenerateParams) => void | GenerateResult | Promise<void | GenerateResult>;

interface RpcRequest {
  jsonrpc?: string;
  id?: number | string | null;
  method?: string;
  params?: unknown;
}

function writeLine(output: Writable, payload: unknown): Promise<void> {
  return new Promise((resolve, reject) => {
    output.write(`${JSON.stringify(payload)}\n`, "utf8", (err) => (err ? reject(err) : resolve()));
  });
}

/**
 * Serves one or more NDJSON JSON-RPC 2.0 `generate` requests from `input`, writing responses to
 * `output`. Useful for testing a generator handler against in-memory streams.
 */
export async function runGenerator(handler: GeneratorHandler, input: Readable, output: Writable): Promise<void> {
  await serve(handler, input, output);
}

/** Serves each line of `input`, and gives how many there were. */
async function serve(handler: GeneratorHandler, input: Readable, output: Writable): Promise<number> {
  let lines = 0;
  const rl = createInterface({ input, crlfDelay: Infinity });
  for await (const rawLine of rl) {
    const line = rawLine.trim();
    if (!line) continue;
    lines++;
    let parsed: unknown;
    try {
      parsed = JSON.parse(line);
    } catch (err) {
      await writeLine(output, {
        jsonrpc: "2.0",
        id: null,
        error: { code: -32700, message: `Parse error: ${err instanceof Error ? err.message : String(err)}` },
      });
      continue;
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      await writeLine(output, {
        jsonrpc: "2.0",
        id: null,
        error: { code: -32600, message: "Invalid Request: expected a JSON object" },
      });
      continue;
    }
    const request = parsed as RpcRequest;
    if (request.jsonrpc === undefined && request.method === undefined && "schema" in parsed && "queries" in parsed) {
      await runScript(handler, parsed as Analysis, output);
      continue;
    }
    const id = request.id;
    if (request.jsonrpc !== "2.0") {
      await writeLine(output, {
        jsonrpc: "2.0",
        id: id ?? null,
        error: { code: -32600, message: `Invalid Request: expected jsonrpc "2.0"` },
      });
      continue;
    }
    if (request.method === "generate") {
      const params = request.params as { version?: unknown } | null | undefined;
      const version = params && typeof params === "object" && !Array.isArray(params) ? params.version : undefined;
      if (typeof version !== "string" || !isCompatibleVersion(version, REYLO_VERSION)) {
        if (id !== undefined) {
          await writeLine(output, {
            jsonrpc: "2.0",
            id,
            error: {
              code: -32602,
              message: `Unsupported generator protocol version: ${JSON.stringify(version)} (expected ${expectedVersionRange(REYLO_VERSION)}, matching reylo ${REYLO_VERSION})`,
            },
          });
        }
        continue;
      }
      try {
        const result = (await handler(request.params as GenerateParams)) ?? {};
        if (id !== undefined) {
          await writeLine(output, { jsonrpc: "2.0", id, result });
        }
      } catch (err) {
        if (id !== undefined) {
          await writeLine(output, {
            jsonrpc: "2.0",
            id,
            error: { code: -32000, message: err instanceof Error ? err.message : String(err) },
          });
        }
      }
    } else if (id !== undefined) {
      await writeLine(output, {
        jsonrpc: "2.0",
        id,
        error: { code: -32601, message: `Method not found: ${String(request.method)}` },
      });
    }
  }
  return lines;
}

/**
 * Runs the handler on the analysis `reylo run` hands a script as it is, where nothing reads a reply:
 * the files it wrote are printed for whoever ran it, and what it throws is the script's failure.
 */
async function runScript(handler: GeneratorHandler, analysis: Analysis, output: Writable): Promise<void> {
  if (!isCompatibleVersion(analysis.version, REYLO_VERSION)) {
    throw new Error(`This generator uses reylo ${REYLO_VERSION}, and reylo ${analysis.version} ran it: install one version for both`);
  }
  const { files = [], warnings = [] } = (await handler(analysis)) ?? {};
  for (const warning of warnings) console.warn(`! ${warning}`);
  for (const file of files) await new Promise<void>((resolve, reject) => output.write(`✓ Wrote ${file}\n`, "utf8", (e) => (e ? reject(e) : resolve())));
}

/**
 * Runs a code generator under `reylo run`, and under `reylo generate`, which speaks JSON-RPC.
 *
 * Redirects stdout-writing `console` methods (`log`, `info`, `debug`, `dir`, `table`, etc.) to
 * `process.stderr` so user logs never corrupt the JSON-RPC stream on `process.stdout`, then runs
 * `handler` for each incoming `generate` request until `process.stdin` closes. Under `reylo run`, an
 * error the handler throws is printed, and the process exits with 1.
 */
export async function defineGenerator(handler: GeneratorHandler): Promise<void> {
  const stderrConsole = new Console(process.stderr, process.stderr);
  const methods = [
    "log",
    "info",
    "debug",
    "dir",
    "dirxml",
    "table",
    "trace",
    "assert",
    "count",
    "countReset",
    "group",
    "groupCollapsed",
    "groupEnd",
    "time",
    "timeEnd",
    "timeLog",
  ] as const;
  for (const method of methods) {
    (console as unknown as Record<string, unknown>)[method] = stderrConsole[method].bind(stderrConsole);
  }
  try {
    // Another program may have read the input first, as the command before it in one shell line.
    if ((await serve(handler, process.stdin, process.stdout)) === 0) throw new Error("This generator was handed no input: run it with reylo run, a script of its own");
  } catch (e) {
    console.error(e instanceof Error ? e.message : String(e));
    process.exitCode = 1;
  }
}
