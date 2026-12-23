type NodeProcess = { argv?: string[]; cwd(): string; getBuiltinModule?(id: string): { createRequire(from: string): (id: string) => unknown } | undefined };

/**
 * The app's own driver package, loaded on first use. It is required through Node's
 * `createRequire`, reached with `process.getBuiltinModule`
 * (Node 20.16 and Bun) rather than an import, so that a bundler finds nothing to resolve or warn
 * about in an app without it; from the app's entry script, then from its working directory.
 */
export function appPackage<T>(name: string, why: string): T {
  const proc = (globalThis as { process?: NodeProcess }).process;
  const createRequire = proc?.getBuiltinModule?.("node:module")?.createRequire;
  if (!proc || !createRequire) throw new TypeError(`${why}, which it loads through Node's process.getBuiltinModule, and this runtime has none.`);
  let failure: unknown;
  for (const from of [proc.argv?.[1], `${proc.cwd()}/`]) {
    if (!from) continue;
    try {
      return createRequire(from)(name) as T;
    } catch (e) {
      failure = e;
    }
  }
  throw new TypeError(`${why}, which it could not load (a server that is bundled keeps ${name} external, so that it loads from node_modules at run time): ${(failure as Error).message}`);
}
