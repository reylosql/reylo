import { SHOW_BLOOD, SHOW_GO, SHOW_RUST } from './languages.ts';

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

export type PageListItem = Omit<PageListEntry, 'href'> & {
  href?: string;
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

/** Content stems with `<prefix>-<rest>.mdx` live at `/docs/<prefix>/<rest>` rather than `/docs/<prefix>-<rest>`. */
const NESTED_DOC_PREFIXES = ['reylo', 'migrate', 'typescript'] as const;

/** Whether a content/docs stem (`migrate-usage`, `typescript-inference`, …) maps to a nested `/docs/<prefix>/<rest>` route. */
export const isNestedDocSlug = (slug: string): boolean => NESTED_DOC_PREFIXES.some((prefix) => slug.startsWith(`${prefix}-`));

/** A page's address: /docs for the intro, /docs/<prefix>/<name> for nested sub-pages, and /docs/<name> for every other page. */
export const docsUrl = (url: string) => {
  if (url === '/') return introUrl;
  for (const prefix of NESTED_DOC_PREFIXES) {
    if (url.startsWith(`/${prefix}-`)) return `/docs/${prefix}/${url.slice(prefix.length + 2)}`;
  }
  return `/docs${url}`;
};

/** Inverse of `docsUrl`: map a `/docs...` href back to its `content/docs` stem (`''` for `index.mdx`). */
export const contentSlugOf = (href: string): string => {
  if (href === introUrl) return '';
  for (const prefix of NESTED_DOC_PREFIXES) {
    if (href.startsWith(`/docs/${prefix}/`)) return `${prefix}-${href.slice(`/docs/${prefix}/`.length)}`;
  }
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
export const siteTitle = 'Reylo — Type-safe SQL for TypeScript and Rust';

/** A page's title in search results and link previews: `Title — Brand`, or `Title` when it already opens with the brand. */
export const docsTitle = (title: string, brand = 'Reylo') =>
  title === brand || title.startsWith(`${brand} `) ? title : `${title} — ${brand}`;

const dialectItems: PageListEntry[] = [
  { title: 'Postgres', href: '/docs/postgres' },
  { title: 'MySQL', href: '/docs/mysql' },
  { title: 'SQLite', href: '/docs/sqlite' },
  { title: 'ClickHouse', href: '/docs/clickhouse', badge: 'Preview' },
  { title: 'SQL Server', href: '/docs/sqlserver', badge: 'Preview' },
];

const engineItems: PageListEntry[] = [
  { title: 'Type Defs', href: '/docs/typedefs', badge: 'Preview' },
  { title: 'Protocol', href: '/docs/protocol', badge: 'Preview' },
];

const comparisonItems: PageListEntry[] = [
  { title: 'Drizzle', href: '/docs/drizzle' },
  { title: 'Prisma', href: '/docs/prisma' },
  ...(SHOW_RUST ? [{ title: 'sqlx', href: '/docs/sqlx' }] : []),
];

const typescriptItems: PageListEntry[] = [
  { title: 'Client', href: '/docs/typescript/client' },
  { title: 'API', href: '/docs/typescript/api' },
  { title: 'Primitives', href: '/docs/typescript/primitives' },
  { title: 'Inference', href: '/docs/typescript/inference' },
  { title: 'Dynamic queries', href: '/docs/typescript/dynamic-queries', badge: 'Preview' },
  { title: 'Adapters', href: '/docs/typescript/adapters' },
  { title: 'Codegen', href: '/docs/typescript/codegen' },
  { title: 'Observability', href: '/docs/typescript/observability' },
];

const reyloItems: PageListItem[] = [
  { title: 'Intro', href: introUrl },
  {
    title: SHOW_RUST || SHOW_GO || SHOW_BLOOD ? 'Usage with TypeScript' : 'Usage',
    href: '/docs/typescript',
    items: typescriptItems,
  },
  ...(SHOW_RUST ? [{ title: 'Usage with Rust', href: '/docs/rust' }] : []),
  ...(SHOW_GO ? [{ title: 'Usage with Go', href: '/docs/go', badge: 'Preview' }] : []),
  ...(SHOW_BLOOD ? [{ title: 'Usage with Blood', href: '/docs/blood', badge: 'Preview' }] : []),
  { title: 'LSP', href: '/docs/lsp' },
  { title: 'Linting', href: '/docs/linting' },
  { title: 'Generators', href: '/docs/codegen' },
  { title: 'CLI', href: '/docs/reylo/cli' },
  { title: 'Configuration', href: '/docs/configuration', chip: '.reylo.yaml' },
  {
    title: 'Dialects',
    href: '/docs/dialects',
    items: dialectItems,
  },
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
  { title: 'Better Auth', href: '/docs/better-auth' },
  {
    title: 'Engine',
    items: engineItems,
  },
  {
    title: 'Comparisons',
    href: '/docs/compare',
    items: comparisonItems,
  },
];

const migrateDeployItems: PageListEntry[] = [
  { title: 'Vercel', href: '/docs/vercel' },
  { title: 'Render', href: '/docs/render' },
  { title: 'Kubernetes', href: '/docs/kubernetes' },
  { title: 'Railway', href: '/docs/railway' },
  { title: 'Fly.io', href: '/docs/fly' },
  { title: 'Database per tenant', href: '/docs/database-per-tenant' },
];

const migrateItems: PageListItem[] = [
  { title: 'Intro', href: migrateDocsUrl },
  { title: 'Usage', href: '/docs/migrate/usage' },
  { title: 'CLI', href: '/docs/migrate/cli' },
  { title: 'Configuration', href: '/docs/configuration', chip: '.reylo.yaml' },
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
  {
    title: 'Comparisons',
    href: migrateCompareUrl,
    items: comparisonItems,
  },
];

/**
 * Every docs page grouped by product, used by `/llms.txt` and `allPageItems()`.
 */
export const pageGroups: PageListGroup[] = [
  { label: 'Reylo', items: reyloItems },
  { label: 'Reylo Migrate', items: migrateItems },
];

const MIGRATE_DEPLOY_URLS = new Set(migrateDeployItems.map((item) => item.href));

/** Which product's sidebar scope a docs URL belongs to (used by the top-left ProductSwitcher). */
export function productOf(url: string): DocsProduct {
  if (url === migrateDocsUrl || url.startsWith('/docs/migrate/') || MIGRATE_DEPLOY_URLS.has(url)) {
    return 'migrate';
  }
  return 'reylo';
}

export const pageLinks = [
  { title: 'Playground', href: '/play' },
  { title: 'Blog', href: '/blog' },
  { title: 'npm', href: 'https://www.npmjs.com/package/reylo' },
  ...(SHOW_RUST ? [{ title: 'crates.io', href: 'https://crates.io/crates/reylo' }] : []),
];

/**
 * The sidebar groups shown for `current`: scoped to the active product (switched via the top-left
 * ProductSwitcher). Linked parents (`Deployment`, `Dialects`, `Comparisons`) expand only while
 * viewing the parent or one of its children; pure folder nodes (`Engine`, with no `href`) carry
 * their children through so Darjeeling toggles them inline.
 */
export function visiblePageGroups(current: string): PageListGroup[] {
  const scoped: PageListGroup[] = productOf(current) === 'migrate' ? [{ items: migrateItems }] : [{ items: reyloItems }];
  return scoped.map((group) => ({
    ...group,
    items: group.items.map((item) => {
      if (!item.items?.length) return item;
      if (!item.href) return item;
      const open = item.href === current || item.items.some((child) => child.href === current);
      return open ? item : { ...item, items: undefined, expandable: true };
    }),
  }));
}

/** Every unique linked sidebar entry in reading order, flattening each parent's nested subpages after it. */
export const allPageItems = (): PageListEntry[] => {
  const seen = new Set<string>();
  const out: PageListEntry[] = [];
  for (const group of pageGroups) {
    for (const item of group.items) {
      for (const entry of [...(item.href ? [item as PageListEntry] : []), ...(item.items ?? [])]) {
        if (seen.has(entry.href)) continue;
        seen.add(entry.href);
        out.push(entry);
      }
    }
  }
  return out;
};

/** Breadcrumb trail shown in the uppercase mono kicker above each docs page's `<h1>`. */
export function breadcrumbsFor(url: string, fallbackTitle: string): readonly string[] {
  const root = productOf(url) === 'migrate' ? 'Migrate' : 'Docs';
  const topItems = root === 'Migrate' ? migrateItems : reyloItems;
  for (const item of topItems) {
    if (item.href === url) return [root, item.title];
    if (item.items?.some((child) => child.href === url)) return [root, item.title];
  }
  return [root, fallbackTitle];
}
