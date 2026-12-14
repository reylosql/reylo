// The heading's copy button writes ?section=<id>#<id>. A crawler only sees the query.
import { sectionPage } from 'darjeeling/sections';

export function GET(request) {
  const url = new URL(request.url);
  const pathname = url.pathname.startsWith('/docs') ? url.pathname : url.searchParams.get('doc');
  if (!pathname || !/^\/docs(?:\/|$)/.test(pathname)) return new Response('Not found', { status: 404 });
  return sectionPage(request, { pathname });
}

export const HEAD = GET;
