import { existsSync } from "node:fs";
import { isMainThread } from "node:worker_threads";
import { stamp } from "./file-stamp.ts";

/** File versions, never file contents, observed while building a module. */
export type BuildInputs = Map<string, string | undefined>;
const memberships = new WeakMap<BuildInputs, Map<() => boolean, () => boolean>>();
const conflicts = new WeakSet<BuildInputs>();
const environments = new WeakMap<object, NodeJS.ProcessEnv>();

export function snapshotEnvironment(input: NodeJS.ProcessEnv, insensitive: boolean): NodeJS.ProcessEnv {
  let env = { ...input };
  if (insensitive) {
    const values = new Map(Object.entries(env).map(([name, value]) => [name.toUpperCase(), value]));
    env = new Proxy(env, { get(target, key, receiver) {
      return typeof key === "string" ? values.get(key.toUpperCase()) : Reflect.get(target, key, receiver);
    } });
  }
  return env;
}

/** Each bounded build resolves every module against the same process environment. */
export function buildEnvironment(build: object | undefined): NodeJS.ProcessEnv {
  if (!build) return process.env;
  let env = environments.get(build);
  if (!env) {
    // Node's main-thread process.env is case-insensitive on Windows. Keep that
    // behavior for lookups without changing the spelling passed to child shells.
    env = snapshotEnvironment(process.env, process.platform === "win32" && isMainThread);
    environments.set(build, env);
  }
  return env;
}

/** Keep both reads meaningful: a path changing between them invalidates the snapshot. */
export function observeVersion(inputs: BuildInputs, path: string, version: string | undefined): void {
  if (inputs.has(path)) {
    if (inputs.get(path) !== version) conflicts.add(inputs);
  } else inputs.set(path, version);
}

/** A shared workspace snapshot is checked once for all the modules that read it. */
export function observeMembership(inputs: BuildInputs, check: () => boolean, finalCheck = check): void {
  let checks = memberships.get(inputs);
  if (!checks) memberships.set(inputs, (checks = new Map()));
  checks.set(check, finalCheck);
}

// Most ownership candidates are absent. As in selectorStamp, avoid requesting
// a full bigint stat for an absent path.
function version(path: string): string | undefined {
  return existsSync(path) ? stamp(path)?.version : undefined;
}

export function observe(inputs: BuildInputs | undefined, path: string): void {
  if (inputs) observeVersion(inputs, path, version(path));
}

export function current(inputs: BuildInputs): boolean {
  if (conflicts.has(inputs)) return false;
  for (const [path, before] of inputs) if (version(path) !== before) return false;
  return true;
}

let discovering: { inputs: BuildInputs; paths: string[]; resolve: () => void }[] = [];
export function observeBatch(inputs: BuildInputs, paths: string[]): Promise<void> {
  return new Promise((resolve) => {
    discovering.push({ inputs, paths, resolve });
    if (discovering.length !== 1) return;
    setImmediate(() => {
      const batch = discovering;
      discovering = [];
      const versions = new Map<string, string | undefined>();
      for (const item of batch) for (const path of item.paths) {
        if (!versions.has(path)) versions.set(path, version(path));
      }
      for (const item of batch) {
        for (const path of item.paths) observeVersion(item.inputs, path, versions.get(path));
        item.resolve();
      }
    });
  });
}

// Concurrent loads often share a large workspace. Sample each path once after their
// emissions, rather than statting the whole workspace for every SQL file.
let pending: { inputs: BuildInputs; resolve: (current: boolean) => void }[] = [];
export function currentBatch(inputs: BuildInputs): Promise<boolean> {
  return new Promise((resolve) => {
    pending.push({ inputs, resolve });
    if (pending.length !== 1) return;
    setImmediate(() => {
      const batch = pending;
      pending = [];
      const versions = new Map<string, string | undefined>();
      const checks = new Map<() => boolean, boolean>();
      for (const item of batch) for (const check of memberships.get(item.inputs)?.keys() ?? []) {
        if (!checks.has(check)) checks.set(check, check());
      }
      for (const item of batch) for (const path of item.inputs.keys()) {
        if (!versions.has(path)) versions.set(path, version(path));
      }
      for (const item of batch) {
        item.resolve(!conflicts.has(item.inputs) && [...item.inputs].every(([path, version]) => versions.get(path) === version)
          && [...memberships.get(item.inputs)?.keys() ?? []].every((check) => checks.get(check)));
      }
    });
  });
}

const builds = new WeakMap<object, { inputs: BuildInputs; checks: Set<() => boolean>; changed: boolean }>();

export function invalidateBuild(build: object | undefined): void {
  if (!build) return;
  let state = builds.get(build);
  if (!state) builds.set(build, (state = { inputs: new Map(), checks: new Set(), changed: false }));
  state.changed = true;
}

/** Commit one accepted module's inputs without replacing an earlier module's observations. */
export function accept(build: object | undefined, inputs: BuildInputs): boolean {
  if (!build) return true;
  let state = builds.get(build);
  if (!state) builds.set(build, (state = { inputs: new Map(), checks: new Set(), changed: false }));
  if (conflicts.has(inputs)) { state.changed = true; return false; }
  const prior = state.inputs;
  for (const [path, version] of inputs) if (prior.has(path) && prior.get(path) !== version) {
    state.changed = true;
    return false;
  }
  for (const [path, version] of inputs) prior.set(path, version);
  for (const check of memberships.get(inputs)?.values() ?? []) state.checks.add(check);
  return true;
}

/** Validate the accepted modules once more at the host's build boundary. */
export function finishBuild(build: object): boolean {
  const state = builds.get(build);
  return !state || (!state.changed && [...state.checks].every((check) => check()) && current(state.inputs));
}
