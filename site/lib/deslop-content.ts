// Pure client- and build-safe metadata, types, and UI constants for Database Deslop.
// Zero duplicated rule prose or stack pack Markdown lives here — all canonical Markdown is staged
// into `site/.deslop/` by `scripts/deslop-source.ts` and read on the server by `lib/deslop-loader.ts`.

export const DESLOP_REPO_URL = 'https://github.com/reylosql/database-deslop';
export const DESLOP_REFS_BASE_URL = `${DESLOP_REPO_URL}/blob/main/skills/database-deslop/references`;
export const DESLOP_CLI_COMMAND = 'npx skills add reylosql/database-deslop';

export type RuleTag = 'audit' | 'design';

export type DeslopRule = {
  number: number;
  title: string;
  tag: RuleTag;
  body: string;
};

export type DeslopCategory = {
  id: string;
  title: string;
  shortTitle: string;
  range: string;
  rules: DeslopRule[];
};

export type CodeToken = [text: string, light: string, dark: string];
export type CodeLine = CodeToken[];

export type ExampleLang = 'sql' | 'ts' | 'sh' | 'yaml';

export type HighlightedExample = {
  lang: ExampleLang;
  avoidLabel: string;
  avoid: CodeLine[];
  useLabel: string;
  use: CodeLine[];
};

export type DeslopPackGroup = 'orm' | 'driver' | 'dialect' | 'runtime';

export type DeslopPackMeta = {
  slug: string;
  label: string;
  monoLabel?: boolean;
  group: DeslopPackGroup;
  file: string;
  scope: string;
};

export type DeslopCoreGuide = {
  file: string;
  label: string;
  url: string;
};

export type InstallTab = {
  id: string;
  label: string;
  command: string;
  note: string;
};

export type PackListItem = {
  text: string;
  children?: PackListItem[];
};

export type PackDocBlock =
  | { type: 'heading'; level: 2 | 3; id: string; text: string }
  | { type: 'paragraph'; text: string }
  | { type: 'list'; ordered: boolean; items: PackListItem[] }
  | { type: 'code'; lang: string; lines: CodeLine[]; raw: string }
  | { type: 'blockquote'; text: string }
  | { type: 'table'; headers: string[]; rows: string[][] };

export type PackTocItem = {
  title: string;
  url: string;
  depth: number;
};

export type ParsedPackPage = {
  pack: DeslopPackMeta;
  title: string;
  plainTitle: string;
  verified: string;
  intro: string;
  blocks: PackDocBlock[];
  toc: PackTocItem[];
  rawMarkdown: string;
  githubUrl: string;
  rawUrl: string;
};

export const DESLOP_PACK_GROUP_LABELS: Record<DeslopPackGroup, { title: string }> = {
  orm: { title: 'ORMs' },
  driver: { title: 'Drivers' },
  dialect: { title: 'Dialects' },
  runtime: { title: 'Runtimes' },
};

export const DESLOP_PACK_GROUP_ORDER: readonly DeslopPackGroup[] = ['orm', 'driver', 'dialect', 'runtime'];

