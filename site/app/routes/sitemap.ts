import { docsUrl, siteUrl } from '@/lib/layout.shared';
import { source } from '@/lib/source';
import { unlistedPage } from '@/lib/rust-content';
import { blogUrl, posts } from '@/lib/blog';

// The site's pages, dated by the build, which runs on every push that changes the site. Written to
// build/client/sitemap.xml.
export function loader() {
  const lastmod = new Date().toISOString();
  // The homepage, /, and the product landing pages (/typescript, /rust, /migrate) sit over their docs.
  // An unlisted page (lib/rust-content.ts) is left out. The blog and its posts follow.
  const pages = source.getPages().filter((page) => !unlistedPage(page.slugs.join('/')));
  const urls = ['/', '/typescript', '/rust', '/migrate', ...pages.map((page) => docsUrl(page.url)), blogUrl, ...posts.map((post) => `${blogUrl}/${post.slug}`)].map((url) => `<url>
<loc>${new URL(url, siteUrl).href}</loc>
<lastmod>${lastmod}</lastmod>
<changefreq>weekly</changefreq>
<priority>1</priority>
</url>
`);
  const xml = `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
${urls.join('')}</urlset>
`;
  return new Response(xml, { headers: { 'Content-Type': 'application/xml; charset=utf-8' } });
}
