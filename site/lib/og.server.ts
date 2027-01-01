import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import data from 'virtual:home-examples';
import { siteUrl } from '@/lib/layout.shared';

// Apart from lib/og.ts and lib/blog-meta.ts, whose metadata the browser runs: this reads files with Node's APIs, at build time only.

/**
 * The address of the link preview app/routes/opengraph-image.tsx draws, with a hash of what it is
 * drawn from, the route and the intro's code, so that a change to the card changes the URL and the
 * caches of X and Slack fetch the new card. Read by a loader, at build time.
 */
export async function homeOgImage(): Promise<string> {
  const hash = createHash('sha256').update(await readFile('app/routes/opengraph-image.tsx')).update(JSON.stringify(data.intro.ts));
  return `${siteUrl}/opengraph-image.png?${hash.digest('hex').slice(0, 16)}`;
}
