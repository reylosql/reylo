// The Postgres engine (site/.playground/, the component jco transpiled, lib/live/engine-dir.ts) over
// jco's preview2-shim, in the worker and at build time alike: the playground answers the engine's
// needs from PGlite itself (lib/live/pg-io.ts), so only the component's `call` and `rust` run, and
// the shim, its browser build in the reader's tab, opens nothing.
import { WASIShim } from '@bytecodealliance/preview2-shim/instantiation';
import { EngineCore, type Analysis, type Instantiate } from '../../../src/engine-core.ts';
// jco's output carries no declarations: src/engine-core.ts types it.
import * as component from '../../.playground/engine.js';

/** A statement's Rust types as the docs show them (`Query { … }` and what `.run()` returns), or why `#[reylo::query]` types none. */
export type RustTypes = { params: string; returns: string } | { error: string };

/** The engine, and where its component has one (a release built before it has none), its printer of an analysis's Rust types. */
export type LiveEngine = { core: EngineCore; rust?: (analysis: Analysis) => RustTypes };

/** The engine over its compiled core modules, by the names jco gave them (engine.core.wasm, engine.core2.wasm, …). */
export function instantiateEngine(modules: Record<string, WebAssembly.Module>): LiveEngine {
  const exports = (component as { instantiate: Instantiate }).instantiate((name) => modules[name], new WASIShim().getImportObject());
  const core = new EngineCore((request) => exports.call(request));
  const print = exports.rust?.bind(exports);
  if (!print) return { core };
  return {
    core,
    rust(analysis) {
      try {
        const { params, returns } = print(JSON.stringify(analysis));
        return { params, returns };
      } catch (e) {
        // jco throws a `result`'s error as a ComponentError, whose `payload` is the string itself;
        // anything else is the component failing, which the statement's analysis reports.
        if (e instanceof Error && 'payload' in e) return { error: String(e.payload) };
        throw e;
      }
    },
  };
}
