// `nub run check-dev-memory` in site/: the dev server's memory once it has drawn a fixed set of pages, held to a
// budget. The server compiles every page on its first request, so these pages cost what any preview does. Its JavaScript
// heap after a full collection is what it keeps for as long as it runs, so the check fails when that is over BUDGET_MB:
// on 2026-12-08 six dev servers of this site held 1.4 to 3.4 GB each, from MDX's development output (a file path, line
// and column on every element) and TypeScript programs Twoslash never let go, both since cut in Darjeeling.
//
// It runs the server in this process, on a free port, and waits past the 10 seconds after which Darjeeling lets
// Twoslash's checker go. Over budget, run the server with `node --inspect node_modules/vite/bin/vite.js` and take a
// heap snapshot after loading the same pages: the largest strings are usually compiled pages, and their retainers say
// which cache keeps them.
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

const server = await createServer({ root: site, logLevel: 'warn', server: { host: '127.0.0.1', port: 0 } });
try {
  await server.listen();
  const address = server.httpServer!.address();
  if (!address || typeof address === 'string') throw new Error('the dev server has no port');
  for (const page of PAGES) {
    const start = Date.now();
    const response = await fetch(`http://127.0.0.1:${address.port}${page}`);
    await response.text();
    if (!response.ok) throw new Error(`${page}: ${response.status} ${response.statusText}`);
    console.log(`${page}: ${response.status} in ${((Date.now() - start) / 1000).toFixed(1)} s`);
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
