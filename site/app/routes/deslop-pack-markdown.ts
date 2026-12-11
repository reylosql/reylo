import { loadPackMarkdown } from '@/lib/deslop-loader';

// /deslop/<slug>.md: standalone canonical Markdown for each of the 15 stack packs.
// Written to build/client/deslop/<slug>.md at build time; vercel.json also serves it at
// /deslop/<slug> when a client sends `Accept: text/markdown`.
export function loader({ request }: { request: Request }) {
  const pathname = new URL(request.url).pathname;
  const slug = pathname.replace(/^\/deslop\/|\.md$/g, '');
  const markdown = loadPackMarkdown(slug);
  if (!markdown) throw new Response('Not found', { status: 404 });
  return new Response(markdown, {
    headers: { 'Content-Type': 'text/markdown; charset=utf-8' },
  });
}
