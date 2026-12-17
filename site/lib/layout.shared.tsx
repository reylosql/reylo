import { SHOW_RUST } from './languages.ts';

export type DocsProduct = 'reylo' | 'migrate';

// Mirrored locally from darjeeling's `PageList` so Node scripts (`site/scripts/tsconfig.json`,
// `module: "nodenext"`) can import `pageGroups` and `docsUrl` without pulling in React/DOM or
// darjeeling/shell's extensionless declaration imports.
export type PageListEntry = {
  title: string;
  href: string;
  code?: boolean;
  chip?: string;
  badge?: string;
  external?: boolean;
};

export type PageListItem = PageListEntry & {
  items?: PageListEntry[];
  expandable?: boolean;
};

export type PageListGroup = {
  label?: string;
  items: PageListItem[];
};

export const githubUrl = 'https://github.com/reylosql/reylo';

/** Reylo Migrate's docs: content/docs/migrate.mdx, under /docs alongside the rest of the docs. */
export const migrateDocsUrl = '/docs/migrate';

/** The docs' intro, content/docs/index.mdx, at /docs under the homepage, / (components/home-landing.tsx). */
export const introUrl = '/docs';

/** Reylo Migrate's comparison with other migration tools: content/docs/migrate-compare.mdx, beside its docs. */
export const migrateCompareUrl = '/docs/migrate/compare';

/** A page's address: /docs for the intro, /docs/reylo/<name> and /docs/migrate/<name> for sub-pages, and /docs/<name> for every other page. */
export const docsUrl = (url: string) =>
  url === '/'
    ? introUrl
    : url.startsWith('/reylo-')
      ? `/docs/reylo/${url.slice('/reylo-'.length)}`
      : url.startsWith('/migrate-')
        ? `/docs/migrate/${url.slice('/migrate-'.length)}`
        : `/docs${url}`;

