import { defineSite } from 'darjeeling/site';
import { ogLogo, ogMark } from './components/og-logo';
import { docsUrl, githubUrl, introUrl, siteTitle, siteUrl } from './lib/layout.shared';
import { ogAlt } from './lib/og';

// What Reylo's docs are, for Darjeeling (darjeeling/README.md, "A site's config"): the 404 page,
// robots.txt, the manifest and the structured data come from it. The site routes its pages itself
// (vite.config.ts), so this gives Darjeeling each page's address and the look of the link preview it
// draws for every page but the intro, which keeps the homepage's card
// (app/routes/opengraph-image.tsx): the glowing yellow wordmark, the title in Geist, and the mark
// blown up and faded on the site's dark page (components/og-logo.tsx).
export default defineSite({
  name: 'Reylo',
  url: siteUrl,
  repo: githubUrl,
  title: siteTitle,
  description: 'Type-safe SQL, with types inferred from your live database.',
  pageUrl: (slug) => `${siteUrl}${docsUrl(slug ? `/${slug}` : '/')}`,
  author: { name: 'Colin McDonnell', url: 'https://github.com/colinhacks' },
  x: { creator: '@colinhacks' },
  nav: [
    { label: 'Docs', href: introUrl },
    { label: 'Playground', href: '/play' },
    { label: 'Migrate', href: '/migrate' },
    { label: 'Blog', href: '/blog' },
  ],
  editBase: `${githubUrl}/blob/main/site/content/docs`,
  variadic: true,
  footer: '© 2026 Pullfrog, Inc. · MIT',
  /** The home-screen tile's background, the page's own (public/icon-*.png, written by brand/mark.ts). */
  color: '#0e0e0e',
  ogAlt,
  og: {
    logo: ogLogo,
    mark: ogMark,
    fonts: [{ name: 'Geist', file: 'assets/fonts/Geist-600.ttf', weight: 600 }],
    titleFont: 'Geist',
    colors: { background: '#0e0e0e', title: '#fafafa', mark: 'rgba(251, 196, 14, 0.2)' },
    sections: {
      '/docs/migrate/usage#api': {
        title: '`migrate(db)`',
        name: 'Reylo Migrate',
        description: 'Run migrations from your application code instead of the CLI.',
      },
      '/docs/postgres#effect': {
        title: '`reylo/effect`',
        description: 'Run typed Reylo queries inside Effect with reylo/effect and @effect/sql-pg using SqlClient from context.',
      },
      '/docs/configuration#jscodecs': {
        description: 'Configure the TypeScript types Reylo uses for decimals, dates, bytes, and other value families in .reylo.yaml.',
      },
      '/docs/configuration#migrateschema': {
        description: "Read Reylo Migrate's desired SQL schema from a command or custom source in .reylo.yaml instead of reylo/schema.sql.",
      },
      '/docs/typescript#editors': {
        title: 'Go to definition',
        description: 'Jump from a TypeScript query row property to its column in the .sql file, and find references back from SQL.',
      },
      '/docs/typescript/inference#json-parameters': {
        title: 'JSON parameters',
        description: 'Infer TypeScript types and validate values at runtime from a JSON Schema cast or a Postgres column check constraint.',
      },
      '/docs/typescript/inference#structured-parameters': {
        title: 'Structured parameters',
        description: 'Pass typed arrays or objects with ::rows(...) and ::row(...) for bulk inserts with per-row database defaults.',
      },
      '/docs/turso#turso-engine': {
        title: 'Turso engine',
        description: "Run typed SQLite queries in-process on Turso's database engine (@tursodatabase/database) with Reylo.",
      },
    },
  },
  software: { language: ['TypeScript', 'Rust', 'SQL'], platform: 'Node.js', license: 'https://opensource.org/licenses/MIT' },
});
