// The heading's copy button writes ?section=<id>#<id>. A crawler only sees the query.
import { fileURLToPath } from 'node:url';
import { sectionPage } from 'darjeeling/sections';

// Vercel packages site/ under the repository root, which can be the function's working directory.
const buildDirectory = fileURLToPath(new URL('../build/', import.meta.url));

export function GET(request) {
  const url = new URL(request.url);
  const pathname = url.pathname.startsWith('/docs') ? url.pathname : url.searchParams.get('doc');
  if (!pathname || !/^\/docs(?:\/|$)/.test(pathname)) return new Response('Not found', { status: 404 });
  return sectionPage(request, { pathname, buildDirectory });
}

export const HEAD = GET;
