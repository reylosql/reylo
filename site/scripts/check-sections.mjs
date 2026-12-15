// Exercise the deployed handler from the repository root, not Vite's preview server in site/.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

process.chdir(fileURLToPath(new URL('../../', import.meta.url)));
const { GET } = await import('../api/sections.mjs');
const pages = JSON.parse(readFileSync(new URL('../build/sections.json', import.meta.url), 'utf8'));
let count = 0;
for (const [path, cards] of Object.entries(pages)) {
  for (const [section, tags] of Object.entries(cards)) {
    const url = new URL('https://reylo.dev/api/sections');
    url.searchParams.set('doc', path);
    url.searchParams.set('section', section);
    const response = await GET(new Request(url));
    assert.equal(response.status, 200, url.href);
    const html = await response.text();
    assert.equal(html.match(/<meta property="og:image" content="([^"]+)"/)?.[1], tags['og:image'], url.href);
    count++;
  }
}
assert.ok(count, 'No section previews generated');
console.log(`check-sections: ${count} section previews served`);
