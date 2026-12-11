import type { Route } from 'darjeeling/route';
import { DeslopPackPage } from '@/components/deslop-pack-page';
import { siteUrl } from '@/lib/layout.shared';

export async function loader({ params }: Route.LoaderArgs) {
  const slug = params.slug ?? '';
  const { loadPackPage } = await import('@/lib/deslop-loader');
  const data = await loadPackPage(slug);
  if (!data) throw new Response('Not found', { status: 404 });
  return { data };
}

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
    { name: 'twitter:card', content: 'summary' },
    { name: 'twitter:title', content: title },
    { name: 'twitter:description', content: description },
  ];
}

export default function DeslopPack({ loaderData }: Route.ComponentProps<typeof loader>) {
  return <DeslopPackPage data={loaderData.data} />;
}
