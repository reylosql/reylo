// reylo's own placeholder for the migrations `migrate` runs from a bundle (src/embedded-migrations.ts),
// beside this file, which every bundler adapter fills with the project's (src/embedded-module.ts).
// Matched by its real path, so that no file of the project's by that name is touched, and a reylo
// reached through a link (a workspace's, a lab's) is still found.
import { existsSync, realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";

const extension = import.meta.url.slice(import.meta.url.lastIndexOf("."));
const path = fileURLToPath(new URL(`./embedded-migrations${extension}`, import.meta.url));
const PLACEHOLDER = existsSync(path) ? realpathSync(path) : path;

/** Whether the module at `id`, a path that may carry a query, is reylo's placeholder. */
export function isPlaceholder(id: string): boolean {
  const file = id.replace(/[?#].*$/, "");
  return file.endsWith(`embedded-migrations${extension}`) && existsSync(file) && realpathSync(file) === PLACEHOLDER;
}
