// An unlisted page (lib/rust-content.ts) is named nowhere in the built site but in its own files, which ask search
// engines not to index it: in no list of pages, no search index, and no other page's data.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { unlistedPage } from '../lib/rust-content.ts';

const built = fileURLToPath(new URL('../build/client/', import.meta.url));
const slugs = readdirSync(new URL('../content/docs/', import.meta.url)).filter((name) => name.endsWith('.mdx')).map((name) => name.slice(0, -4)).filter(unlistedPage);
const files = readdirSync(built, { recursive: true }).map(String).filter((name) => /\.(?:html|json|md|txt|xml)$/.test(name));
for (const slug of slugs) {
  const own = new RegExp(`(?:^|/)docs/${slug}(?:/|\\.)`);
  const named = new RegExp(`docs/${slug}(?![\\w-])|"${slug}\\.mdx`);
  assert.match(readFileSync(`${built}docs/${slug}/index.html`, 'utf8'), /<meta name="robots" content="noindex/, `/docs/${slug} is unlisted, and search engines may index it`);
  const naming = files.filter((name) => !own.test(name) && named.test(readFileSync(built + name, 'utf8')));
  assert.deepEqual(naming, [], `/docs/${slug} is unlisted, and these name it`);
}
console.log(`check-unlisted: ${slugs.length ? slugs.map((slug) => `/docs/${slug}`).join(' and ') : 'no page'} unlisted, and named by no other`);