/** Inverse of `docsUrl`: map a `/docs...` href back to its `content/docs` stem (`''` for `index.mdx`). */
export const contentSlugOf = (href: string): string => {
  if (href === introUrl) return '';
  if (href.startsWith('/docs/reylo/')) return `reylo-${href.slice('/docs/reylo/'.length)}`;
  if (href.startsWith('/docs/migrate/')) return `migrate-${href.slice('/docs/migrate/'.length)}`;
  return href.replace(/^\/docs\//, '');
};

/** The docs site's address: reylo.dev, which every other Reylo domain redirects to (wiki/docs-site.md). */
export const siteUrl = 'https://reylo.dev';

/**
 * The address of a page's Markdown, by its slug: /docs.md for the intro, /docs/<slug>.md for each
 * other page, and /docs/migrate/<name>.md for Reylo Migrate's sub-pages (lib/markdown.ts writes them).
 * Here, not there, since the page's `meta`, which links it, runs in the browser too, and lib/markdown.ts reads the disk.
 */
export const markdownPath = (slug: string) => `${docsUrl(slug ? `/${slug}` : '/')}.md`;

/**
 * The title search results and link previews show: the name and what it does, in under 60
 * characters so that Google does not cut it. The page's h1 stays the name alone.
 */
export const siteTitle = 'Reylo — Import .sql files into TypeScript, fully typed';

/** A page's title in search results and link previews: `Title — Brand`, or `Title` when it already opens with the brand. */
export const docsTitle = (title: string, brand = 'Reylo') =>
  title === brand || title.startsWith(`${brand} `) ? title : `${title} — ${brand}`;

const reyloItems: PageListItem[] = [
  { title: 'Intro', href: introUrl },
  { title: SHOW_RUST ? 'Usage with TypeScript' : 'Usage', href: '/docs/typescript' },
  ...(SHOW_RUST ? [{ title: 'Usage with Rust', href: '/docs/rust' }] : []),
  { title: 'Inference', href: '/docs/inference' },
  { title: 'CLI', href: '/docs/reylo/cli' },
  {
    title: 'Deployment',
    href: '/docs/deployment',
    items: [
      { title: 'Next.js', href: '/docs/nextjs' },
      { title: 'Cloudflare Hyperdrive', href: '/docs/hyperdrive' },
      { title: 'Neon', href: '/docs/neon' },
      { title: 'Supabase', href: '/docs/supabase' },
      { title: 'Durable Objects', href: '/docs/durable-objects' },
      { title: 'PlanetScale', href: '/docs/planetscale' },
      { title: 'Prisma Postgres', href: '/docs/prisma-postgres' },
      { title: 'Cloudflare D1', href: '/docs/d1' },
      { title: 'Turso', href: '/docs/turso' },
      { title: 'Aurora DSQL', href: '/docs/aurora-dsql', badge: 'Preview' },
    ],
  },
  { title: 'LSP', href: '/docs/lsp' },
  { title: 'Comparison', href: '/docs/compare' },
  { title: 'FAQ', href: '/docs/faq' },
];

const migrateDeployItems = [
  { title: 'Vercel', href: '/docs/vercel' },
  { title: 'Render', href: '/docs/render' },
  { title: 'Kubernetes', href: '/docs/kubernetes' },
  { title: 'Railway', href: '/docs/railway' },
  { title: 'Fly.io', href: '/docs/fly' },
];

const migrateItems: PageListItem[] = [
  { title: 'Intro', href: migrateDocsUrl },
  { title: 'Usage', href: '/docs/migrate/usage' },
  {
    title: 'Dialects',
    href: '/docs/migrate/dialects',
    items: [
      { title: 'Postgres', href: '/docs/migrate/postgres' },
      { title: 'MySQL', href: '/docs/migrate/mysql' },
      { title: 'SQLite', href: '/docs/migrate/sqlite' },
    ],
  },
  {
    title: 'Deployment',
    href: '/docs/migrate/deployment',
    items: migrateDeployItems,
  },
  { title: 'CLI', href: '/docs/migrate/cli' },
  { title: 'Comparison', href: migrateCompareUrl },
];

// Guide titles always start with a gerund.
const guideItems: PageListItem[] = [
  { title: 'Migrating from Drizzle', href: '/docs/drizzle' },
  { title: 'Migrating from Prisma', href: '/docs/prisma' },
  { title: 'Running a database per tenant', href: '/docs/database-per-tenant' },
  { title: 'Writing custom lint rules', href: '/docs/custom-lint-rules' },
];

const referenceItems: PageListItem[] = [
  { title: '.reylo.yaml', href: '/docs/configuration', code: true },
  { title: 'CLI', href: '/docs/cli' },
  { title: 'Type Defs', href: '/docs/typedefs', badge: 'Preview' },
  { title: 'Protocol', href: '/docs/protocol', badge: 'Preview' },
  { title: 'Postgres', href: '/docs/postgres' },
  { title: 'MySQL', href: '/docs/mysql' },
  { title: 'SQLite', href: '/docs/sqlite' },
  { title: 'ClickHouse', href: '/docs/clickhouse', badge: 'Preview' },
  { title: 'SQL Server', href: '/docs/sqlserver', badge: 'Preview' },
];

const migrateReferenceItems: PageListItem[] = [
  { title: '.reylo.yaml', href: '/docs/configuration', code: true },
  { title: 'CLI', href: '/docs/cli' },
];

/**
 * Every docs page grouped by product and reference, used by `/llms.txt` and `allPageItems()`.
 */
export const pageGroups: PageListGroup[] = [
  { label: 'Reylo', items: reyloItems },
  { label: 'Reylo Migrate', items: migrateItems },
  { label: 'Guides', items: guideItems },
  { label: 'Reference', items: referenceItems },
];

const MIGRATE_DEPLOY_URLS = new Set(migrateDeployItems.map((item) => item.href));

/** Which product's sidebar scope a docs URL belongs to (used by the top-left ProductSwitcher). */
export function productOf(url: string): DocsProduct {
  if (
    url === migrateDocsUrl ||
    url.startsWith('/docs/migrate/') ||
    url === '/docs/database-per-tenant' ||
    MIGRATE_DEPLOY_URLS.has(url)
  ) {
    return 'migrate';
  }
  return 'reylo';
}

export const pageLinks = [
  { title: 'Playground', href: '/play' },
  { title: 'Blog', href: '/blog' },
  { title: 'npm', href: 'https://www.npmjs.com/package/reylo' },
];

/**
 * The sidebar groups shown for `current`: scoped to the active product (switched via the top-left
 * ProductSwitcher), with nested subpages (`items`) expanded only when viewing their parent page or
 * one of those subpages.
 */
export function visiblePageGroups(current: string): PageListGroup[] {
  const scoped: PageListGroup[] =
    productOf(current) === 'migrate'
      ? [{ items: migrateItems }, { label: 'Guides', items: guideItems }, { label: 'Reference', items: migrateReferenceItems }]
      : [{ items: reyloItems }, { label: 'Guides', items: guideItems }, { label: 'Reference', items: referenceItems }];
  return scoped.map((group) => ({
    ...group,
    items: group.items.map((item) => {
      if (!item.items?.length) return item;
      const open = item.href === current || item.items.some((child) => child.href === current);
      return open ? item : { ...item, items: undefined, expandable: true };
    }),
  }));
}

/** Every sidebar entry in reading order, flattening each parent's nested subpages after it. */
export const allPageItems = () => pageGroups.flatMap((group) => group.items.flatMap((item) => [item, ...(item.items ?? [])]));

/** Breadcrumb trail shown in the uppercase mono kicker above each docs page's `<h1>`. */
export function breadcrumbsFor(url: string, fallbackTitle: string): readonly string[] {
  const root = productOf(url) === 'migrate' ? 'Migrate' : 'Docs';
  const topItems = root === 'Migrate' ? migrateItems : reyloItems;
  for (const item of topItems) {
    if (item.href === url) return [root, item.title];
    if (item.items?.some((child) => child.href === url)) return [root, item.title];
  }
  if (guideItems.some((item) => item.href === url)) return [root, 'Guides'];
  if (referenceItems.some((item) => item.href === url)) return [root, 'Reference'];
  return [root, fallbackTitle];
}
