import { existsSync, readFileSync, statSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { blockId, pageMarkdown } from 'darjeeling/remark-sections';
import { expandCompare } from './compare.ts';
import { allPageItems, contentSlugOf, docsUrl, siteUrl } from './layout.shared.tsx';
import { builtContent } from './built-content.ts';
import { expandInferenceCards } from './inference-card-markdown.ts';
import { PAGE_SECTIONS } from './page-sections.ts';
import { previewInMarkdown } from './preview-headings.ts';
import { expandErrors } from './sql-errors.ts';
import { REYLO_TWOSLASH_ENTRIES } from './twoslash.ts';
import { DATABASE_NAMES, DATABASES } from './typedefs.ts';

/** Each `<LinkCard>` inside `<LinkCards>` as a Markdown bullet link so `.md` and `/llms.txt` keep card links. */
function expandLinkCards(text: string): string {
  if (!text.includes('<LinkCard')) return text;
  return text
    .replace(/<LinkCard\b([^>]*?)\/>/g, (_, attrs: string) => {
      const title = /\btitle="([^"]+)"/.exec(attrs)?.[1];
      const href = /\bhref="([^"]+)"/.exec(attrs)?.[1];
      const desc = /\bdescription="([^"]+)"/.exec(attrs)?.[1];
      const badge = /\bbadge="([^"]+)"/.exec(attrs)?.[1];
      if (!title || !href) return '';
      return `- **[${title}](${href})**${badge ? ` (${badge.toLowerCase()})` : ''}${desc ? `: ${desc}` : ''}`;
    })
    .replace(/^[ \t]*<\/?LinkCards\b[^>]*>[ \t]*\n?/gm, '');
}

/** Each `<Step>` as a numbered list item, its name in bold and where it acts after it. */
function expandSteps(text: string): string {
  return text.replace(/<Steps>\n([\s\S]*?)<\/Steps>\n/g, (_, steps: string) => {
    let n = 0;
    return steps.replace(/<Step title="([^"]+)"(?: where="([^"]+)")?>\n+([\s\S]*?)\n+<\/Step>\n/g, (_m, title: string, where: string | undefined, body: string) => `${++n}. **${title}**${where ? ` (${where})` : ''}: ${body}\n`);
  });
}

/** A heading's right-aligned code (`<code className="dk-aside">`) as plain inline code. */
const expandAsides = (text: string): string => text.replace(/<code className="dk-aside">([^<]+)<\/code>/g, '`$1`');

/** An inline HTML link (such as a callout's CTA button) as a Markdown link, dropping decorative aria-hidden spans. */
const expandAnchors = (text: string): string =>
  text.replace(/<a\b[^>]*href="([^"]+)"[^>]*>([\s\S]*?)<\/a>/g, (_, href: string, inner: string) => {
    const label = inner.replace(/<span\b[^>]*aria-hidden="true"[^>]*>[\s\S]*?<\/span>/g, '').trim();
    return `[${label}](${href})`;
  });

