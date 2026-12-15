import type { Route } from 'darjeeling/route';
import newsreaderItalicLatin from '../../assets/fonts/newsreader-italic-latin.woff2?url';
import newsreaderLatin from '../../assets/fonts/newsreader-latin.woff2?url';
import { DeslopPage } from '@/components/deslop-page';
import { siteUrl } from '@/lib/layout.shared';

export const links: Route.LinksFunction = () => [
  { rel: 'preload', href: newsreaderLatin, as: 'font', type: 'font/woff2', crossOrigin: 'anonymous' },
  { rel: 'preload', href: newsreaderItalicLatin, as: 'font', type: 'font/woff2', crossOrigin: 'anonymous' },
];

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

const title = 'Database Deslop — Thirty-seven database rules for coding agents';
const description =
  'Thirty-seven database rules for coding agents. Postgres, MySQL, and SQLite. Pure Markdown.';
const ogImage = `${siteUrl}/og/deslop.png`;
const ogImageAlt =
  'Database Deslop — red-penned SQL proof flagging an unindexed foreign key, a redundant boolean flag, and a nullable unique constraint';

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
    { property: 'og:image', content: ogImage },
    { property: 'og:image:type', content: 'image/png' },
    { property: 'og:image:width', content: '1200' },
    { property: 'og:image:height', content: '630' },
    { property: 'og:image:alt', content: ogImageAlt },
    { name: 'twitter:card', content: 'summary_large_image' },
    { name: 'twitter:title', content: title },
    { name: 'twitter:description', content: description },
    { name: 'twitter:image', content: ogImage },
    { name: 'twitter:image:alt', content: ogImageAlt },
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
