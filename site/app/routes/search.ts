import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { sections } from 'collections/server';
import { searchIndex } from 'darjeeling/search';
import { builtContent } from '@/lib/built-content';
import { allPageItems, docsUrl } from '@/lib/layout.shared';
import { PAGE_SECTIONS } from '@/lib/page-sections';
import { source } from '@/lib/source';

const sectionByPath = new Map(sections.map((entry) => [entry.info.path.split(/\/|\\/).filter(Boolean).join('/'), entry]));

function slugFromHref(href: string): string | undefined {
  if (href === '/docs') return '';
  if (href.startsWith('/docs/reylo/')) return `reylo-${href.slice('/docs/reylo/'.length)}`;
  if (href.startsWith('/docs/migrate/')) return `migrate-${href.slice('/docs/migrate/'.length)}`;
  if (href.startsWith('/docs/')) return href.slice('/docs/'.length);
  return undefined;
}

/**
 * Static full-text search index at `/search.json`, built once across every listed docs page in
 * sidebar reading order (including multi-section pages from `PAGE_SECTIONS`).
 */
export async function loader() {
  const seen = new Set<string>();
  const ordered = allPageItems()
    .map((item) => slugFromHref(item.href))
    .filter((slug): slug is string => {
      if (slug === undefined || seen.has(slug)) return false;
      seen.add(slug);
      return true;
    });

  const pages = (
    await Promise.all(
      ordered.map(async (slug) => {
        const page = source.getPage(slug ? [slug] : []);
        if (!page) return null;
        const extra = PAGE_SECTIONS[page.path] ?? [];
        const rawFiles = [
          path.resolve('content/docs', page.path),
          ...extra.map((name) => path.resolve('content/sections', name)),
        ];
        const sources = (await Promise.all(rawFiles.map((file) => readFile(file, 'utf8')))).map((raw) =>
          builtContent(raw).replace(/<PageSchema>[\s\S]*?<\/PageSchema>\s*/g, ''),
        );
        const toc = [
          ...page.data.toc,
          ...extra.flatMap((name) => sectionByPath.get(name)?.toc ?? []),
        ];
        return {
          url: docsUrl(page.url),
          title: page.data.title ?? '',
          description: page.data.description,
          source: sources,
          toc,
        };
      }),
    )
  ).filter((p): p is NonNullable<typeof p> => p !== null);

  return Response.json(searchIndex(pages));
}
