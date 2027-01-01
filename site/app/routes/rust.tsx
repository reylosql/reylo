import type { Route } from 'darjeeling/route';
import { RustLanding } from '@/components/rust-landing';
import { siteUrl } from '@/lib/layout.shared';
import { ogAlt, ogSize } from '@/lib/og';
import { homeOgImage } from '@/lib/og.server';
import { fetchStars } from '@/lib/stars';

// Reylo for Rust's landing page (components/rust-landing.tsx). Its link preview is the homepage's for now.
export const meta: Route.MetaFunction<typeof loader> = ({ loaderData }) => {
  const title = 'Reylo for Rust';
  const description = 'Type SQL in Rust from your live database as your crate compiles.';
  const url = `${siteUrl}/rust`;
  const image = loaderData?.image ?? `${siteUrl}/opengraph-image.png`;
  return [
    { title },
    { name: 'description', content: description },
    { tagName: 'link', rel: 'canonical', href: url },
    { tagName: 'link', rel: 'alternate', type: 'text/markdown', href: `${siteUrl}/docs/rust.md` },
    { property: 'og:title', content: title },
    { property: 'og:description', content: description },
    { property: 'og:url', content: url },
    { property: 'og:site_name', content: 'Reylo' },
    { property: 'og:locale', content: 'en_US' },
    { property: 'og:image', content: image },
    { property: 'og:image:type', content: 'image/png' },
    { property: 'og:image:width', content: String(ogSize.width) },
    { property: 'og:image:height', content: String(ogSize.height) },
    { property: 'og:image:alt', content: ogAlt },
    { property: 'og:type', content: 'website' },
    { name: 'twitter:card', content: 'summary_large_image' },
    { name: 'twitter:creator', content: '@colinhacks' },
    { name: 'twitter:title', content: title },
    { name: 'twitter:description', content: description },
    { name: 'twitter:image', content: image },
    { name: 'twitter:image:alt', content: ogAlt },
    { name: 'twitter:image:type', content: 'image/png' },
    { name: 'twitter:image:width', content: String(ogSize.width) },
    { name: 'twitter:image:height', content: String(ogSize.height) },
  ];
};

/**
 * Run at build time, when the page is rendered to a file (vite.config.ts): the link preview's
 * address (lib/og.server.ts), and Reylo's star count, for the nav's GitHub link, or none when GitHub
 * can't be reached.
 */
export async function loader() {
  return { image: await homeOgImage(), stars: await fetchStars() };
}

export default function RustPage({ loaderData }: Route.ComponentProps<typeof loader>) {
  return <RustLanding stars={loaderData.stars} />;
}
