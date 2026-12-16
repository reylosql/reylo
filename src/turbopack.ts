import { statSync } from "node:fs";
import { isAbsolute, join, relative, sep } from "node:path";
import { canonical } from "./file-stamp.ts";
import loader from "./webpack.ts";

type Context = ThisParameterType<typeof loader>;

// Unlike webpack and Rspack, Turbopack rejects even a missing dependency above its root.
// Keep discovery intact and scope only the watches, for SQL and embedded migrations alike.
export default function turbopack(this: Context, source: string, map?: unknown): void {
  const root = this.rootContext ?? process.cwd();
  const base = canonical(root);
  // Turbopack compares paths against its own spelling of the root.
  function inRoot(from: string, path: string) {
    const name = relative(from, path);
    if (isAbsolute(name) || name === ".." || name.startsWith(".." + sep)) return;
    return join(root, name);
  }
  const watch = (add = this.addDependency) => (path: string) => {
    const target = inRoot(base, canonical(path));
    if (!target) return;
    // A project marker can itself be a directory (reylo/migrations). A file watch
    // would make Turbopack read it as a file, even if it also has a context watch.
    let directory;
    try {
      directory = statSync(target, { throwIfNoEntry: false })?.isDirectory();
    } catch {
      return;
    }
    const register = directory ? this.addContextDependency : add;
    register?.call(this, target);
    // Editing the target and replacing the link are different events.
    const link = inRoot(root, path) ?? inRoot(base, path);
    if (link && link !== target) register?.call(this, link);
  };
  loader.call({
    resourcePath: this.resourcePath,
    rootContext: root,
    ...(this._compilation && { _compilation: this._compilation }),
    async: () => this.async(),
    cacheable: (flag) => this.cacheable?.(flag),
    emitWarning: (warning) => this.emitWarning?.(warning),
    getOptions: () => this.getOptions?.(),
    addDependency: watch(),
    addMissingDependency: watch(this.addMissingDependency),
    addContextDependency: watch(this.addContextDependency),
  }, source, map);
}
