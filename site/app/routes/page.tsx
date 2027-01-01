import { readFile } from 'node:fs/promises';
import { use, useMemo } from 'react';
import { fetchGitHubStars, ogImage } from 'darjeeling/page.server';
import type { Route } from 'darjeeling/route';
import { DocsShell, type PageTree } from 'darjeeling/shell';
import site from '@/docs.config';
import { Brand } from '@/components/brand';
import { ProductSwitcher } from '@/components/product-switcher';
import { HeroTitle } from '@/components/hero';
import { getMDXComponents } from '@/components/mdx';
import { HeroActions } from '@/components/hero';
import { migratePage } from '@/components/og-logo';
import { loadPage } from '@/lib/content';
import { agentPromptFiles, readAgentPrompt } from '@/lib/agent-prompt';
import { apiMovedAnchorsScript, codegenMovedAnchorsScript, migrateMovedAnchorsScript, typescriptMovedAnchorsScript } from '@/lib/moved-anchors';
import { allPageItems, breadcrumbsFor, contentSlugOf, docsTitle, docsUrl, githubUrl, introUrl, isNestedDocSlug, markdownPath, pageLinks, productOf, siteUrl, visiblePageGroups } from '@/lib/layout.shared';
import { ogAlt, ogSize } from '@/lib/og';
import { homeOgImage } from '@/lib/og.server';
import { PAGE_SECTIONS } from '@/lib/page-sections';
import { unlistedPage } from '@/lib/rust-content';
import { source } from '@/lib/source';
import { fetchStars } from '@/lib/stars';

/**
 * The h2s whose h3s stay out of a page's table of contents, by page; none today, since every page's
 * table shows its h3s and scrolls where it is taller than the window.
 */
const FOLD: Record<string, readonly string[]> = {};

/** The pages with no table of contents, by slug, each with the width of its column, which takes the right column's room: a page whose whole point is one wide table. */
const CENTERED: Record<string, string> = {
  compare: '57rem',
  'migrate-compare': '57rem',
};

/**
 * Run at build time only, when each page is rendered to a file (vite.config.ts): the page
 * as the meta tags and the shell need it, without its content, which the component loads itself
 * (lib/content.ts). The link preview is the card Darjeeling draws for the page (docs.config.ts), or for
 * the intro the homepage's (lib/og.server.ts), and its URL carries a hash of what it is drawn from, so
 * that a change to the card changes the URL and the caches of X and Slack fetch the new card.
 */
export async function loader({ params, request }: Route.LoaderArgs) {
  // All docs live under /docs (vite.config.ts): /docs is index.mdx, /docs/<prefix>/<name> is
  // <prefix>-<name>.mdx for nested prefixes, and /docs/<slug> is <slug>.mdx.
  if (params.slug && isNestedDocSlug(params.slug)) throw new Response('Not found', { status: 404 });
  const pathname = new URL(request.url).pathname.replace(/\/$/, '');
  const slug = params.slug ?? (pathname === introUrl || pathname.startsWith('/docs/') ? contentSlugOf(pathname) : undefined);
  if (slug === undefined) throw new Response('Not found', { status: 404 });
  const page = source.getPage(slug ? [slug] : []);
  if (!page) throw new Response('Not found', { status: 404 });
  // Setup's agent card holds the prompt; the main page's button copies the same text, from another page.
  const agentPrompt = slug ? undefined : await readAgentPrompt(agentPromptFiles.reylo);
  return {
    slug,
    path: page.path,
    url: docsUrl(page.url),
    title: page.data.title,
    description: page.data.description ?? '',
    tree: listed(page.path),
    image: slug ? await ogImage(slug) : await homeOgImage(),
    agentPrompt,
    // The intro's star pill shows the numeric count; every docs footer carries Darjeeling's build-time label.
    stars: slug ? undefined : await fetchStars(),
    starLabel: await fetchGitHubStars(githubUrl),
    // The type format's page shows its version, or that it is a preview, at the right of its title.
    typedefs: slug === 'typedefs' ? await typedefsVersion() : undefined,
  };
}