/** Each `<TypeDef>` card with its `holds` values and per-database types, and `<TypeDefsSpec />` as the TypeScript spec. */
function expandTypeDefs(text: string): string {
  if (!text.includes('<TypeDef')) return text;
  let out = text.replace(/<TypeDef([^\n]*)>\n+([\s\S]*?)\n+<\/TypeDef>/g, (_, attrs: string, body: string) => {
    const holdsMatch = /\bholds=\{(\[[\s\S]*?\])\}/.exec(attrs);
    const typesMatch = /\btypes=\{(\{[\s\S]*?\})\}/.exec(attrs);
    const parts = [body.trim()];
    if (holdsMatch) {
      const holds = JSON.parse(holdsMatch[1]!) as string[];
      if (holds.length) parts.push(`Holds: ${holds.map((v) => `\`${v}\``).join(', ')}`);
    }
    if (typesMatch) {
      const types = JSON.parse(typesMatch[1]!) as Partial<Record<(typeof DATABASES)[number], string[]>>;
      const lines = DATABASES.filter((db) => types[db]?.length).map((db) => `- **${DATABASE_NAMES[db]}:** ${types[db]!.map((t) => (/^(?:an?|every|any) /.test(t) ? t : `\`${t}\``)).join(', ')}`);
      if (lines.length) parts.push(`Databases:\n\n${lines.join('\n')}`);
    }
    return parts.join('\n\n');
  });
  if (out.includes('<TypeDefsSpec />')) {
    const specDir = path.resolve(SITE_DIR, '..', 'spec');
    const schemaId = String(JSON.parse(readFileSync(path.join(specDir, 'typedefs.schema.json'), 'utf8')).$id);
    const spec = readFileSync(path.join(specDir, 'index.ts'), 'utf8')
      .replace(/^\/\/.*\n/gm, '')
      .replace(/^[ \t]*\/\*\*[\s\S]*?\*\/\n/gm, '')
      .replace(/\n{3,}/g, '\n\n')
      .trim();
    out = out.replace('<TypeDefsSpec />', `JSON Schema: ${schemaId}\n\nEvery type and field, as TypeScript, generated from the format's JSON Schema:\n\n\`\`\`ts\n${spec}\n\`\`\``);
  }
  return out;
}

/** Locate `site/` whether running unbundled (`site/lib/markdown.ts`, from any cwd) or bundled (`site/build/server/...`). */
function findSiteDir(): string {
  for (const start of [path.dirname(fileURLToPath(import.meta.url)), process.cwd()]) {
    let dir = path.resolve(start);
    for (;;) {
      if (existsSync(path.join(dir, 'content', 'docs'))) return dir;
      const parent = path.dirname(dir);
      if (parent === dir) break;
      dir = parent;
    }
  }
  return path.resolve(process.cwd());
}

const SITE_DIR = findSiteDir();
const QUERY_CACHE_DIR = path.join(SITE_DIR, 'node_modules', '.cache', 'darjeeling', 'queries');
const FENCE = /^([ \t]*)```[^\n]*\n[\s\S]*?^\1```$/gm;
const TWOSLASH_QUERY = /^([ \t]*\/\/[ \t]*)\^\?[ \t]*$/;

type TwoslashBlock = {
  id: string;
  open: string;
  body: string;
  visibleStart: number;
  visibleLines: string[];
  cutEndIndex: number | undefined;
  queryCount: number;
};

/** Parse a fenced `ts`/`tsx twoslash` block with visible `// ^?` queries, matching Darjeeling's `remark-sections`. */
function parseTwoslashBlock(text: string, full: string, indent: string, offset: number): TwoslashBlock | undefined {
  const block = full.slice(indent.length);
  if (!/^```tsx?\b[^\n]*\btwoslash\b/.test(block)) return undefined;
  const unindented = indent ? block.replaceAll(`\n${indent}`, '\n') : block;
  const newline = unindented.indexOf('\n');
  const close = unindented.lastIndexOf('```');
  if (newline < 0 || close <= newline) return undefined;

  const open = unindented.slice(0, newline + 1);
  const body = unindented.slice(newline + 1, close);
  const cutStart = /^[\s\S]*?^\/\/ ---cut(?:-before)?---\n/m.exec(body);
  const visibleStart = cutStart ? cutStart[0].length : 0;
  const afterCut = body.slice(visibleStart);
  const cutEnd = /^\/\/ ---cut-after---\n[\s\S]*$/m.exec(afterCut);
  const visible = cutEnd ? afterCut.slice(0, cutEnd.index) : afterCut;
  const visibleLines = visible.split('\n');
  const queryCount = visibleLines.filter((line) => TWOSLASH_QUERY.test(line)).length;
  if (!queryCount) return undefined;

  return {
    id: blockId(text, offset + indent.length, block),
    open,
    body,
    visibleStart,
    visibleLines,
    cutEndIndex: cutEnd ? visibleStart + cutEnd.index : undefined,
    queryCount,
  };
}

/** The source `.mdx` files for a docs content slug (`''` for `index.mdx`), in display order. */
export function docsSourceFiles(contentSlug: string): string[] {
  const own = `${contentSlug || 'index'}.mdx`;
  return [path.join(SITE_DIR, 'content', 'docs', own), ...(PAGE_SECTIONS[own] ?? []).map((name) => path.join(SITE_DIR, 'content', 'sections', name))];
}

/** Walk relative `.ts` imports of `entries` under `root`, matching Darjeeling's `mountPackage`. */
function mountedPackageFiles(root: string, entries: readonly string[]): string[] {
  const seen = new Set<string>();
  const out = [path.join(root, 'package.json')];
  const pending = [...entries];
  for (let rel = pending.pop(); rel; rel = pending.pop()) {
    if (seen.has(rel)) continue;
    seen.add(rel);
    const full = path.join(root, rel);
    if (!existsSync(full)) continue;
    out.push(full);
    const text = readFileSync(full, 'utf8');
    for (const [, spec] of text.matchAll(/^(?:import|export)\b[^;]*?\sfrom\s+["'](\.{1,2}\/[^"']+\.ts)["']/gm)) {
      pending.push(path.posix.join(path.posix.dirname(rel), spec));
    }
  }
  return out;
}

/**
 * Inspect every `ts`/`tsx twoslash` block with visible `// ^?` queries across `hrefs` (`/docs...`):
 * returns expected answered-query counts per href and any cache entries missing or older than the
 * Twoslash inputs (captured type tables, mounted `reylo` package sources, and site config).
 */
export function inspectTwoslashCache(hrefs: readonly string[]): { missing: string[]; expectedByHref: Map<string, number> } {
  const inputs = [
    path.join(SITE_DIR, 'lib', 'sql-modules.json'),
    path.join(SITE_DIR, 'lib', 'sql-errors.json'),
    path.join(SITE_DIR, 'lib', 'twoslash.ts'),
    path.join(SITE_DIR, 'lib', 'remark-mapper.ts'),
    path.join(SITE_DIR, 'package.json'),
    path.join(SITE_DIR, 'bun.lock'),
    ...mountedPackageFiles(path.resolve(SITE_DIR, '..'), REYLO_TWOSLASH_ENTRIES),
  ];
  const inputMtime = Math.max(...inputs.filter((f) => existsSync(f)).map((f) => statSync(f).mtimeMs), 0);
  const missing: string[] = [];
  const expectedByHref = new Map<string, number>();

  for (const href of hrefs) {
    let expected = 0;
    for (const file of docsSourceFiles(contentSlugOf(href))) {
      const text = builtContent(readFileSync(file, 'utf8').replace(/\r\n/g, '\n'));
      for (const m of text.matchAll(FENCE)) {
        const parsed = parseTwoslashBlock(text, m[0]!, m[1]!, m.index!);
        if (!parsed) continue;
        expected += parsed.queryCount;
        const cacheFile = path.join(QUERY_CACHE_DIR, `${parsed.id}.json`);
        if (!existsSync(cacheFile) || statSync(cacheFile).mtimeMs < inputMtime) {
          missing.push(`${href} (${path.relative(SITE_DIR, file)} -> ${parsed.id})`);
        }
      }
    }
    if (expected) expectedByHref.set(href, expected);
  }
  return { missing, expectedByHref };
}

/** Format a Twoslash `// ^?` query answer identically to Darjeeling's `remark-sections`. */
function formatTwoslashAnswer(lead: string, shown: [string, string][]): string {
  const indent = lead.match(/^[ \t]*/)?.[0] ?? '';
  const under = `${indent}//${' '.repeat(lead.length - indent.length + 1)}`;
  const lines = shown.flatMap(([variant, text]) => (shown.length > 1 && variant ? `${variant}: ${text}` : text).split('\n'));
  return [`${lead}^? ${lines[0]}`, ...lines.slice(1).map((line) => `${under}${line}`)].join('\n');
}

/**
 * Fill recorded Twoslash `// ^?` query results into `ts`/`tsx twoslash` blocks on the pre-expansion
 * `builtContent` source, where `blockId()` matches what Darjeeling's `remarkQueryBlocks` recorded
 * during `vite build`. Running after `expandInferenceCards` / `expandErrors` / `previewInMarkdown`
 * changes the file body and misses the cache for every file that uses those components.
 */
function expandTwoslashQueries(text: string): string {
  if (!text.includes('^?')) return text;
  return text.replace(FENCE, (full, indent: string, offset: number) => {
    const parsed = parseTwoslashBlock(text, full, indent, offset);
    if (!parsed) return full;

    const cacheFile = path.join(QUERY_CACHE_DIR, `${parsed.id}.json`);
    if (!existsSync(cacheFile)) return full;
    const recorded = JSON.parse(readFileSync(cacheFile, 'utf8')) as Record<string, string[]>;
    const results = Object.entries(recorded);
    if (!results.length || !results.every(([, texts]) => texts.length === parsed.queryCount)) return full;

    let index = 0;
    const expandedVisible = parsed.visibleLines
      .map((line) => {
        const lead = line.match(TWOSLASH_QUERY)?.[1];
        if (lead === undefined) return line;
        const i = index++;
        const shown = new Map<string, string[]>();
        for (const [variant, texts] of results) shown.set(texts[i]!, [...(shown.get(texts[i]!) ?? []), variant]);
        return formatTwoslashAnswer(
          lead,
          [...shown].map(([ans, variants]) => [variants.filter(Boolean).join(', '), ans]),
        );
      })
      .join('\n');

    const suffix = parsed.cutEndIndex === undefined ? '' : parsed.body.slice(parsed.cutEndIndex);
    const rebuilt = `${parsed.open}${parsed.body.slice(0, parsed.visibleStart)}${expandedVisible}${suffix}\`\`\``;
    return indent
      ? rebuilt
          .split('\n')
          .map((line) => (line ? indent + line : line))
          .join('\n')
      : rebuilt;
  });
}

/**
 * A page of content/docs as Markdown, by its slug ('' for the main page): its files in order (a
 * page's sections are lib/page-sections.ts'), read as each heading's copy button reads its section, under
 * its title and description, with each link made absolute (Darjeeling's pageMarkdown). Each page's
 * is written to build/client/docs.md (or build/client/docs/<slug>.md) by app/routes/markdown.ts, which
 * vercel.json serves at the page's own address to an agent that asks for Markdown, and
 * /llms.txt is all of them (app/routes/llms.ts). Each file is read as the site builds it (lib/built-content.ts).
 */
export async function markdownOf(slug: string): Promise<string> {
  const files = docsSourceFiles(slug);
  // Expand Twoslash `^?` answers on the pre-expansion `builtContent` text first (while `blockId()`
  // matches Darjeeling's cache), then expand inference cards, error examples, comparison tables,
  // and TypeDefs cards.
  const sources = (await Promise.all(files.map((file) => readFile(file, 'utf8')))).map((text) => previewInMarkdown(expandTypeDefs(expandLinkCards(expandAnchors(expandAsides(expandSteps(expandCompare(expandErrors(expandInferenceCards(expandTwoslashQueries(builtContent(text.replace(/\r\n/g, '\n')))))))))))));
  const page = docsUrl(slug ? `/${slug}` : '/');
  // A preview page, whose title carries its pill on the page, says so in its title here.
  const entry = allPageItems().find((item) => item.href === page);
  const badge = entry && 'badge' in entry ? entry.badge : undefined;
  const markdown = await pageMarkdown(sources, { site: siteUrl, page });
  return badge ? markdown.replace(/^# (.+)$/m, `# $1 (${badge.toLowerCase()})`) : markdown;
}

/** A blog post of content/blog as Markdown, at /blog/<slug>.md, with its date and release link. */
export async function blogMarkdownOf(slug: string, meta?: { date: string; release?: { tag: string; url: string } }): Promise<string> {
  const raw = (await readFile(path.join(SITE_DIR, 'content', 'blog', `${slug}.mdx`), 'utf8')).replace(/\r\n/g, '\n');
  const expanded = expandAnchors(expandAsides(expandSteps(expandCompare(expandTwoslashQueries(builtContent(raw))))));
  const rendered = (await pageMarkdown([expanded], { site: siteUrl, page: `/blog/${slug}` }))
    .replace(/^# "([^"\n]+)"$/m, '# $1')
    .replace(/^> "([^"\n]+)"$/m, '> $1');
  if (!meta) return rendered;
  const byline = `Published ${meta.date}${meta.release ? ` · [${meta.release.tag} on GitHub](${meta.release.url})` : ''}`;
  return rendered.replace(/^(# [^\n]+\n\n> [^\n]+\n)/, `$1\n${byline}\n`);
}

/** The blog index as Markdown, at /blog.md, listing each post newest first with its .md URL. */
export function blogIndexMarkdown(posts: readonly { slug: string; title: string; description: string; date: string }[]): string {
  const lines = [
    '# Reylo Blog',
    '',
    '> What each release of Reylo changed.',
    '',
    ...posts.map((p) => `- [${p.title}](${siteUrl}/blog/${p.slug}.md) (${p.date}): ${p.description}`),
    '',
  ];
  return lines.join('\n');
}
