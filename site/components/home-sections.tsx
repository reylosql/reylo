import { useState, type CSSProperties, type ReactNode } from 'react';
import { VariantSwitch } from 'darjeeling/components';
import data from 'virtual:home-examples';
import type { HomeVariant, Line } from '@/lib/home-examples';
import { LANGUAGES } from '@/lib/languages';
import { DIALECT_LOGOS } from './dialect-logos';
import { Crosshairs, Install, type InstallMethod } from './home-chrome';
import { HOSTS, MORE_HOSTS, type Logo } from './host-logos';
import { Code, Languages } from './inference-examples';
import { GlowingMigrateMark, MIGRATE_TAGLINE, TermIcon } from './migrate-landing';

/*
 * What the homepage's sections show under their sentences (home-landing.tsx), but for its figure
 * (home-diagram.tsx) and the examples it shares with /typescript and the docs (inference-examples.tsx).
 */

const Mark = ({ viewBox, paths }: Pick<Logo, 'viewBox' | 'paths'>) => (
  <svg viewBox={viewBox} fill="currentColor" aria-hidden="true">
    {paths.map((d) => (
      <path key={d} d={d} />
    ))}
  </svg>
);

/** The page's TypeScript | Rust switch, in a card's corner. */
const LanguageSwitch = () =>
  LANGUAGES.length > 1 && (
    <div className="rh-card-lang">
      <VariantSwitch group="language" values={LANGUAGES} label="Language" />
    </div>
  );

/* ── The install, and what Reylo works with ─────────────────────────────── */

const DATABASES: readonly { name: keyof typeof DIALECT_LOGOS; href: string }[] = [
  { name: 'Postgres', href: '/docs/postgres' },
  { name: 'MySQL', href: '/docs/mysql' },
  { name: 'SQLite', href: '/docs/sqlite' },
  { name: 'SQL Server', href: '/docs/sqlserver' },
  { name: 'ClickHouse', href: '/docs/clickhouse' },
];

export function GetReylo({ methods, agentPrompt }: { methods: readonly InstallMethod[]; agentPrompt?: string }) {
  return (
    <>
      <div className="rh-hero-actions">
        <Install methods={methods} centered agentPrompt={agentPrompt} primaryAgentPrompt />
      </div>
      <ul className="rh-databases" aria-label="Works with">
        {DATABASES.map(({ name, href }) => (
          <li key={name}>
            <a href={href}>
              <Mark {...DIALECT_LOGOS[name]} />
              {name}
            </a>
          </li>
        ))}
      </ul>
    </>
  );
}

/* ── How many rows ──────────────────────────────────────────────────────── */

/** Highlighted lines with what `find` matches marked, a token split where the match starts or ends inside it. */
function Marked({ lines, find }: { lines: Line[]; find: RegExp }) {
  return lines.map((line, i) => {
    const text = line.map(([t]) => t).join('');
    const matches = [...text.matchAll(new RegExp(find.source, 'g'))].map((m) => [m.index, m.index + m[0].length] as const);
    let at = 0;
    return (
      <span key={i} className="rh-line">
        {line.flatMap(([t, light, dark]) => {
          const [from, to] = [at, (at += t.length)];
          const cuts = [...new Set([from, to, ...matches.flat().filter((c) => c > from && c < to)])].sort((a, b) => a - b);
          return cuts.slice(1).map((end, k) => {
            const start = cuts[k]!;
            const marked = matches.some(([a, b]) => a <= start && end <= b);
            return (
              <span key={start} className={marked ? 'rh-tok rh-marked' : 'rh-tok'} style={{ '--l': light, '--d': dark } as CSSProperties}>
                {text.slice(start, end)}
              </span>
            );
          });
        })}
        {'\n'}
      </span>
    );
  });
}

const example = (id: string): HomeVariant => {
  const found = data.examples.find((e) => e.id === id)?.variants.postgres;
  if (!found?.rust || 'error' in found.rust) throw new Error(`components/home-sections.tsx: the Inference page has no Postgres example \`${id}\` typed in both languages.`);
  return found;
};
/** One of the docs' examples for each cardinality, and the part of its type that says it. */
const COUNTS = [
  { title: 'At most one', ...example('unique-keys'), ts: /\| null/, rs: /Option<|>$/ },
  { title: 'Exactly one', ...example('aggregates'), ts: /\{ posts: number \}/, rs: /\{ posts: i32 \}/ },
  { title: 'Many', ...example('column-types'), ts: /\[\]$/, rs: /Vec<|>$/ },
];

/** Three queries and what each returns, a row each, in one card. */
export function RowCounts() {
  return (
    <div className="rh-card rh-counts">
      <div className="rh-counts-head">
        <div className="rh-card-label">Query</div>
        <div className="rh-card-label">Returns</div>
        <LanguageSwitch />
      </div>
      {COUNTS.map(({ title, sql, tables, returns, rust, ts, rs }) => (
        <div key={title} className="rh-count">
          <h3>{title}</h3>
          <pre className="rh-code">
            <Code lines={sql} tables={tables} />
          </pre>
          <Languages
            stack
            panels={{
              TypeScript: (
                <pre className="rh-code">
                  <Marked lines={returns} find={ts} />
                </pre>
              ),
              Rust: <pre className="rh-code">{rust && !('error' in rust) && <Marked lines={rust.returns} find={rs} />}</pre>,
            }}
          />
        </div>
      ))}
    </div>
  );
}

