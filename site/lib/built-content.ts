import { readFileSync } from 'node:fs';
import path from 'node:path';
import type { Plugin } from 'vite';
import { rustContent } from './rust-content.ts';

let version: string | undefined;

/** Reylo's version: the root package.json's, which on the branch reylo.dev serves is the release the docs describe. Read when a file first names it. */
const reyloVersion = (): string => (version ??= (JSON.parse(readFileSync(path.resolve('..', 'package.json'), 'utf8')) as { version: string }).version);

/**
 * A file of content/ as the site builds it: its Rust content kept or left out (lib/rust-content.ts),
 * and each `{{version}}` written as Reylo's version, so that an example pinning one, such as an
 * image's tag, pins the release the docs describe. Every reader of content/ reads it through this.
 */
export const builtContent = (source: string): string => rustContent(source).replaceAll('{{version}}', reyloVersion);

/**
 * Every file of content/ through builtContent before Darjeeling compiles it, which reads the code
 * Vite hands it: its own transform is ordered `pre` too, so this plugin goes first in the list.
 */
export function builtContentPlugin(): Plugin {
  return {
    name: 'reylo:built-content',
    enforce: 'pre',
    transform: {
      order: 'pre',
      filter: { id: /\/content\/.*\.mdx(\?|$)/ },
      handler(code) {
        const out = builtContent(code);
        return out === code ? null : { code: out, map: null };
      },
    },
  };
}