/** Canonical 19 split stack packs from `reylosql/database-deslop/skills/database-deslop/references/`. */
export const DESLOP_PACKS: readonly DeslopPackMeta[] = [
  // ORMs (8)
  {
    slug: 'prisma',
    label: 'Prisma',
    group: 'orm',
    file: 'orm/prisma.md',
    scope: 'Prisma 6 / 7 — Postgres, MySQL, SQLite',
  },
  {
    slug: 'drizzle',
    label: 'Drizzle',
    group: 'orm',
    file: 'orm/drizzle.md',
    scope: 'Drizzle ORM 0.3x–0.4x — Postgres, MySQL, SQLite',
  },
  {
    slug: 'kysely',
    label: 'Kysely',
    group: 'orm',
    file: 'orm/kysely.md',
    scope: 'Kysely 0.27–0.29 — Postgres, MySQL, SQLite',
  },
  {
    slug: 'knex',
    label: 'Knex',
    group: 'orm',
    file: 'orm/knex.md',
    scope: 'Knex 2–3 — Postgres, MySQL, SQLite',
  },
  {
    slug: 'typeorm',
    label: 'TypeORM',
    group: 'orm',
    file: 'orm/typeorm.md',
    scope: 'TypeORM 0.3 / 1.1 — Postgres, MySQL, SQLite',
  },
  {
    slug: 'sequelize',
    label: 'Sequelize',
    group: 'orm',
    file: 'orm/sequelize.md',
    scope: 'Sequelize 6 — Postgres, MySQL, SQLite',
  },
  {
    slug: 'mikro-orm',
    label: 'MikroORM',
    group: 'orm',
    file: 'orm/mikro-orm.md',
    scope: 'MikroORM 5–6 — Postgres, MySQL, SQLite',
  },
  {
    slug: 'reylo',
    label: 'Reylo',
    group: 'orm',
    file: 'orm/reylo.md',
    scope: 'Reylo .sql imports & Migrate — Postgres, MySQL, SQLite',
  },
  // Drivers (8)
  {
    slug: 'pg',
    label: 'pg',
    monoLabel: true,
    group: 'driver',
    file: 'driver/pg.md',
    scope: 'node-postgres 8.x — Postgres',
  },
  {
    slug: 'postgres-js',
    label: 'postgres.js',
    monoLabel: true,
    group: 'driver',
    file: 'driver/postgres-js.md',
    scope: 'postgres 3.x / 4.2 — Postgres',
  },
  {
    slug: 'mysql2',
    label: 'mysql2',
    monoLabel: true,
    group: 'driver',
    file: 'driver/mysql2.md',
    scope: 'mysql2 3.x / mysql2/promise — MySQL',
  },
  {
    slug: 'better-sqlite3',
    label: 'better-sqlite3',
    monoLabel: true,
    group: 'driver',
    file: 'driver/better-sqlite3.md',
    scope: 'better-sqlite3 13.x — SQLite',
  },
  {
    slug: 'node-sqlite',
    label: 'node:sqlite',
    monoLabel: true,
    group: 'driver',
    file: 'driver/node-sqlite.md',
    scope: 'Node built-in DatabaseSync — SQLite',
  },
  {
    slug: 'libsql',
    label: '@libsql/client',
    monoLabel: true,
    group: 'driver',
    file: 'driver/libsql.md',
    scope: '@libsql/client — Turso & libSQL',
  },
  {
    slug: 'supabase-js',
    label: 'supabase-js',
    monoLabel: true,
    group: 'driver',
    file: 'driver/supabase-js.md',
    scope: '@supabase/supabase-js 2.x — PostgREST & Postgres',
  },
  {
    slug: 'planetscale',
    label: 'PlanetScale',
    monoLabel: false,
    group: 'driver',
    file: 'driver/planetscale.md',
    scope: '@planetscale/database 1.19 / 2.0 — Vitess MySQL',
  },
  // Dialects (2)
  {
    slug: 'mysql',
    label: 'MySQL',
    group: 'dialect',
    file: 'dialect/mysql.md',
    scope: 'MySQL 8.0.16+ / 8.4 — dialect forms of core rules',
  },
  {
    slug: 'sqlite',
    label: 'SQLite',
    group: 'dialect',
    file: 'dialect/sqlite.md',
    scope: 'SQLite 3.37+ / 3.38+ — SQLite, D1, and libSQL',
  },
  // Runtimes (1)
  {
    slug: 'runtimes',
    label: 'Runtimes & caching',
    group: 'runtime',
    file: 'runtime/runtimes.md',
    scope: 'Cloudflare Workers, Hyperdrive, D1, Vercel, Bun, PgBouncer, Next.js',
  },
];

export const DESLOP_PACK_SLUGS: readonly string[] = DESLOP_PACKS.map((p) => p.slug);

export function findDeslopPack(slug: string): DeslopPackMeta | undefined {
  return DESLOP_PACKS.find((p) => p.slug === slug);
}

export const DESLOP_CORE_GUIDES: readonly DeslopCoreGuide[] = [
  {
    file: 'modeling-and-primitives.md',
    label: 'modeling-and-primitives.md',
    url: `${DESLOP_REFS_BASE_URL}/modeling-and-primitives.md`,
  },
  {
    file: 'migrations-and-ddl.md',
    label: 'migrations-and-ddl.md',
    url: `${DESLOP_REFS_BASE_URL}/migrations-and-ddl.md`,
  },
  {
    file: 'access-and-tenancy.md',
    label: 'access-and-tenancy.md',
    url: `${DESLOP_REFS_BASE_URL}/access-and-tenancy.md`,
  },
  {
    file: 'transactions-and-concurrency.md',
    label: 'transactions-and-concurrency.md',
    url: `${DESLOP_REFS_BASE_URL}/transactions-and-concurrency.md`,
  },
  {
    file: 'dialects-and-indexing.md',
    label: 'dialects-and-indexing.md',
    url: `${DESLOP_REFS_BASE_URL}/dialects-and-indexing.md`,
  },
  {
    file: 'orm-and-round-trips.md',
    label: 'orm-and-round-trips.md',
    url: `${DESLOP_REFS_BASE_URL}/orm-and-round-trips.md`,
  },
];

export const DESLOP_INSTALL_TABS: InstallTab[] = [
  {
    id: 'skills',
    label: 'npx skills',
    command: 'npx skills add reylosql/database-deslop',
    note: 'Installs the skill + all 6 core guides and 19 stack packs via the Skills CLI.',
  },
  {
    id: 'claude',
    label: 'Claude Code',
    command: '/plugin install database-deslop --marketplace reylosql/database-deslop',
    note: 'Run inside Claude Code to install from the reylosql/database-deslop marketplace.',
  },
  {
    id: 'degit',
    label: 'degit',
    command: 'npx degit reylosql/database-deslop/skills/database-deslop .agents/skills/database-deslop',
    note: 'Copies the pure-Markdown skill directory straight into your repository.',
  },
  {
    id: 'curl',
    label: 'curl /deslop.md',
    command: 'curl -fsSL https://reylo.dev/deslop.md',
    note: 'Fetches the self-contained rulebook directly as text/markdown.',
  },
];

export const DESLOP_USAGE_PROMPTS = `# PR or branch diff review
Audit the schema, migrations, and queries in this branch diff with database-deslop.

# Full codebase audit
Audit this codebase's database layer with database-deslop and prioritize confirmed defects.

# Schema design
Design the billing and webhook tables with database-deslop, including accept and reject SQL fixtures.`;