/** The pages as the page at `path` lists them, which its data carries to the browser: no unlisted one but itself (lib/rust-content.ts). */
function listed(path: string) {
  const tree = source.getPageTree();
  return { ...tree, children: tree.children.filter((node) => !('$ref' in node) || node.$ref === path || !unlistedPage(String(node.$ref).replace(/\.mdx$/, ''))) };
}

/** The type format's version, from its JSON Schema's `$id` (none while it is a preview), and the path reylo.dev serves the schema at, as lib/remark-typedefs.ts reads them. */
async function typedefsVersion(): Promise<{ version: string | null; href: string }> {
  const id = String(JSON.parse(await readFile('../spec/typedefs.schema.json', 'utf8')).$id);
  const m = /^https:\/\/reylo\.dev(\/typedefs\/(preview|\d+\.\d+\.\d+)\.json)$/.exec(id);
  if (!m) throw new Error(`spec/typedefs.schema.json: its $id, ${id}, is no reylo.dev typedefs URL`);
  return { version: m[2] === 'preview' ? null : m[2]!, href: m[1]! };
}

/**
 * A page's metadata: the title, the frontmatter's description, and the link previews, whose image is
 * the page's own card, its title under Reylo's wordmark (Reylo Migrate's on Migrate's pages), and for
 * the intro the homepage's card (app/routes/opengraph-image.tsx).
 */
export function meta({ loaderData }: Route.MetaArgs<typeof loader>): Route.MetaDescriptors {
  if (!loaderData) return [];
  const main = loaderData.slug === '';
  // The intro is named for the docs it opens; the site's own title is the homepage's (app/routes/home.tsx).
  const brand = migratePage(loaderData.slug) ? 'Reylo Migrate' : 'Reylo';
  const title = main ? docsTitle('Docs') : docsTitle(loaderData.title, brand);
  const { description } = loaderData;
  const url = `${siteUrl}${loaderData.url}`;
  const image = loaderData.image ?? `${siteUrl}/opengraph-image.png`;
  // The card's text as it reads, the logo's name and the title; the intro's is the homepage card's.
  const alt = main ? ogAlt : `${migratePage(loaderData.slug) ? 'Reylo Migrate' : 'Reylo'}: ${loaderData.title}`;
  return [
    { title },
    { name: 'description', content: description },
    { name: 'application-name', content: 'Reylo' },
    { name: 'author', content: 'Colin McDonnell' },
    { name: 'creator', content: 'Colin McDonnell' },
    // An unlisted page (lib/rust-content.ts) is reachable, but kept out of search results.
    { name: 'robots', content: unlistedPage(loaderData.slug) ? 'noindex, follow' : 'index, follow' },
    { name: 'googlebot', content: unlistedPage(loaderData.slug) ? 'noindex, follow' : 'index, follow, max-image-preview:large, max-snippet:-1' },
    { tagName: 'link', rel: 'canonical', href: url },
    { tagName: 'link', rel: 'alternate', type: 'text/markdown', href: `${siteUrl}${markdownPath(loaderData.slug)}` },
    { property: 'og:title', content: title },
    { property: 'og:description', content: description },
    { property: 'og:url', content: url },
    { property: 'og:site_name', content: 'Reylo' },
    { property: 'og:locale', content: 'en_US' },
    { property: 'og:image', content: image },
    { property: 'og:image:type', content: 'image/png' },
    { property: 'og:image:width', content: String(ogSize.width) },
    { property: 'og:image:height', content: String(ogSize.height) },
    { property: 'og:image:alt', content: alt },
    { property: 'og:type', content: 'article' },
    { name: 'twitter:card', content: 'summary_large_image' },
    { name: 'twitter:creator', content: '@colinhacks' },
    { name: 'twitter:title', content: title },
    { name: 'twitter:description', content: description },
    { name: 'twitter:image', content: image },
    { name: 'twitter:image:alt', content: alt },
    { name: 'twitter:image:type', content: 'image/png' },
    { name: 'twitter:image:width', content: String(ogSize.width) },
    { name: 'twitter:image:height', content: String(ogSize.height) },
  ];
}

/**
 * The page's rendered tree is kept for as long as the route's data is, so a render of the route that
 * changes nothing else (a link to a heading of the page, `#examples`) draws nothing again: under
 * React Router, which rendered the route again on the `popstate` the browser fires, the whole page,
 * every section and code block, held the main thread for 270ms in the built site and 1.1s under the
 * dev server before the browser could paint the jump.
 */
