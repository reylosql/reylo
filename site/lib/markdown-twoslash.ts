import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { blockId } from 'darjeeling/remark-sections';
import { builtContent } from './built-content.ts';

const QUERY_CACHE_DIR = path.resolve('node_modules/.cache/darjeeling/queries');
const FENCE = /^([ \t]*)```[^\n]*\n[\s\S]*?^\1```$/gm;
const TWOSLASH_QUERY = /^([ \t]*\/\/[ \t]*)\^\?[ \t]*$/;

export interface TwoslashMarkdownOptions {
  cacheDir?: string;
  strict?: boolean;
}

const isProdBuild = (): boolean => Boolean((import.meta as { env?: { PROD?: boolean } }).env?.PROD);

/** Remove hidden `<PageSchema>…</PageSchema>` DDL blocks from Markdown output. */
export const stripPageSchema = (text: string): string => text.replace(/<PageSchema>[\s\S]*?<\/PageSchema>\s*/g, '');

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
 * during `vite build`. Running after `stripPageSchema` / `expandInferenceCards` / `expandErrors` /
 * `previewInMarkdown` changes the file body that `blockId()` hashes and misses the cache for every
 * file that uses those components.
 */
export function expandTwoslashQueries(text: string, sourceFile: string, options: TwoslashMarkdownOptions = {}): string {
  if (!text.includes('^?')) return text;
  const cacheDir = options.cacheDir ?? QUERY_CACHE_DIR;
  const strict = options.strict ?? isProdBuild();
  return text.replace(FENCE, (full, indent: string, offset: number) => {
    const block = full.slice(indent.length);
    if (!/^```tsx?\b[^\n]*\btwoslash\b/.test(block)) return full;
    const unindented = indent ? block.replaceAll(`\n${indent}`, '\n') : block;
    const newline = unindented.indexOf('\n');
    const close = unindented.lastIndexOf('```');
    if (newline < 0 || close <= newline) return full;

    const open = unindented.slice(0, newline + 1);
    const body = unindented.slice(newline + 1, close);
    const cutStart = /^[\s\S]*?^\/\/ ---cut(?:-before)?---\n/m.exec(body);
    const visibleStart = cutStart ? cutStart[0].length : 0;
    const afterCut = body.slice(visibleStart);
    const cutEnd = /^\/\/ ---cut-after---\n[\s\S]*$/m.exec(afterCut);
    const visible = cutEnd ? afterCut.slice(0, cutEnd.index) : afterCut;
    const visibleLines = visible.split('\n');
    const queryCount = visibleLines.filter((line) => TWOSLASH_QUERY.test(line)).length;
    if (!queryCount) return full;

    const id = blockId(text, offset + indent.length, block);
    const cacheFile = path.join(cacheDir, `${id}.json`);
    if (!existsSync(cacheFile)) {
      if (strict) {
        throw new Error(`markdown: missing Twoslash query results for ${sourceFile} (block ${id})`);
      }
      return full;
    }
    const recorded = JSON.parse(readFileSync(cacheFile, 'utf8')) as Record<string, string[]>;
    const results = Object.entries(recorded);
    if (!results.length || !results.every(([, texts]) => texts.length === queryCount)) {
      if (strict) {
        throw new Error(`markdown: Twoslash query count mismatch for ${sourceFile} (block ${id}, expected ${queryCount})`);
      }
      return full;
    }

    let index = 0;
    const expandedVisible = visibleLines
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

    const suffix = cutEnd ? body.slice(visibleStart + cutEnd.index) : '';
    const rebuilt = `${open}${body.slice(0, visibleStart)}${expandedVisible}${suffix}\`\`\``;
    return indent
      ? rebuilt
          .split('\n')
          .map((line) => (line ? indent + line : line))
          .join('\n')
      : rebuilt;
  });
}

/**
 * Prepare a blog post's MDX source for `/blog/<slug>.md`: expand Twoslash queries on the intact
 * `builtContent` source first so `blockId()` matches Darjeeling's recorded cache, then remove
 * `<PageSchema>` blocks so hidden DDL stays out of the rendered Markdown.
 */
export function prepareBlogMarkdownSource(raw: string, sourceFile: string, options?: TwoslashMarkdownOptions): string {
  return stripPageSchema(expandTwoslashQueries(builtContent(raw), sourceFile, options));
}
