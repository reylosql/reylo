import type { Route } from 'darjeeling/route';
import { DeslopPage } from '@/components/deslop-page';
import { siteUrl } from '@/lib/layout.shared';

export async function loader() {
  const [{ loadDeslopIndex }, { highlightDeslopExamples }] = await Promise.all([
    import('@/lib/deslop-loader'),
    import('@/lib/deslop-highlight'),
  ]);
  const index = loadDeslopIndex();
  const examples = await highlightDeslopExamples();
  return {
    version: index.version,
    categories: index.categories,
    skillMarkdown: index.skillMarkdown,
    examples,
  };
}

const title = 'Database Deslop — 33 SQL, migration, and ORM rules for coding agents';
const description =
  '33 rules that keep coding agents from writing broken schemas, unsafe migrations, and ORM slop — across Postgres, MySQL, and SQLite. 100% pure Markdown, zero runtime code.';

export function meta(): Route.MetaDescriptors {
  const url = `${siteUrl}/deslop`;
  return [
    { title },
    { name: 'description', content: description },
    { tagName: 'link', rel: 'canonical', href: url },
    { tagName: 'link', rel: 'alternate', type: 'text/markdown', href: `${siteUrl}/deslop.md` },
    { property: 'og:title', content: title },
    { property: 'og:description', content: description },
    { property: 'og:url', content: url },
    { property: 'og:site_name', content: 'Database Deslop' },
    { property: 'og:type', content: 'article' },
    { name: 'twitter:card', content: 'summary' },
    { name: 'twitter:title', content: title },
    { name: 'twitter:description', content: description },
  ];
}

export default function Deslop({ loaderData }: Route.ComponentProps<typeof loader>) {
  return (
    <DeslopPage
      version={loaderData.version}
      categories={loaderData.categories}
      skillMarkdown={loaderData.skillMarkdown}
      examples={loaderData.examples}
    />
  );
}
