import type { Route } from 'darjeeling/route';
import newsreaderItalicLatin from '../../assets/fonts/newsreader-italic-latin.woff2?url';
import newsreaderLatin from '../../assets/fonts/newsreader-latin.woff2?url';
import { DeslopPackPage } from '@/components/deslop-pack-page';
import { siteUrl } from '@/lib/layout.shared';

export const links: Route.LinksFunction = () => [
  { rel: 'preload', href: newsreaderLatin, as: 'font', type: 'font/woff2', crossOrigin: 'anonymous' },
  { rel: 'preload', href: newsreaderItalicLatin, as: 'font', type: 'font/woff2', crossOrigin: 'anonymous' },
];

export async function loader({ params }: Route.LoaderArgs) {
  const slug = params.slug ?? '';
  const { loadPackPage } = await import('@/lib/deslop-loader');
  const data = await loadPackPage(slug);
  if (!data) throw new Response('Not found', { status: 404 });
  return { data };
}

const ogImage = `${siteUrl}/og/deslop.png`;
const ogImageAlt =
  'Database Deslop — red-penned SQL proof flagging an unindexed foreign key, a redundant boolean flag, and a nullable unique constraint';

export function meta({ loaderData }: Route.MetaArgs<typeof loader>): Route.MetaDescriptors {
  if (!loaderData) return [];
  const { data } = loaderData;
  const url = `${siteUrl}/deslop/${data.pack.slug}`;
  const title = `${data.plainTitle} — Database Deslop`;
  const description = `${data.pack.label} audit & design checklist for coding agents (${data.pack.scope}). Pure Markdown stack pack from Database Deslop.`;
  return [
    { title },
    { name: 'description', content: description },
    { tagName: 'link', rel: 'canonical', href: url },
    { tagName: 'link', rel: 'alternate', type: 'text/markdown', href: `${siteUrl}/deslop/${data.pack.slug}.md` },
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

export default function DeslopPack({ loaderData }: Route.ComponentProps<typeof loader>) {
  return <DeslopPackPage data={loaderData.data} />;
}
