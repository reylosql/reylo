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
  const watch = (add = this.addDependency) => (path: string) => {
    const name = relative(base, canonical(path));
    if (isAbsolute(name) || name === ".." || name.startsWith(".." + sep)) return;
    // Turbopack compares paths against its own spelling of the root.
    const target = join(root, name);
    // A project marker can itself be a directory (reylo/migrations). A file watch
    // would make Turbopack read it as a file, even if it also has a context watch.
    let directory;
    try {
      directory = statSync(target, { throwIfNoEntry: false })?.isDirectory();
    } catch {
      return;
    }
    if (directory) this.addContextDependency?.(target);
    else add.call(this, target);
  };
  loader.call({
    resourcePath: this.resourcePath,
    rootContext: root,
    ...(this._compilation && { _compilation: this._compilation }),
    async: () => this.async(),
    cacheable: (flag) => this.cacheable?.(flag),
    emitWarning: (warning) => this.emitWarning?.(warning),
    addDependency: watch(),
    addMissingDependency: watch(this.addMissingDependency),
    addContextDependency: watch(this.addContextDependency),
  }, source, map);
}
