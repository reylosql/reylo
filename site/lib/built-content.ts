import { readFileSync } from 'node:fs';
import path from 'node:path';
import type { Plugin } from 'vite';
import { fillSamples } from './analyze-samples.ts';
import { rustContent } from './rust-content.ts';

let version: string | undefined;

/** Reylo's version: the root package.json's, which on the branch reylo.dev serves is the release the docs describe. Read when a file first names it. */
const reyloVersion = (): string => (version ??= (JSON.parse(readFileSync(path.resolve('..', 'package.json'), 'utf8')) as { version: string }).version);

/**
 * A file of content/ as the site builds it: its Rust content kept or left out (lib/rust-content.ts),
 * and each `{{version}}` written as Reylo's version, so that an example pinning one, such as an
 * image's tag, pins the release the docs describe, and each `{{reylo analyze …}}` as what the command
 * prints (lib/analyze-samples.ts). Every reader of content/ reads it through this.
 */
export const builtContent = (source: string): string => fillSamples(rustContent(source.replace(/\r\n/g, '\n')).replaceAll('{{version}}', reyloVersion));

const DRAFT_STUB = '---\ntitle: ""\ndescription: ""\ndate: "1970-01-01"\ndraft: true\n---\n';

const isDraftBlogSource = (id: string, source: string): boolean => {
  if (!/\/content\/blog\/[^/]+\.mdx(\?|$)/.test(id)) return false;
  const match = /^---\r?\n([\s\S]*?)\r?\n---/.exec(source);
  return !!match && /^draft:\s*true(?:\s|$)/m.test(match[1]!);
};

/**
 * Every file of content/ through builtContent before Darjeeling compiles it, which reads the code
 * Vite hands it: its own transform is ordered `pre` too, so this plugin goes first in the list.
 * Draft blog posts (`draft: true`) are replaced with an empty stub in production builds unless
 * `REYLO_SHOW_DRAFTS=1` is set, so zero draft prose or uncaptured SQL enters the production bundle.
 */
export function builtContentPlugin(includeDrafts = false): Plugin {
  return {
    name: 'reylo:built-content',
    enforce: 'pre',
    transform: {
      order: 'pre',
      filter: { id: /\/content\/.*\.mdx(\?|$)/ },
      handler(code, id) {
        if (!includeDrafts && isDraftBlogSource(id, code)) {
          return { code: DRAFT_STUB, map: null };
        }
        const out = builtContent(code);
        return out === code ? null : { code: out, map: null };
      },
    },
  };
}
