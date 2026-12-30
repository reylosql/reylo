import { readdirSync } from 'node:fs';
import path from 'node:path';
import type { DocsTwoslashOptions } from 'darjeeling/mdx';

// Twoslash runs TypeScript's JavaScript API (6.0, from Darjeeling), which cannot run a
// content mapper. So a `ts twoslash` block carries, as a hidden file, the module reylo's mapper
// returns for the `.sql` block it imports (`get_user.d.sql.ts`, which `./get_user.sql` resolves to
// under allowArbitraryExtensions; lib/remark-mapper.ts puts it there from lib/sql-modules.json),
// and the `reylo` package that module imports is mounted from the repository's own source: the
// hovers show the real `Query` type and its docs. Darjeeling's Twoslash (`darjeeling/mdx`) adds
// the cache on disk, the `// @hover:` directive and the trimmed documentation.

/** Where the type arguments that open at `at` end, past their `>`; an arrow's `>` closes none. */
function argumentsEnd(text: string, at: number): number {
  let depth = 0;
  for (let i = at; i < text.length; i++) {
    if (text[i] === '<') depth++;
    else if (text[i] === '>' && text[i - 1] !== '=' && --depth === 0) return i + 1;
  }
  return text.length;
}

/**
 * A method's hover without the types it repeats: `Runner<…>.run<…>(query: Query<…>, params: …)`
 * reads as `run(query: Query, params: …)`. The query's own hover shows its types, and repeating
 * them made the popup of every call scroll.
 */
function shortened(info: string): string {
  const owner = /^(?:Query|Runner|Transaction|SyncTransaction|Batches|Streams|Watches)(?=[<.])/.exec(info)?.[0];
  const end = owner === undefined ? 0 : info[owner.length] === '<' ? argumentsEnd(info, owner.length) : owner.length;
  if (owner === undefined || info[end] !== '.') return info;
  const text = info.slice(end + 1), own = /^\w+(?=<)/.exec(text);
  let out = own ? own[0] + text.slice(argumentsEnd(text, own[0].length)) : text;
  for (let at = 0, m; (m = /\b(?:Bound)?Query(?=<)/.exec(out.slice(at))); ) {
    const name = at + m.index + m[0].length;
    out = out.slice(0, name) + out.slice(argumentsEnd(out, name));
    at = name;
  }
  return out;
}

/** Twoslash's options for Reylo's page; scripts and tests reach Twoslash through these too. */
export function reyloTwoslash(): DocsTwoslashOptions {
  // The build runs in site/; the reylo package is the repository root above it.
  const repo = path.resolve(process.cwd(), '..');
  const adapters = readdirSync(path.join(repo, 'src/adapters')).map((file) => `src/adapters/${file}`);
  return {
    // Reylo's own clients and each driver's entry point too, and `reylo/effect` and `reylo/clauses`, which the examples import.
    packages: [{ name: 'reylo', root: repo, entries: ['src/index.ts', 'src/clauses.ts', 'src/effect.ts', 'src/postgres.ts', 'src/mysql.ts', 'src/sqlite.ts', ...adapters] }],
    compilerOptions: {
      // `process.env` and node:sqlite in the examples; @types/node is a dev dependency of the
      // site. A block that uses Bun or Cloudflare D1 references their types itself
      // (lib/remark-mapper.ts adds the reference), so no other block sees their globals.
      types: ['node'],
      // `import getUser from "./get_user.sql"` resolves to the hidden `get_user.d.sql.ts`.
      allowArbitraryExtensions: true,
      // The drivers' declarations are not the page's to check: Bun's and Cloudflare's globals
      // overlap Node's and the DOM's.
      skipLibCheck: true,
      // The examples of a Drizzle database are checked on its latest release. Its own Postgres
      // driver is only in the 1.0 release candidates, installed beside it as `drizzle-orm-1`.
      paths: { 'drizzle-orm/postgres/client': [path.join(process.cwd(), 'node_modules/drizzle-orm-1/postgres/client/dist/index.d.ts')] },
    },
    processHoverInfo: shortened,
  };
}
