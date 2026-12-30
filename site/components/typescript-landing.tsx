import { useState, type CSSProperties, type ReactNode } from 'react';
import data from 'virtual:home-examples';
import { DATABASES, HOSTS } from './host-logos';
import { Foot, Install, Nav } from './home-chrome';
import { HowItWorksDiagram } from './how-it-works-diagram';
import { Card, Code, EXAMPLES, InferenceExamples, TableHover, Tokens, type Dialect } from './inference-examples';
import { FileIcon, Row } from './migrate-landing';
import type { Line } from '@/lib/home-examples';
import { githubUrl } from '@/lib/layout.shared';
import './home-landing.css';
import './typescript-landing.css';

/*
 * Reylo for TypeScript's landing page, at /typescript (app/routes/typescript.tsx): the TypeScript
 * story as a product page of its own, in the Migrate landing's language (the `.ml` and `.rh`
 * styles of home-landing.css). A hero split in half, the words on the left and on the right
 * get_author.sql over the main.ts that imports it, the type of `author` in a hover; the databases
 * and hosts it works with; the Inference section's examples in one TypeScript-only inference card;
 * then its features, each a row beside what it does, the sides alternating; and a call to action
 * to its docs. TypeScript only: no language switch, panel, or tab, whatever the site's choice of
 * language. Every statement, type, and error is the docs' own, captured (lib/home-examples.ts),
 * except the agent row's edit. Nothing here reads the scroll position.
 */

/** The docs this page's links open: Reylo for TypeScript's page. */
const DOCS = '/docs/typescript';

const NAV_LINKS: [label: string, href: string][] = [
  ['Docs', DOCS],
  ['Playground', '/play'],
  ['Migrate', '/migrate'],
  ['Blog', '/blog'],
];

const FOOT_LINKS: [label: string, href: string][] = [
  ['Docs', DOCS],
  ['Rust', '/rust'],
  ['Inference', '/docs/typescript/inference'],
  ['Playground', '/play'],
  ['Migrate', '/migrate'],
  ['Reylo', '/'],
  ['Blog', '/blog'],
  ['GitHub', githubUrl],
  ['npm', 'https://www.npmjs.com/package/reylo'],
];

export function TypeScriptLanding({ stars, agentPrompt }: { stars?: number; agentPrompt?: string }) {
  return (
    <TableHover>
      <div className="ml rh ts-landing">
        <Nav stars={stars} links={NAV_LINKS} />
        <Hero agentPrompt={agentPrompt} />
        <Logos />
        <section className="rh-part">
          <PartHead chip="Inference engine" title="SQL queries, fully typed">
            Reylo infers type information from SQL queries, against a live database.
          </PartHead>
          <InferenceExamples language="TypeScript" />
          <Features />
        </section>
        <div className="rh-cta-sep" aria-hidden="true" />
        <section className="ml-end rh-end">
          <h2>Ship faster with Reylo</h2>
          <Install centered docs={DOCS} />
        </section>
        <Foot links={FOOT_LINKS} />
      </div>
    </TableHover>
  );
}

/* ── The hero ───────────────────────────────────────────────────────────── */

/** The words on the left; on the right the intro's statement and, under it, indented, the main.ts that imports it, with the type of `author` in a hover. */
function Hero({ agentPrompt }: { agentPrompt?: string }) {
  return (
    <header className="ml-hero rh-hero-split">
      <div className="ml-hero-words">
        <h1 className="ml-h1 rh-h1 ts-h1">
          <span>Reylo for</span> <em>TypeScript</em>
        </h1>
        <p className="ml-lede">
          Import <code>.sql</code> files into TypeScript, fully typed.
        </p>
        <Install docs={DOCS} agentPrompt={agentPrompt} />
      </div>
      <div className="ml-hero-visual rh-import">
        <div className="ml-pair">
          <div className="ml-win ml-editor">
            <div className="ml-bar">
              <FileIcon />
              get_author.sql
            </div>
            <pre className="rh-code">
              <Code lines={data.intro.sql} tables={data.intro.tables} />
            </pre>
          </div>
          <div className="ml-win ml-under rh-import-ts">
            <div className="ml-bar">
              <FileIcon />
              main.ts
            </div>
            <pre className="rh-code">
              <Code lines={data.intro.ts} />
            </pre>
            <div className="rh-hover">
              <pre className="rh-code">
                <Code lines={data.intro.type} />
              </pre>
            </div>
          </div>
        </div>
      </div>
    </header>
  );
}

