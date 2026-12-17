import { contentSlugOf } from '@/lib/layout.shared';
import { markdownOf } from '@/lib/markdown';

// One page as Markdown, at /docs.md for the intro, /docs/migrate/<name>.md for Reylo Migrate's
// sub-pages, and /docs/<slug>.md for each other page of content/docs (lib/markdown.ts), written to
// build/client at build time. vercel.json answers a request for the page's own address that asks
// for Markdown (`Accept: text/markdown`, as Claude Code, Cursor and OpenCode send) with this file,
// as Darjeeling's handbook describes.
export async function loader({ request }: { request: Request }) {
  // The address is /docs.md, /docs/<slug>.md, /docs/reylo/<name>.md or /docs/migrate/<name>.md.
  const pathname = new URL(request.url).pathname.replace(/\.md$/, '');
  return new Response(await markdownOf(contentSlugOf(pathname)), {
    headers: { 'Content-Type': 'text/markdown; charset=utf-8' },
  });
}
