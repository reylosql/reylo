// Regression check for blog Markdown rendering when a post combines `<PageSchema>` and Twoslash
// `// ^?` queries. `blockId()` hashes the entire trimmed body, so `<PageSchema>` either above or
// below a queried fence must stay intact during query expansion and be removed only afterwards.
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { blockId, pageMarkdown } from 'darjeeling/remark-sections';
import { builtContent } from '../lib/built-content.ts';
import { prepareBlogMarkdownSource } from '../lib/markdown-twoslash.ts';

process.chdir(fileURLToPath(new URL('..', import.meta.url)));

const cacheDir = mkdtempSync(path.join(tmpdir(), 'reylo-blog-md-'));

try {
  const schema = [
    '<PageSchema>',
    '',
    '```sql file="schema.sql" dialect="postgres"',
    'create table widgets (',
    '  id serial primary key,',
    '  label text not null',
    ');',
    '```',
    '',
    '</PageSchema>',
  ].join('\n');

  const queryBlock = [
    '```ts twoslash title="main.ts"',
    'const row = { id: 1, label: "sprocket" };',
    '//    ^?',
    '```',
  ].join('\n');

  const answer = 'const row: { id: number; label: string }';

  const fixtures = [
    {
      name: 'schema-above',
      source: [
        '---',
        'title: "Synthetic Above"',
        'description: "Synthetic fixture with PageSchema above Twoslash."',
        'date: 2026-01-01',
        '---',
        '',
        schema,
        '',
        'Intro paragraph.',
        '',
        queryBlock,
        '',
      ].join('\n'),
    },
    {
      name: 'schema-below',
      source: [
        '---',
        'title: "Synthetic Below"',
        'description: "Synthetic fixture with PageSchema below Twoslash."',
        'date: 2026-01-01',
        '---',
        '',
        'Intro paragraph.',
        '',
        queryBlock,
        '',
        schema,
        '',
      ].join('\n'),
    },
  ];

  for (const fixture of fixtures) {
    const built = builtContent(fixture.source);
    const offset = built.indexOf(queryBlock);
    assert.ok(offset >= 0, `${fixture.name}: query block not found`);
    const id = blockId(built, offset, queryBlock);
    writeFileSync(path.join(cacheDir, `${id}.json`), JSON.stringify({ '': [answer] }));

    const prepared = prepareBlogMarkdownSource(fixture.source, `content/blog/${fixture.name}.mdx`, { cacheDir, strict: true });
    const rendered = pageMarkdown([prepared], { site: 'https://reylo.dev', page: `/blog/${fixture.name}` });

    assert.ok(rendered.includes(`//    ^? ${answer}`), `${fixture.name}: missing expanded Twoslash answer`);
    assert.ok(!rendered.includes('<PageSchema>'), `${fixture.name}: leaked PageSchema tag`);
    assert.ok(!rendered.includes('create table widgets'), `${fixture.name}: leaked hidden DDL`);
  }

  const emptyCacheDir = mkdtempSync(path.join(tmpdir(), 'reylo-blog-md-empty-'));
  try {
    assert.throws(
      () => prepareBlogMarkdownSource(fixtures[0].source, 'content/blog/missing.mdx', { cacheDir: emptyCacheDir, strict: true }),
      /missing Twoslash query results/,
    );
  } finally {
    rmSync(emptyCacheDir, { recursive: true, force: true });
  }

  console.log(`check-blog-markdown: ${fixtures.length} fixtures passed (above + below PageSchema + strict miss)`);
} finally {
  rmSync(cacheDir, { recursive: true, force: true });
}