/** The head of the part, centred, with room above and below it: a chip naming what it is, its headline and a sentence. */
function PartHead({ chip, title, children }: { chip: string; title: string; children: ReactNode }) {
  return (
    <header className="rh-part-head">
      <div className="rh-section-head">
        <span className="rh-chip">{chip}</span>
        <h2>{title}</h2>
        <p>{children}</p>
      </div>
    </header>
  );
}

/* ── The features ───────────────────────────────────────────────────────── */

/** Reylo's features, each a row beside what it does, the sides alternating. */
function Features() {
  const rows: { title: string; visual: ReactNode; body: ReactNode }[] = [
    {
      title: 'SQL-first',
      visual: <SqlFirst />,
      body: <p>No lossy DSL and no CRUD-limited ORM. Reylo gives you (and your agents) back the freedom to write complex queries without sacrificing DRY.</p>,
    },
    {
      title: 'No hand-written types',
      visual: (
        <div className="ts-diagram">
          <HowItWorksDiagram stacked typescriptOnly />
        </div>
      ),
      body: (
        <p>
          Parameters (including <a href="/docs/typescript/inference#nullable-parameters">nullable and optional parameters</a>), columns, nullability, and cardinality come from the database's own analysis of each query.
        </p>
      ),
    },
    {
      title: 'Checked against your database',
      visual: <ErrorWindow />,
      body: (
        <p>
          A misspelled column is a type error at its line and column, and so is a wrong argument to <code>.run()</code>.
        </p>
      ),
    },
    {
      title: 'Agent-friendly',
      visual: <AgentEdit />,
      body: <p>A query and its types are one file. An agent edits the SQL, and the types follow, with nothing else to update.</p>,
    },
    {
      title: 'Postgres, MySQL, SQLite, and more',
      visual: <Dialects />,
      body: <p>Each in its own dialect, plus ClickHouse and SQL Server in preview, on Neon, Supabase, PlanetScale, Cloudflare D1, Turso, and more.</p>,
    },
    {
      title: 'Your own driver',
      visual: <Drivers />,
      body: (
        <p>
          Comes with a client for Postgres, MySQL, and SQLite, or runs on your own: <code>pg</code>, postgres.js, Bun.sql, Neon, <code>mysql2</code>, <code>mariadb</code>, PlanetScale, <code>better-sqlite3</code>, <code>node:sqlite</code>, libSQL, Cloudflare D1, <code>@clickhouse/client</code>, <code>mssql</code>, and more, or through Drizzle and Knex.
        </p>
      ),
    },
  ];
  return rows.map((r, i) => (
    <Row key={r.title} n={i + 1} title={r.title} visual={r.visual} flip={i % 2 === 1}>
      {r.body}
    </Row>
  ));
}

/** The Subqueries section's first query, a column computed from related rows, over the type it returns. */
function SqlFirst() {
  const variant = EXAMPLES.find((e) => e.id === 'subqueries')?.variants.postgres;
  if (!variant) return null;
  return (
    <div className="ml-pair rh-import rh-sqlfirst" aria-hidden="true">
      <div className="ml-win ml-editor">
        <div className="ml-bar">
          <FileIcon />
          {variant.file}
        </div>
        <pre className="rh-code">
          <Code lines={variant.sql} tables={variant.tables} />
        </pre>
      </div>
      <div className="ml-win ml-under rh-returns">
        <div className="ml-bar">Returns</div>
        <pre className="rh-code">
          <Code lines={variant.returns} />
        </pre>
      </div>
    </div>
  );
}

/** The editor section's misspelled statement, the misspelling underlined, and the error an editor shows under it. */
function ErrorWindow() {
  const { file, sql, line, start, end, message, source } = data.error;
  return (
    <div className="ml-win rh-error" aria-hidden="true">
      <div className="ml-bar">
        <FileIcon />
        {file}
      </div>
      <pre className="rh-code">
        {sql.map((tokens, i) => {
          if (i !== line) {
            return (
              <span key={i} className="rh-line">
                <Tokens line={tokens} />
                {'\n'}
              </span>
            );
          }
          // The line split at the error's columns (1-based, the end exclusive), the middle underlined.
          const text = tokens.map((t) => t[0]).join('');
          const cut = (from: number, to: number) => {
            const out: Line = [];
            let at = 0;
            for (const t of tokens) {
              const s = Math.max(from, at);
              const e = Math.min(to, at + t[0].length);
              if (s < e) out.push([t[0].slice(s - at, e - at), t[1], t[2]]);
              at += t[0].length;
            }
            return out;
          };
          return (
            <span key={i} className="rh-line">
              <Tokens line={cut(0, start - 1)} />
              <span className="rh-squiggle">
                <Tokens line={cut(start - 1, end - 1)} />
              </span>
              <Tokens line={cut(end - 1, text.length)} />
              {'\n'}
            </span>
          );
        })}
      </pre>
      <div className="rh-diag" style={{ '--rh-at': line, '--rh-col': start - 1 } as CSSProperties}>
        <span>{message}</span> <span className="rh-diag-src">{source}</span>
      </div>
    </div>
  );
}

