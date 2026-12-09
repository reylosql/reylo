// `nub run check-dev-memory` in site/: the dev server's memory once it has drawn a fixed set of pages, held to a
// budget. The server compiles every page on its first request, whichever page it is, so these pages cost the server
// what any preview does (the browser's copy of the page a preview opens is not measured). Its JavaScript heap after a
// full collection is what it keeps for as long as it runs, so the check fails when that is over BUDGET_MB:
// on 2026-12-08 six dev servers of this site held 1.4 to 3.4 GB each, from MDX's development output (a file path, line
// and column on every element) and TypeScript programs Twoslash never let go, both since cut in Darjeeling.
//
// It runs the server in this process, on a free port, and waits past the 10 seconds after which Darjeeling lets
// Twoslash's checker go. Only a checkout with no Twoslash cache (node_modules/.cache/darjeeling), as in CI, runs the
// checker at all, so only such a run holds it to letting TypeScript go. A page the server failed to draw still answers
// 200, drawn as the error page, so the check also fails on that page's marker. Over budget, run the server with
// `node --inspect node_modules/vite/bin/vite.js` and take a heap snapshot after loading the same pages: the largest
// strings are usually compiled pages, and their retainers say which cache keeps them.
import http from 'node:http';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import v8 from 'node:v8';
import vm from 'node:vm';
import { createServer } from 'vite';

const PAGES = ['/blog/reylo-migrate', '/docs/postgres', '/docs', '/'];
const BUDGET_MB = 512;

const site = path.resolve(import.meta.dirname, '..');
// Twoslash's cache on disk and the playground's engine are found from the working directory, as under `nub run dev`.
process.chdir(site);
v8.setFlagsFromString('--expose-gc');
const gc = vm.runInNewContext('gc') as () => void;
const mb = (bytes: number) => Math.round(bytes / 1048576);

/** A page's status and HTML. With no timeout: the first request compiles every page, minutes on a runner with no Twoslash cache, past `fetch`'s five minutes. */
const get = (url: string) =>
  new Promise<{ status: number; html: string }>((resolve, reject) => {
    http
      .get(url, (response) => {
        let html = '';
        response.setEncoding('utf8');
        response.on('data', (chunk: string) => (html += chunk));
        response.on('end', () => resolve({ status: response.statusCode ?? 0, html }));
        response.on('error', reject);
      })
      .on('error', reject);
  });

const server = await createServer({ root: site, logLevel: 'warn', server: { host: '127.0.0.1', port: 0 } });
try {
  await server.listen();
  const address = server.httpServer!.address();
  if (!address || typeof address === 'string') throw new Error('the dev server has no port');
  for (const page of PAGES) {
    const start = Date.now();
    const { status, html } = await get(`http://127.0.0.1:${address.port}${page}`);
    if (status !== 200) throw new Error(`${page}: ${status}`);
    if (html.includes('class="dk-error-code"')) throw new Error(`${page}: the dev server drew the error page; the server's log above says why`);
    console.log(`${page}: drawn in ${((Date.now() - start) / 1000).toFixed(1)} s`);
  }
  await sleep(12_000);
  gc();
  gc();
  const { heapUsed, rss } = process.memoryUsage();
  console.log(`heap ${mb(heapUsed)} MB of a ${BUDGET_MB} MB budget (resident ${mb(rss)} MB)`);
  if (mb(heapUsed) > BUDGET_MB) {
    console.error(`check-dev-memory: the dev server keeps ${mb(heapUsed)} MB of heap after drawing ${PAGES.join(', ')}, over its ${BUDGET_MB} MB budget`);
    process.exitCode = 1;
  }
} finally {
  await server.close();
}