/* ── JSON, in and out ───────────────────────────────────────────────────── */

/** The statement without its leading comment, which points at the docs around it. */
const uncommented = (lines: Line[]) => (lines[0]?.map(([t]) => t).join('').startsWith('--') ? lines.slice(1) : lines);

/** A query and one half of its types, by the tabs down its left. Every example keeps its place, so the card is as tall as the tallest and choosing one moves nothing. */
export function JsonExamples() {
  const [at, setAt] = useState(0);
  const panes = (draw: (e: (typeof data.json)[number]) => ReactNode) =>
    data.json.map((e, i) => (
      <div key={e.name} className="rh-json-pane" data-on={i === at || undefined}>
        {draw(e)}
      </div>
    ));
  return (
    <div className="rh-card rh-json">
      <div className="rh-json-tabs" role="tablist" aria-label="Typed JSON" aria-orientation="vertical">
        {data.json.map(({ name }, i) => (
          <button key={name} type="button" role="tab" aria-selected={i === at} className={i === at ? 'on' : undefined} onClick={() => setAt(i)}>
            {name}
          </button>
        ))}
      </div>
      <div className="rh-json-main">
        <div className="rh-json-panes">
          {panes(({ sql, tables }) => (
            <>
              <div className="rh-card-label">Query</div>
              <pre className="rh-code">
                <Code lines={uncommented(sql)} tables={tables} />
              </pre>
            </>
          ))}
        </div>
        <div className="rh-card-types rh-json-panes">
          <LanguageSwitch />
          {panes(({ shows, rust, ...ts }) => (
            <>
              <div className="rh-card-label">{shows === 'params' ? 'Params' : 'Returns'}</div>
              <Languages
                stack
                panels={{
                  TypeScript: (
                    <pre className="rh-code">
                      <Code lines={ts[shows]!} />
                    </pre>
                  ),
                  Rust: <pre className="rh-code">{rust && !('error' in rust) && <Code lines={rust[shows]!} />}</pre>,
                }}
              />
            </>
          ))}
        </div>
      </div>
    </div>
  );
}

/* ── A lint run ─────────────────────────────────────────────────────────── */

type Run = [text: string, className?: string];
/** What `reylo lint sql` prints on Postgres 18, up to its count, for a misspelled column, a comparison of two types and a query with nothing wrong. */
const LINT: Run[][] = [
  [['$ ', 'ml-ps'], ['reylo lint sql', 'ml-c']],
  [['sql/feed.sql', 'ml-cy'], [':'], ['1', 'ml-wn'], [':'], ['17', 'ml-wn'], [' - '], ['error', 'ml-er'], [': column u.nmae does not exist (42703)']],
  [],
  [['1', 'rh-lint-line'], [' select p.title, u.nmae as author']],
  [['                  ~~~~~~', 'ml-er']],
  [],
  [['sql/search.sql', 'ml-cy'], [':'], ['3', 'ml-wn'], [':'], ['25', 'ml-wn'], [' - '], ['error', 'ml-er'], [': operator does not exist: text = integer (42883)']],
  [],
  [['3', 'rh-lint-line'], [' join users u on u.email = p.user_id']],
  [['                          ~', 'ml-er']],
  [],
  [['✓', 'ml-ok'], [' sql/user.sql', 'ml-mu']],
  [],
  [['Found 2 errors in 2 files.']],
];

export function LintRun() {
  return (
    <div className="ml-win ml-terminal rh-lint" aria-hidden="true">
      <div className="ml-bar">
        <TermIcon />
        ~/app
      </div>
      <pre className="ml-term">
        {LINT.map((line, i) => (
          <div key={i} className={line.length ? 'ml-ln' : 'rh-lint-gap'}>
            {line.map(([text, className], j) => (
              <span key={j} className={className}>
                {text}
              </span>
            ))}
          </div>
        ))}
      </pre>
    </div>
  );
}

/* ── Where it runs ──────────────────────────────────────────────────────── */

export function Hosts() {
  return (
    <ul className="rh-hosts">
      {[...HOSTS, ...MORE_HOSTS].map((host) => (
        <li key={host.name}>
          <Mark {...host} />
          {host.name.replace(/ and Aurora$/, '')}
        </li>
      ))}
    </ul>
  );
}

/* ── Reylo Migrate, after the closing call to action ────────────────────── */

/** The hero of Reylo Migrate's own page (migrate-landing.tsx), smaller, and the way there. */
export function MigrateTeaser() {
  return (
    <section className="rh-bp-band rh-bp-hero rh-teaser" aria-label="Reylo Migrate">
      <Crosshairs bottom />
      <div className="rh-bp-bg" aria-hidden="true">
        <div className="rh-bp-grid" />
        <div className="rh-bp-aura" />
      </div>
      <div className="rh-bp-hero-inner">
        <GlowingMigrateMark />
        <h2 className="rh-bp-word rh-bp-word-migrate">Reylo Migrate</h2>
        <p className="rh-bp-tagline">{MIGRATE_TAGLINE}</p>
        <a className="rh-teaser-link" href="/migrate">
          See how it works
          <svg viewBox="0 0 16 16" aria-hidden="true">
            <path d="M2.5 8h11M9 3.5 13.5 8 9 12.5" />
          </svg>
        </a>
      </div>
    </section>
  );
}
