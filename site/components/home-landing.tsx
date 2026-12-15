import { createContext, useContext, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import data from 'virtual:home-examples';
import { CompareTable } from './compare-table';
import { Check, Chevron, DatabaseLogo, useDatabaseMenu } from './database-menu';
import { Crosshairs, Foot, Install, NEWS, Nav, StickyAnnouncementBar, type InstallMethod } from './home-chrome';
import { DIALECT_LOGOS } from './dialect-logos';
import { HOSTS } from './host-logos';
import { HowItWorksDiagram } from './how-it-works-diagram';
import {
  DialectMigrations,
  FileIcon,
  HAND_CHANGE,
  INIT,
  INTROSPECT,
  LockFile,
  PUSH,
  RENAMES,
  SchemaKinds,
  SchemaToMigration,
  TermWindow,
  finished,
} from './migrate-landing';
import { MIGRATE_MARK_DARK, MIGRATE_MARK_LIGHT } from './product-switcher';
import { wordmark } from './wordmark';
import { DIALECT_BADGES, type DialectName } from '@/lib/dialects';
import type { HomeExample, HomeVariant, Line } from '@/lib/home-examples';
import './home-landing.css';
import './home-blueprint.css';

/*
 * The homepage, at / (app/routes/home.tsx), for Reylo and Reylo Migrate together: a sticky top
 * announcement bar above the nav, continuous 1024px (16 × 64px) vertical blueprint rails with `+`
 * drafting crosshairs and glowing yellow beat indices, a centered open-mark hero over a 64px grid,
 * Beat 01 pairing framed Reylo Engine and Reylo Migrate cards, twelve unboxed sentence-and-visual
 * beats flowing from Reylo Engine into Reylo Migrate, and the closing install call to action.
 * Every statement, type, and error is captured from the docs (lib/home-examples.ts), except the
 * agent beat's edit. Nothing reads the scroll position; no tab or dialect turns by itself.
 */

type Dialect = 'postgres' | 'mysql' | 'sqlite' | 'sqlserver';

export { NEWS };

const HERO_TAGLINE = 'A SQL-first toolkit for inference, codegen, and migrations';

/** Primary homepage install methods: cross-system CLI first (`curl`, Homebrew, PowerShell), plus npm. */
const HOME_INSTALLS: readonly InstallMethod[] = [
  { label: 'curl', command: 'curl -fsSL https://reylo.dev/install.sh | sh' },
  { label: 'Homebrew', command: 'brew install reylosql/tap/reylo' },
  { label: 'PowerShell', command: 'irm https://reylo.dev/install.ps1 | iex', prompt: '>' },
  { label: 'npm', command: 'npm i reylo' },
];

/** The examples the homepage shows, by the Inference section's anchors, in its order. Named parameters are left out: `:name` is Reylo's addition to SQL, not what Reylo infers. */
const SHOWN = [
  'left-joins',
  'left-joins:2',
  'computed-columns',
  'nullable-parameters',
  'filtering-by-a-list',
  'unique-keys',
  'aggregates',
  'aggregates:2',
  'window-functions',
  'subqueries',
  'returning-inserts',
  'returning-inserts:2',
  'returning-inserts:4',
  'unions',
  'json',
  'json-schema',
  // The longest queries last, so that clicking through in order meets the short ones first.
  'oneof',
  'bulk-inserts',
  'nested-fetching',
  'typed-json:2',
];

/** A tab's own name and caption where the card is a later one in its section, whose heading and lede lean on the card before it. */
const OWN: Record<string, { title?: string; lede?: string }> = {
  'left-joins:2': { title: 'Narrowing in where' },
  'aggregates:2': { title: 'Rollups' },
  'returning-inserts:2': { title: 'Upserts', lede: 'An upsert returns one row, whether it inserts the row or updates it.' },
  'returning-inserts:4': { title: 'Old and new' },
};

const EXAMPLES = SHOWN.map((id) => data.examples.find((e) => e.id === id))
  .filter((e): e is HomeExample => !!e)
  .map((e) => ({ ...e, ...OWN[e.id] }));

const DIALECT_NAMES: Record<Dialect, DialectName> = { postgres: 'Postgres', mysql: 'MySQL', sqlite: 'SQLite', sqlserver: 'SQL Server' };

type Beat = {
  id: string;
  heading: ReactNode;
  note?: ReactNode;
  width?: 'code' | 'medium' | 'wide';
  visual: ReactNode;
};

/* ── Blueprint chrome ───────────────────────────────────────────────────── */

/** Glowing Reylo emblem with near gold and far amber bloom. */
function GlowingMark() {
  return (
    <svg viewBox="0 0 400 235.47" fill="currentColor" aria-hidden="true" className="rh-bp-mark">
      <defs>
        <filter id="rh-hero-bloom" x="-45%" y="-65%" width="190%" height="230%" colorInterpolationFilters="sRGB">
          <feGaussianBlur in="SourceAlpha" stdDeviation="9" result="near" />
          <feFlood className="hero-bloom-near" />
          <feComposite in2="near" operator="in" result="nearLight" />
          <feGaussianBlur in="SourceAlpha" stdDeviation="24" result="far" />
          <feFlood className="hero-bloom-far" />
          <feComposite in2="far" operator="in" result="farLight" />
          <feMerge>
            <feMergeNode in="farLight" />
            <feMergeNode in="nearLight" />
            <feMergeNode in="SourceGraphic" />
          </feMerge>
        </filter>
      </defs>
      <path d={wordmark.mark} filter="url(#rh-hero-bloom)" />
    </svg>
  );
}

function Hero({ agentPrompt }: { agentPrompt?: string }) {
  return (
    <header className="rh-bp-band rh-bp-hero">
      <Crosshairs />
      <div className="rh-bp-bg" aria-hidden="true">
        <div className="rh-bp-grid" />
        <div className="rh-bp-aura" />
      </div>
      <div className="rh-bp-hero-inner">
        <GlowingMark />
        <h1 className="rh-bp-word">Reylo</h1>
        <p className="rh-bp-tagline">{HERO_TAGLINE}</p>
        <div className="rh-hero-actions">
          <Install methods={HOME_INSTALLS} centered agentPrompt={agentPrompt} primaryAgentPrompt />
        </div>
      </div>
    </header>
  );
}

/** Supported databases shown directly beneath the hero inside the blueprint rails. */
const HERO_DATABASES: readonly { name: keyof typeof DIALECT_LOGOS; href: string; preview?: boolean }[] = [
  { name: 'Postgres', href: '/docs/postgres' },
  { name: 'MySQL', href: '/docs/mysql' },
  { name: 'SQLite', href: '/docs/sqlite' },
  { name: 'SQL Server', href: '/docs/sqlserver', preview: true },
  { name: 'ClickHouse', href: '/docs/clickhouse', preview: true },
];

function DatabaseStrip() {
  return (
    <div className="rh-bp-band rh-bp-dbs" role="region" aria-label="Supported databases">
      <Crosshairs />
      <span className="rh-bp-dbs-label">Works with</span>
      <div className="rh-bp-dbs-list">
        {HERO_DATABASES.map(({ name, href, preview }) => {
          const logo = DIALECT_LOGOS[name];
          return (
            <a key={name} href={href} className="rh-bp-db">
              <svg viewBox={logo.viewBox} fill="currentColor" aria-hidden="true">
                {logo.paths.map((d) => (
                  <path key={d} d={d} />
                ))}
              </svg>
              <span>{name}</span>
              {preview && <span className="rh-bp-db-preview">Preview</span>}
            </a>
          );
        })}
      </div>
    </div>
  );
}

/* ── Beat 01: Reylo Engine + Reylo Migrate overview cards ───────────────── */

function EngineTile() {
  return (
    <span className="rh-prod-tile" aria-hidden="true">
      <svg viewBox="0 0 400 235.47" fill="currentColor" className="rh-prod-svg-reylo">
        <path d={wordmark.mark} />
      </svg>
    </span>
  );
}

function MigrateTile() {
  return (
    <span className="rh-prod-tile" aria-hidden="true">
      <svg viewBox="0 0 100 100" fill="currentColor" className="rh-prod-svg-migrate">
        <path className="reylo-migrate-mark-light" d={MIGRATE_MARK_LIGHT} />
        <path className="reylo-migrate-mark-dark" d={MIGRATE_MARK_DARK} />
      </svg>
    </span>
  );
}

function DownArrowIcon() {
  return (
    <svg className="rh-ov-arrow" viewBox="0 0 16 16" aria-hidden="true">
      <path d="M8 2.5v11M3.5 9 8 13.5 12.5 9" />
    </svg>
  );
}

type EngineCardData = {
  id: 'engine' | 'migrate';
  title: string;
  body: ReactNode;
  cta: string;
  href: string;
  snippet: ReactNode;
};

const ENGINE_CARDS: readonly EngineCardData[] = [
  {
    id: 'engine',
    title: 'Reylo Engine',
    body: (
      <>
        Infers types for <code>.sql</code> files from your live database, or generates typed code with <code>reylo generate</code>.
      </>
    ),
    cta: 'Explore inference',
    href: '#import',
    snippet: (
      <pre className="rh-ov-code" aria-hidden="true">
        <span className="rh-ov-line">
          <span className="rh-pk-kw">import</span> getUser <span className="rh-pk-kw">from</span> <span className="rh-pk-str">&quot;./get_user.sql&quot;</span>;
        </span>
        <span className="rh-ov-line">
          <span className="rh-pk-kw">const</span> user = <span className="rh-pk-kw">await</span> getUser.<span className="rh-pk-fn">run</span>(db, {'{'} id: 1 {'}'});
        </span>
        <span className="rh-ov-line rh-pk-mu">{'// ^? { id: number; name: string } | null'}</span>
      </pre>
    ),
  },
  {
    id: 'migrate',
    title: 'Reylo Migrate',
    body: (
      <>
        Diffs a declarative <code>schema.sql</code> against a shadow database to generate editable SQL migrations, with optional ordering in <code>reylo.lock</code>.
      </>
    ),
    cta: 'Explore migrations',
    href: '#migrate',
    snippet: (
      <pre className="rh-ov-code" aria-hidden="true">
        <span className="rh-ov-line">
          <span className="rh-pk-mu">$</span> reylo migrate new add_bio
        </span>
        <span className="rh-ov-line">
          <span className="rh-pk-ok">✓</span> Wrote reylo/migrations/20261104_add_bio.sql
        </span>
        <span className="rh-ov-line">
          <span className="rh-pk-ok">✓</span> Applied 1 migration · reylo.lock updated
        </span>
      </pre>
    ),
  },
];

function OverviewCards() {
  return (
    <div className="rh-ov-grid">
      {ENGINE_CARDS.map((card) => (
        <a key={card.id} href={card.href} className="rh-ov-card">
          <div className="rh-ov-card-head">
            {card.id === 'engine' ? <EngineTile /> : <MigrateTile />}
            <h3 className="rh-ov-title">{card.title}</h3>
          </div>
          <p className="rh-ov-body">{card.body}</p>
          {card.snippet}
          <span className="rh-ov-cta">
            <span>{card.cta}</span>
            <DownArrowIcon />
          </span>
        </a>
      ))}
    </div>
  );
}

/* ── Code & table hover popover ─────────────────────────────────────────── */

/**
 * Highlighted lines, as lib/home-examples.ts tokenized them, each token in its colour by day and by
 * night (`.rh-tok` follows the active light or dark theme across cards and windows). A table's
 * name, where `tables` holds its declaration, is underlined, and shows the declaration on hover or
 * focus.
 */
function Code({ lines, tables }: { lines: Line[]; tables?: Record<string, Line[]> }) {
  const hover = useContext(HoverContext);
  return lines.map((line, i) => (
    <span key={i} className="rh-line">
      {line.map(([text, light, dark, table], j) => {
        const style = { '--l': light, '--d': dark } as CSSProperties;
        const declaration = table ? tables?.[table] : undefined;
        if (!declaration) {
          return (
            <span key={j} className="rh-tok" style={style}>
              {text}
            </span>
          );
        }
        return (
          <span
            key={j}
            className="rh-tok rh-ref"
            style={style}
            tabIndex={0}
            aria-label={`${text}: show its declaration`}
            onMouseEnter={(e) => hover.show(e.currentTarget, declaration)}
            onMouseLeave={hover.hide}
            onFocus={(e) => hover.show(e.currentTarget, declaration)}
            onBlur={hover.hide}
          >
            {text}
          </span>
        );
      })}
      {'\n'}
    </span>
  ));
}

/** One run of tokens, as `Code` draws a line, without the line's break. */
function Tokens({ line }: { line: Line }) {
  return line.map(([text, light, dark], j) => (
    <span key={j} className="rh-tok" style={{ '--l': light, '--d': dark } as CSSProperties}>
      {text}
    </span>
  ));
}

const HoverContext = createContext<{ show: (at: HTMLElement, lines: Line[]) => void; hide: () => void }>({ show: () => {}, hide: () => {} });

/**
 * One popover for the page, as Twoslash shows a type: under the table's name, holding its `create
 * table`. It sits on the page's body, since the card clips what overflows it; it stays while the
 * pointer moves from the name into it, so a long declaration can be scrolled.
 */
function TableHover({ children }: { children: ReactNode }) {
  const [shown, setShown] = useState<{ lines: Line[]; left: number; top: number } | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const keep = () => clearTimeout(timer.current);
  const hide = () => {
    keep();
    timer.current = setTimeout(() => setShown(null), 120);
  };
  const show = (at: HTMLElement, lines: Line[]) => {
    keep();
    const box = at.getBoundingClientRect();
    // As wide as the popover may be (its max-width), kept a gutter in from the window's right edge.
    const width = Math.min(576, window.innerWidth - 32);
    setShown({ lines, left: Math.max(16, Math.min(box.left - 14, window.innerWidth - width - 16)) + window.scrollX, top: box.bottom + 6 + window.scrollY });
  };
  return (
    <HoverContext.Provider value={{ show, hide }}>
      {children}
      {shown &&
        createPortal(
          <div className="rh rh-decl" role="tooltip" style={{ left: shown.left, top: shown.top }} onMouseEnter={keep} onMouseLeave={hide}>
            <pre className="rh-code">
              <Code lines={shown.lines} />
            </pre>
          </div>,
          document.body,
        )}
    </HoverContext.Provider>
  );
}

/* ── Beat visuals ───────────────────────────────────────────────────────── */

/** The intro's get_author.sql over the main.ts that imports it, with the inferred hover type on `author`. */
function ImportVisual() {
  return (
    <div className="rh-import">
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
              <Code lines={data.intro.type} />
            </pre>
          </div>
        </div>
      </div>
    </div>
  );
}

/**
 * The docs' inference card (components/inference-card.tsx, `.reylo-inference-card` in
 * app/global.css), whose styles are scoped to the docs' page: Query, with the database switch at the
 * right of its label's line where the example has more than one database, then Params and Returns in
 * a band under it.
 */
function Card({ variant, dialects, dialect, onDialect, tabs }: { variant: HomeVariant; dialects: Dialect[]; dialect: Dialect; onDialect: (d: Dialect) => void; tabs?: ReactNode }) {
  return (
    <div className="rh-card">
      {tabs}
      <div className="rh-card-row">
        <div className="rh-card-label">Query</div>
        {dialects.length > 1 && <Switch dialects={dialects} dialect={dialect} onDialect={onDialect} />}
        <pre className="rh-code">
          <Code lines={variant.sql} tables={variant.tables} />
        </pre>
      </div>
      <div className="rh-card-types">
        <div className="rh-card-row">
          <div className="rh-card-label">Params</div>
          <pre className="rh-code">
            <Code lines={variant.params ?? [[['void', '#D73A49', '#F97583']]]} />
          </pre>
        </div>
        <div className="rh-card-row">
          <div className="rh-card-label">Returns</div>
          <pre className="rh-code">
            <Code lines={variant.returns} />
          </pre>
        </div>
      </div>
    </div>
  );
}

/** The docs' database switch (components/database-menu.tsx), over the card's own choice of dialect. */
function Switch({ dialects, dialect, onDialect }: { dialects: Dialect[]; dialect: Dialect; onDialect: (d: Dialect) => void }) {
  const { open, shut, trigger, menu } = useDatabaseMenu();
  return (
    <div className="reylo-db-switch rh-switch" data-open={open ? '' : undefined}>
      <span className="reylo-db-value">
        <DatabaseLogo name={DIALECT_NAMES[dialect]} />
        {DIALECT_NAMES[dialect]}
      </span>
      <Chevron />
      <button type="button" className="reylo-db-hit" aria-label={`Database: ${DIALECT_NAMES[dialect]}`} {...trigger} />
      {menu(
        <div role="listbox" aria-label="Database" className="reylo-db-list">
          {dialects.map((d) => (
            <button
              key={d}
              type="button"
              role="option"
              aria-selected={d === dialect}
              data-state={d === dialect ? 'active' : undefined}
              onClick={(e) => {
                onDialect(d);
                shut(e);
              }}
            >
              <DatabaseLogo name={DIALECT_NAMES[d]} />
              <span>{DIALECT_NAMES[d]}</span>
              {DIALECT_BADGES[DIALECT_NAMES[d]] ? <span className="reylo-db-badge">{DIALECT_BADGES[DIALECT_NAMES[d]]}</span> : null}
              <Check />
            </button>
          ))}
        </div>,
      )}
    </div>
  );
}

/** A line of prose with its inline code, as the docs write it in backticks. */
function Prose({ text }: { text: string }) {
  return text.split(/(`[^`]+`)/).map((part, i) => (part.startsWith('`') ? <code key={i}>{part.slice(1, -1)}</code> : part));
}

/**
 * The Inference section's examples in one inference card: their names as tabs across its top, the
 * rows balanced so no name sits alone on one, and the picked example's lede as a caption under it.
 * The card is as tall as its example needs. The reader picks one; none turns by itself.
 */
function Examples() {
  const [at, setAt] = useState(0);
  const [dialect, setDialect] = useState<Dialect>('postgres');
  const example = EXAMPLES[at]!;
  const shown: Dialect = example.variants[dialect] ? dialect : (Object.keys(example.variants)[0] as Dialect);
  const tabs = (
    <div className="rh-tabs" role="tablist" aria-label="Examples">
      {EXAMPLES.map((e, i) => (
        <button key={e.id} type="button" role="tab" aria-selected={i === at} className={i === at ? 'on' : undefined} onClick={() => setAt(i)}>
          {e.title}
        </button>
      ))}
    </div>
  );
  return (
    <section className="rh-examples">
      <div className="rh-ex">
        <Card variant={example.variants[shown]!} dialects={Object.keys(example.variants) as Dialect[]} dialect={shown} onDialect={setDialect} tabs={tabs} />
        <p className="rh-ex-caption">
          <Prose text={example.lede} />
        </p>
      </div>
    </section>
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

/** The cloud database hosts in two even desktop rows (4 + 4); databases sit directly beneath the hero. */
const HOST_ROWS = [HOSTS.slice(0, 4), HOSTS.slice(4)];

function Logos() {
  return (
    <section className="rh-logos" aria-label="Supported database hosts">
      <div className="rh-logos-rows">
        {HOST_ROWS.map((row, i) => (
          <div key={i} className="rh-logos-row">
            {row.map((t) => (
              <span key={t.name} className="rh-logo-host" title={t.name}>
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

/** Tabbed Migrate workflow stage over real captured CLI runs and reylo.lock; never turns by itself. */
const WORKFLOW_TABS: { id: string; label: string; render: () => ReactNode }[] = [
  { id: 'push', label: 'Push on save', render: () => <TermWindow lines={finished(PUSH)} script={PUSH} /> },
  { id: 'renames', label: 'Rename prompts', render: () => <TermWindow lines={finished(RENAMES)} script={RENAMES} /> },
  { id: 'lock', label: 'Linear lockfile', render: () => <LockFile /> },
  { id: 'drift', label: 'Drift check', render: () => <TermWindow lines={finished(HAND_CHANGE)} script={HAND_CHANGE} /> },
  { id: 'introspect', label: 'Introspect', render: () => <TermWindow lines={finished(INTROSPECT)} script={INTROSPECT} sql /> },
  { id: 'init', label: 'Switch easily', render: () => <TermWindow lines={finished(INIT)} script={INIT} /> },
];

function MigrateWorkflowTabs() {
  const [at, setAt] = useState(0);
  const current = WORKFLOW_TABS[at]!;
  return (
    <div className="rh-workflow">
      <div className="rh-workflow-tabs" role="tablist" aria-label="Migration workflow">
        {WORKFLOW_TABS.map((t, i) => (
          <button key={t.id} type="button" role="tab" aria-selected={i === at} className={i === at ? 'on' : undefined} onClick={() => setAt(i)}>
            {t.label}
          </button>
        ))}
      </div>
      <div className="rh-workflow-panel">{current.render()}</div>
    </div>
  );
}

/* ── Top-to-bottom sentence-and-visual sequence ─────────────────────────── */

const BEATS: Beat[] = [
  {
    id: 'overview',
    heading: 'Reylo is a SQL-first toolkit with two parts: Reylo Engine and Reylo Migrate.',
    width: 'wide',
    visual: <OverviewCards />,
  },
  {
    id: 'import',
    heading: 'Reylo Engine infers full TypeScript types straight from your SQL queries.',
    note: (
      <>
        Import <code>.sql</code> files directly into TypeScript and call <code>.run()</code>. Get the full power of SQL without using an ORM or sacrificing DRY code.
      </>
    ),
    width: 'code',
    visual: <ImportVisual />,
  },
  {
    id: 'how-it-works',
    heading: "Reylo asks your real database for every query's types.",
    note: 'Powered by TypeScript 7.1 content mappers, Reylo prepares each statement against your dev database without running it. It combines that analysis with your schema catalog so every type matches your server.',
    width: 'medium',
    visual: (
      <div className="rh-diagram-plain">
        <HowItWorksDiagram generic />
      </div>
    ),
  },
  {
    id: 'inference',
    heading: 'Real SQL comes back typed, from left joins to nested JSON.',
    note: 'Hover any table name to inspect its declaration, or switch dialects to see how each database types real queries.',
    width: 'medium',
    visual: <Examples />,
  },
  {
    id: 'diagnostics',
    heading: 'Broken SQL fails in your editor at the exact line and column.',
    width: 'code',
    visual: <ErrorWindow />,
  },
  {
    id: 'agents',
    heading: (
      <>
        Edit one <code>.sql</code> file and every TypeScript caller updates at once.
      </>
    ),
    note: 'There are no generated files to keep in sync and no duplicate schema types to drift. That keeps diffs small for humans and coding agents alike.',
    width: 'code',
    visual: <AgentEdit />,
  },
  {
    id: 'drivers',
    heading: 'Pass the database client you already use.',
    note: (
      <>
        Pass your existing pool, client, or transaction straight to <code>.run()</code>. Reylo works with native drivers alongside Drizzle and Knex.
      </>
    ),
    width: 'code',
    visual: <Drivers />,
  },
  {
    id: 'databases',
    heading: 'Run on any database host.',
    note: 'Connect to Postgres, MySQL, SQLite, or SQL Server wherever you run it — self-hosted or managed.',
    width: 'wide',
    visual: <Logos />,
  },
  {
    id: 'migrate',
    heading: 'It does schema and migrations, too.',
    note: (
      <>
        Edit <code>schema.sql</code>, and Reylo Migrate generates the SQL migration and locks its order.
      </>
    ),
    width: 'code',
    visual: <SchemaToMigration />,
  },
  {
    id: 'schema',
    heading: 'Your entire schema lives in plain SQL.',
    note: 'No TypeScript DSL, no schema split across tools. Use every feature your database ships with.',
    width: 'code',
    visual: <SchemaKinds />,
  },
  {
    id: 'migrations',
    heading: 'Generate dialect-native migrations that stay safe in production.',
    note: (
      <>
        Reylo Migrate diffs <code>schema.sql</code> against a shadow database and writes plain SQL for your dialect. Postgres constraints split into non-blocking files, dependent views rebuild in order, and SQLite tables rebuild automatically.
      </>
    ),
    width: 'code',
    visual: <DialectMigrations />,
  },
  {
    id: 'workflow',
    heading: 'Push changes on save in dev, and deploy linearly with drift checks.',
    note: (
      <>
        Iterate directly against your dev database, or commit migration files ordered in <code>reylo.lock</code>. Ambiguous changes prompt for confirmation, and production deploys catch out-of-band drift before running.
      </>
    ),
    width: 'code',
    visual: <MigrateWorkflowTabs />,
  },
  {
    id: 'compare',
    heading: 'See how Reylo Migrate compares across SQL features and safety checks.',
    note: 'Hover any cross to see the exact limitation.',
    width: 'wide',
    visual: <CompareTable set="migrate" />,
  },
];

export function HomeLanding({ stars, agentPrompt }: { stars?: number; agentPrompt?: string }) {
  return (
    <TableHover>
      <div className="ml rh rh-home rh-bp-page">
        <StickyAnnouncementBar />

        <div className="rh-bp-nav-wrap">
          <Nav stars={stars} />
        </div>

        {/* Continuous full-page architectural rails (1024px = 16 × 64px exact). */}
        <div className="rh-bp-rails">
          <Hero agentPrompt={agentPrompt} />
          <DatabaseStrip />

          <main className="rh-bp-flow">
            {BEATS.map((beat, idx) => (
              <section key={beat.id} id={beat.id} className={`rh-bp-band rh-bp-beat rh-beat-${beat.width ?? 'code'}`}>
                <Crosshairs />
                <span className="rh-bp-index" aria-hidden="true">
                  {String(idx + 1).padStart(2, '0')}
                </span>
                <div className="rh-beat-head">
                  <h2 className="rh-beat-h">{beat.heading}</h2>
                  {beat.note && <p className="rh-beat-note">{beat.note}</p>}
                </div>
                <div className="rh-visual">{beat.visual}</div>
              </section>
            ))}
          </main>

          <section className="rh-bp-band rh-bp-end ml-end rh-end">
            <Crosshairs bottom />
            <span className="rh-bp-cta-sep" aria-hidden="true" />
            <span className="rh-bp-end-glow" aria-hidden="true" />
            <div className="rh-bp-end-inner">
              <h2>Ship faster with Reylo</h2>
              <Install methods={HOME_INSTALLS} centered />
            </div>
          </section>
        </div>

        <Foot />
      </div>
    </TableHover>
  );
}
