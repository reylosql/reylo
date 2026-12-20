import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import type { Route } from 'darjeeling/route';
import { TypeScriptLanding } from '@/components/typescript-landing';
import { agentPromptFiles, readAgentPrompt } from '@/lib/agent-prompt';
import { siteUrl } from '@/lib/layout.shared';
import { ogAlt, ogSize } from '@/lib/og';
import { fetchStars } from '@/lib/stars';

// Reylo for TypeScript's landing page (components/typescript-landing.tsx). Its link preview is the homepage's for now.
export const meta: Route.MetaFunction<typeof loader> = ({ loaderData }) => {
  const title = 'Reylo for TypeScript';
  const description = 'Import .sql files into TypeScript, fully typed from your live database.';
  const url = `${siteUrl}/typescript`;
  const image = `${siteUrl}/opengraph-image.png?${loaderData?.og ?? ''}`;
  return [
    { title },
    { name: 'description', content: description },
    { tagName: 'link', rel: 'canonical', href: url },
    { tagName: 'link', rel: 'alternate', type: 'text/markdown', href: `${siteUrl}/docs/typescript.md` },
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
 * Run at build time, when the page is rendered to a file (vite.config.ts): the hash of the link
 * preview's route, which its URL carries, so that a change to the card changes the URL and the caches
 * of X and Slack fetch the new card; Reylo's star count, for the nav's GitHub link, or none when
 * GitHub can't be reached; and the setup prompt the hero's "Copy agent prompt" copies.
 */
export async function loader() {
  const agentPrompt = await readAgentPrompt(agentPromptFiles.reylo);
  const og = createHash('sha256').update(await readFile('app/routes/opengraph-image.tsx')).digest('hex').slice(0, 16);
  return { og, agentPrompt, stars: await fetchStars() };
}

export default function TypeScriptPage({ loaderData }: Route.ComponentProps<typeof loader>) {
  return <TypeScriptLanding stars={loaderData.stars} agentPrompt={loaderData.agentPrompt} />;
}