/**
 * An agent's edit: `u.email` added to get_author.sql's select list, and under it the main.ts that
 * imports it, the type of `author` now holding `email`. The type is the intro's captured one with
 * `email` written in from the schema's note on its column (lib/home-examples.ts).
 */
function AgentEdit() {
  const { before, after, rest, type, added } = data.edit;
  return (
    <div className="ml-pair rh-import rh-agent">
      <div className="ml-win ml-editor">
        <div className="ml-bar">
          <FileIcon />
          get_author.sql
        </div>
        <pre className="ml-code">
          <span className="ml-l ml-del" data-g="-">
            <Tokens line={before} />
          </span>
          <span className="ml-l ml-add" data-g="+">
            <Tokens line={after} />
          </span>
          {rest.map((l, i) => (
            <span key={i} className="ml-l" data-g=" ">
              <Tokens line={l} />
            </span>
          ))}
        </pre>
      </div>
      <div className="ml-win ml-under rh-import-ts" aria-hidden="true">
        <div className="ml-bar">
          <FileIcon />
          main.ts
        </div>
        <pre className="rh-code">
          <Code lines={data.intro.ts} />
        </pre>
        <div className="rh-hover">
          <pre className="rh-code">
            {type.map((l, i) => (
              <span key={i} className={i === added ? 'rh-tline rh-added' : 'rh-tline'}>
                <Tokens line={l} />
              </span>
            ))}
          </pre>
        </div>
      </div>
    </div>
  );
}

/** One example across dialects, behind the docs' database switch: JSON aggregation, which each writes its own way. */
function Dialects() {
  const example = EXAMPLES.find((e) => e.id === 'json' && Object.keys(e.variants).length >= 3) ?? EXAMPLES.find((e) => Object.keys(e.variants).length >= 3)!;
  const [dialect, setDialect] = useState<Dialect>('postgres');
  return <Card variant={example.variants[dialect]!} dialects={Object.keys(example.variants) as Dialect[]} dialect={dialect} onDialect={setDialect} language="TypeScript" />;
}

/** The Usage section's main.ts for each driver, as tabs over an editor; none turns by itself. */
function Drivers() {
  const [at, setAt] = useState(0);
  return (
    <div className="ml-win ml-kinds rh-drivers">
      <div className="ml-bar">
        <FileIcon />
        main.ts
      </div>
      <div className="ml-tabs" role="tablist">
        {data.drivers.map((d, i) => (
          <button key={`${d.name}:${d.dialect}`} type="button" role="tab" aria-selected={i === at} className={i === at ? 'on' : undefined} onClick={() => setAt(i)}>
            {d.name}
          </button>
        ))}
      </div>
      <div className="ml-stack">
        {data.drivers.map((d, i) => (
          <pre key={`${d.name}:${d.dialect}`} className="ml-sql rh-code" data-on={i === at || undefined}>
            <Code lines={d.ts} />
          </pre>
        ))}
      </div>
    </div>
  );
}

/* ── The databases and hosts ────────────────────────────────────────────── */

/** The databases and hosts in two even desktop rows; on phones, CSS collapses them into a 3-up database row over a 2×4 host grid. */
const LOGOS = [...DATABASES.map((logo) => ({ logo, kind: 'db' as const })), ...HOSTS.map((logo) => ({ logo, kind: 'host' as const }))];
const LOGO_ROWS = [LOGOS.slice(0, Math.ceil(LOGOS.length / 2)), LOGOS.slice(Math.ceil(LOGOS.length / 2))];

/** Under the hero, the databases and hosts Reylo works with, under a small title that says so. */
function Logos() {
  return (
    <section className="rh-logos" aria-labelledby="ts-works-with">
      <h2 id="ts-works-with" className="rh-logos-title">
        Works with
      </h2>
      <div className="rh-logos-rows">
        {LOGO_ROWS.map((row, i) => (
          <div key={i} className="rh-logos-row">
            {row.map(({ logo: t, kind }) => (
              <span key={t.name} className={kind === 'db' ? 'rh-logo-db' : 'rh-logo-host'} title={t.name}>
                <svg viewBox={t.viewBox} fill="currentColor" aria-hidden="true">
                  {t.paths.map((d) => (
                    <path key={d} d={d} />
                  ))}
                </svg>
                {t.name.replace(/ and Aurora$/, '')}
              </span>
            ))}
          </div>
        ))}
      </div>
    </section>
  );
}