export default function Page({ loaderData }: Route.ComponentProps<typeof loader>) {
  return useMemo(() => <PageContent loaderData={loaderData} />, [loaderData]);
}

function PageContent({ loaderData }: Pick<Route.ComponentProps<typeof loader>, 'loaderData'>) {
  const { slug, path, title, tree, url, agentPrompt, stars, starLabel, typedefs } = loaderData;
  const files = use(loadPage(path));
  const components = getMDXComponents(slug === '' ? { HeroActions: () => <HeroActions agentPrompt={agentPrompt} stars={stars} /> } : undefined);
  const main = slug === '';
  // A page named for a file (`.reylo.yaml`) is titled in code, and a preview page carries its pill, as the list writes it. An unlisted page is a preview too.
  const entry = allPageItems().find((item) => item.href === url);
  const code = Boolean(entry && 'code' in entry && entry.code);
  const badge = entry && 'badge' in entry ? entry.badge : unlistedPage(slug) ? 'Preview' : undefined;
  const crumbs = breadcrumbsFor(url, title);

  const sectionFiles = PAGE_SECTIONS[path];
  const editPath = sectionFiles?.length === 1 ? `sections/${sectionFiles[0]}` : `docs/${path}`;
  const editUrl = site.editBase ? `${site.editBase.replace(/\/docs\/?$/, '')}/${editPath}` : undefined;
  const nav = site.nav?.map((item) => ({ ...item, active: item.href === introUrl }));

  return (
    <DocsShell
      // The tree's names are the pages' titles, plain strings, so it reaches the browser as it is
      // (Fumadocs' serializer would wrap each name in a span of its own).
      tree={tree as PageTree}
      eyebrow={!main ? crumbs : undefined}
      title={
        main ? (
          <HeroTitle>{title}</HeroTitle>
        ) : (
          <>
            {code ? <code>{title}</code> : title}
            {badge ? <span className="dk-title-badge">{badge}</span> : null}
          </>
        )
      }
      // An h4 (Usage's database under `.run()`) stays on the page but out of the table.
      // Intro omits the right TOC via `hideToc`; any other page with fewer than two headings omits it too.
      toc={((toc) => (toc.length < 2 ? [] : toc))(files.flatMap((file) => file.toc).filter((item) => item.depth <= 3))}
      hideToc={main}
      fold={FOLD[slug] ?? []}
      centered={CENTERED[slug]}
      pages={{ header: <ProductSwitcher active={productOf(url)} />, groups: visiblePageGroups(url), links: pageLinks, linksLabel: 'Links', current: url }}
      pageTitle={pageName(slug, title)}
      brand={<Brand />}
      github={githubUrl}
      nav={nav}
      editUrl={editUrl}
      variadic={site.variadic}
      stars={starLabel}
      before={
        slug === 'migrate' ? (
          <script dangerouslySetInnerHTML={{ __html: migrateMovedAnchorsScript }} />
        ) : slug === 'typescript' ? (
          <script dangerouslySetInnerHTML={{ __html: typescriptMovedAnchorsScript }} />
        ) : slug === 'typescript-api' ? (
          <script dangerouslySetInnerHTML={{ __html: apiMovedAnchorsScript }} />
        ) : slug === 'codegen' ? (
          <script dangerouslySetInnerHTML={{ __html: codegenMovedAnchorsScript }} />
        ) : undefined
      }
      titleAside={
        typedefs ? (
          <p className="typedef-version not-prose">
            <span className="typedef-badge">{typedefs.version ? <span className="typedef-badge-version">v{typedefs.version}</span> : <span className="typedef-badge-stage">preview</span>}</span>
            <a className="typedef-schema-button" href={typedefs.href}>
              View JSON Schema
            </a>
          </p>
        ) : undefined
      }
      footer={site.footer}
    >
      {files.map((file, i) => (
        <file.default key={i} components={components} />
      ))}
    </DocsShell>
  );
}

/** The current page's name on the phone's strip, as the list names it. */
function pageName(slug: string, title: string): string {
  return slug === '' ? 'Intro' : title;
}
