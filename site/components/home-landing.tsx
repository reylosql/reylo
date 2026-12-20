import { useState, type CSSProperties, type ReactNode } from 'react';
import { VariantSwitch } from 'darjeeling/components';
import data from 'virtual:home-examples';
import { CompareTable } from './compare-table';
import { Crosshairs, Foot, Install, NEWS, Nav, StickyAnnouncementBar, type InstallMethod } from './home-chrome';
import { DIALECT_LOGOS } from './dialect-logos';
import { HOSTS } from './host-logos';
import { HowItWorksDiagram } from './how-it-works-diagram';
import { Code, InferenceExamples, Languages, TableHover, Tokens } from './inference-examples';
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
import type { Line } from '@/lib/home-examples';
import { LANGUAGES } from '@/lib/languages';
import './home-landing.css';
import './home-blueprint.css';

/*
 * The homepage, at / (app/routes/home.tsx), for Reylo (TypeScript and Rust) and Reylo Migrate
 * together: a sticky top announcement bar above the nav, continuous 1024px (16 × 64px) vertical
 * blueprint rails with `+` drafting crosshairs and glowing yellow beat indices, a centered
 * open-mark hero over a 64px grid, Beat 01 pairing corner-ticked Reylo Engine and Reylo Migrate
 * blueprint cells, twelve unboxed sentence-and-visual beats flowing from Reylo Engine into Reylo
 * Migrate, and the closing install call to action. Every statement, type, and error is captured
 * from the docs (lib/home-examples.ts), except the agent beat's edit. Every TypeScript | Rust
 * control joins Darjeeling's persisted `language` group so switching once updates the whole page
 * and docs. Nothing reads the scroll position; no tab or dialect turns by itself.
 */

export { NEWS };

const HERO_TAGLINE = 'A SQL-first toolkit for inference, codegen, and migrations';
const ONE_LANGUAGE = LANGUAGES.length === 1;

/** Primary homepage install methods: cross-system CLI first (`curl`, Homebrew, PowerShell), plus package installs. */
const HOME_INSTALLS: readonly InstallMethod[] = [
  { label: 'curl', command: 'curl -fsSL https://reylo.dev/install.sh | sh' },
  { label: 'Homebrew', command: 'brew install reylosql/tap/reylo' },
  { label: 'PowerShell', command: 'irm https://reylo.dev/install.ps1 | iex', prompt: '>' },
  { label: 'npm', command: 'npm i reylo' },
  ...(ONE_LANGUAGE ? [] : [{ label: 'Cargo', command: 'cargo add reylo' }]),
];

type Beat = {
  id: string;
  languageSwitch?: boolean;
  heading?: ReactNode;
  note?: ReactNode;
  head?: ReactNode;
  width?: 'code' | 'medium' | 'wide';
  flush?: boolean;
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

/* ── Beat 01: Reylo Engine + Reylo Migrate blueprint split cells ────────── */

function EngineMark() {
  return (
    <svg viewBox="0 0 400 235.47" width="22" height="13" fill="currentColor" aria-hidden="true" className="rh-prod-svg-reylo">
      <path d={wordmark.mark} />
    </svg>
  );
}

function MigrateMark() {
  return (
    <svg viewBox="0 0 100 100" width="19" height="19" fill="currentColor" aria-hidden="true" className="rh-prod-svg-migrate">
      <path className="reylo-migrate-mark-light" d={MIGRATE_MARK_LIGHT} />
      <path className="reylo-migrate-mark-dark" d={MIGRATE_MARK_DARK} />
    </svg>
  );
}

function DownArrowIcon() {
  return (
    <svg className="rh-ov-arrow" viewBox="0 0 16 16" aria-hidden="true">
      <path d="M8 2.5v11M3.5 9 8 13.5 12.5 9" />
    </svg>
  );
}

function OverviewCards() {
  return (
    <div className="rh-ov-grid">
      <span className="rh-xhair rh-xhair-tl" aria-hidden="true" />
      <span className="rh-xhair rh-xhair-tr" aria-hidden="true" />
      <span className="rh-xhair rh-xhair-tc" aria-hidden="true" />
      <span className="rh-xhair rh-xhair-bc" aria-hidden="true" />
      <div className="rh-ov-card">
        <div className="rh-ov-top">
          <h3 className="rh-ov-title">
            <EngineMark />
            <span>Reylo Engine</span>
          </h3>
          {!ONE_LANGUAGE ? (
            <div className="rh-ov-lang">
              <VariantSwitch group="language" values={LANGUAGES} label="Language" />
            </div>
          ) : (
            <span className="rh-ov-tag" aria-hidden="true">
              01 / A
            </span>
          )}
        </div>
        <p className="rh-ov-body">
          Infers TypeScript and Rust types from your live database, or generates typed code with <code>reylo generate</code>.
        </p>
        <div className="rh-ov-code-wrap">
          <div className="rh-ov-code-box">
            <span className="rh-ov-tick rh-ov-tick-tl" aria-hidden="true" />
            <span className="rh-ov-tick rh-ov-tick-tr" aria-hidden="true" />
            <span className="rh-ov-tick rh-ov-tick-bl" aria-hidden="true" />
            <span className="rh-ov-tick rh-ov-tick-br" aria-hidden="true" />
            <Languages
              panels={{
                TypeScript: (
                  <pre className="rh-ov-code" aria-hidden="true">
                    <Code lines={data.overview.ts} />
                  </pre>
                ),
                Rust: (
                  <pre className="rh-ov-code" aria-hidden="true">
                    <Code lines={data.overview.rs} />
                  </pre>
                ),
              }}
            />
          </div>
        </div>
        <div className="rh-ov-foot">
          <a href="#import" className="rh-ov-cta rh-ov-stretched">
            <span>Explore inference</span>
            <DownArrowIcon />
          </a>
        </div>
      </div>

      <div className="rh-ov-card">
        <div className="rh-ov-top">
          <h3 className="rh-ov-title">
            <MigrateMark />
            <span>Reylo Migrate</span>
          </h3>
          <span className="rh-ov-tag" aria-hidden="true">
            01 / B
          </span>
        </div>
        <p className="rh-ov-body">
          Diffs a declarative <code>schema.sql</code> against a shadow database to generate editable SQL migrations, with optional ordering in <code>reylo.lock</code>.
        </p>
        <div className="rh-ov-code-wrap">
          <div className="rh-ov-code-box">
            <span className="rh-ov-tick rh-ov-tick-tl" aria-hidden="true" />
            <span className="rh-ov-tick rh-ov-tick-tr" aria-hidden="true" />
            <span className="rh-ov-tick rh-ov-tick-bl" aria-hidden="true" />
            <span className="rh-ov-tick rh-ov-tick-br" aria-hidden="true" />
            <pre className="rh-ov-code" aria-hidden="true">
              <span className="rh-ov-line">
                <span className="rh-pk-mu">$</span> reylo migrate new add_bio
              </span>
              <span className="rh-ov-line">
                <span className="rh-pk-ok">✓</span> Wrote reylo/migrations/20261104_add_bio.sql
              </span>
              <span className="rh-ov-line">
                <span className="rh-pk-ok">✓</span> Applied 1 migration and updated reylo.lock
              </span>
            </pre>
          </div>
        </div>
        <div className="rh-ov-foot">
          <a href="#migrate" className="rh-ov-cta rh-ov-stretched">
            <span>Explore migrations</span>
            <DownArrowIcon />
          </a>
        </div>
      </div>
    </div>
  );
}

/* ── Window bar with synced language switch ─────────────────────────────── */

function WindowBar({ tsFile, rsFile, rsTerminal = false, hideSwitch = false }: { tsFile: string; rsFile?: string; rsTerminal?: boolean; hideSwitch?: boolean }) {
  return (
    <div className="ml-bar rh-bar-split">
      <Languages
        className="rh-bar-name"
        panels={{
          TypeScript: (
            <span className="rh-bar-title">
              <FileIcon />
              {tsFile}
            </span>
          ),
          Rust: rsTerminal ? (
            <span className="rh-bar-title">
              <span className="ml-dots">
                <i />
                <i />
                <i />
              </span>
              ~/app
            </span>
          ) : (
            <span className="rh-bar-title">
              <FileIcon />
              {rsFile ?? 'src/main.rs'}
            </span>
          ),
        }}
      />
      {!ONE_LANGUAGE && !hideSwitch && (
        <div className="rh-bar-lang">
          <VariantSwitch group="language" values={LANGUAGES} label="Language" />
        </div>
      )}
    </div>
  );
}

/* ── Beat visuals ───────────────────────────────────────────────────────── */

/** The intro's get_author.sql over main.ts or src/main.rs, with the inferred hover type on `author`. */
function ImportVisual() {
  const rsStyle = { '--rh-line': data.intro.heroRs.length, '--rh-col': 'let '.length, '--rh-type-lines': data.intro.heroRsType.length } as CSSProperties;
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
        <div className="ml-win ml-under rh-import-ts">
          <WindowBar tsFile="main.ts" rsFile="src/main.rs" hideSwitch />
          <Languages
            panels={{
              TypeScript: (
                <div className="rh-lang-win-body" aria-hidden="true">
                  <pre className="rh-code">
                    <Code lines={data.intro.ts} />
                  </pre>
                  <div className="rh-hover">
                    <pre className="rh-code">
                      <Code lines={data.intro.type} />
                    </pre>
                  </div>
                </div>
              ),
              Rust: (
                <div className="rh-lang-win-body rh-rs-body" style={rsStyle} aria-hidden="true">
                  <pre className="rh-code rh-rs-code">
                    <Code lines={data.intro.heroRs} />
                  </pre>
                  <div className="rh-hover rh-rs-hover">
                    <pre className="rh-code">
                      <Code lines={data.intro.heroRsType} />
                    </pre>
                  </div>
                </div>
              ),
            }}
          />
        </div>
      </div>
    </div>
  );
}

/** Captured rustc compile error for Beat 05 when Rust is selected (from content/docs/rust.mdx). */
type TermRun = [text: string, cls?: 'er' | 'b' | 'bl' | 'ps' | 'c'];
const RUST_ERROR_LINES: TermRun[][] = [
  [['$ ', 'ps'], ['cargo build', 'c']],
  [['error', 'er'], [': column "nme" does not exist (42703)', 'b']],
  [['       at src/main.rs:2:16', 'b']],
  [[' --> ', 'bl'], ['src/main.rs:1:14']],
  [['  |', 'bl']],
  [['1 |', 'bl'], ['   #[reylo::sql("']],
  [['  |', 'bl'], ['  ______________^', 'er']],
  [['2 |', 'bl'], [' |', 'er'], ['     select id, nme']],
  [['3 |', 'bl'], [' |', 'er'], ['     from users where id = :id::int']],
  [['4 |', 'bl'], [' |', 'er'], [' ")]']],
  [['  |', 'bl'], [' |_^', 'er']],
];

/** The editor section's misspelled statement: inline red squiggle in TypeScript, or rustc compile error in Rust. */
function ErrorWindow() {
  const { file, sql, line, start, end, message, source } = data.error;
  return (
    <div className="ml-win rh-error">
      <WindowBar tsFile={file} rsTerminal />
      <Languages
        panels={{
          TypeScript: (
            <div className="rh-error-ts" aria-hidden="true">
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
          ),
          Rust: (
            <pre className="rh-code rh-rs-term" aria-hidden="true">
              {RUST_ERROR_LINES.map((runs, i) => (
                <span key={i} className="rh-line">
                  {runs.map(([text, cls], j) => (
                    <span key={j} className={cls ? `rh-rt-${cls}` : undefined}>
                      {text}
                    </span>
                  ))}
                  {'\n'}
                </span>
              ))}
            </pre>
          ),
        }}
      />
    </div>
  );
}

/**
 * An agent's edit: `u.email` added to get_author.sql's select list, and under it main.ts or
 * src/main.rs with `email` added to `author`'s inferred type.
 */
function AgentEdit() {
  const { before, after, rest, type, added, rsType, rsAdded } = data.edit;
  const rsStyle = { '--rh-line': data.intro.heroRs.length, '--rh-col': 'let '.length, '--rh-type-lines': rsType.length } as CSSProperties;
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
      <div className="ml-win ml-under rh-import-ts">
        <WindowBar tsFile="main.ts" rsFile="src/main.rs" />
        <Languages
          panels={{
            TypeScript: (
              <div className="rh-lang-win-body" aria-hidden="true">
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
            ),
            Rust: (
              <div className="rh-lang-win-body rh-rs-body" style={rsStyle} aria-hidden="true">
                <pre className="rh-code rh-rs-code">
                  <Code lines={data.intro.heroRs} />
                </pre>
                <div className="rh-hover rh-rs-hover">
                  <pre className="rh-code">
                    {rsType.map((l, i) => (
                      <span key={i} className={i === rsAdded ? 'rh-tline rh-added' : 'rh-tline'}>
                        <Tokens line={l} />
                      </span>
                    ))}
                  </pre>
                </div>
              </div>
            ),
          }}
        />
      </div>
    </div>
  );
}

/** Rust sqlx runner samples from content/docs/rust.mdx (Pool, Transaction, Stream). */
type PackedRust = [text: string, color: number][][];
const RUST_PALETTE: [light: string, dark: string][] = [
  ['#6A737D', '#6A737D'],
  ['#D73A49', '#F97583'],
  ['#24292E', '#E1E4E8'],
  ['#6F42C1', '#B392F0'],
  ['#005CC5', '#79B8FF'],
  ['#032F62', '#9ECBFF'],
];
const unpackRust = (sample: PackedRust): Line[] => sample.map((line) => line.map(([text, c]) => [text, RUST_PALETTE[c]![0], RUST_PALETTE[c]![1]] as Line[number]));

const RUST_DRIVERS: { name: string; lines: Line[] }[] = [
  {
    name: 'Pool',
    lines: unpackRust([
      [['// count: count_users::Row', 0]],
      [['let', 1], [' count ', 2], ['=', 1], [' ', 2], ['count_users', 3], ['::', 1], ['Query', 3], ['.', 1], ['run', 3], ['(', 2], ['&', 1], ['pool)', 2], ['.await?', 1], [';', 2]],
      [],
      [['// user: Option<get_user::Row>', 0]],
      [['let', 1], [' user ', 2], ['=', 1], [' ', 2], ['get_user', 3], ['::', 1], ['Query', 3], [' { id', 2], [':', 1], [' ', 2], ['1', 4], [' }', 2], ['.', 1], ['run', 3], ['(', 2], ['&', 1], ['pool)', 2], ['.await?', 1], [';', 2]],
      [],
      [['// posts: Vec<posts_by_user::Row>', 0]],
      [['let', 1], [' posts ', 2], ['=', 1], [' ', 2], ['posts_by_user', 3], ['::', 1], ['Query', 3], [' { user_id', 2], [':', 1], [' ', 2], ['1', 4], [' }', 2], ['.', 1], ['run', 3], ['(', 2], ['&', 1], ['pool)', 2], ['.await?', 1], [';', 2]],
      [],
      [['// changed: u64', 0]],
      [['let', 1], [' changed ', 2], ['=', 1], [' ', 2], ['rename_user', 3], ['::', 1], ['Query', 3], [' { name', 2], [':', 1], [' ', 2], ['"ada"', 5], [', id', 2], [':', 1], [' ', 2], ['1', 4], [' }', 2]],
      [['    ', 2], ['.', 1], ['run', 3], ['(', 2], ['&', 1], ['pool)', 2], ['.await?', 1], [';', 2]],
    ]),
  },
  {
    name: 'Transaction',
    lines: unpackRust([
      [['let', 1], [' ', 2], ['mut', 1], [' tx ', 2], ['=', 1], [' pool', 2], ['.', 1], ['begin', 3], ['()', 2], ['.await?', 1], [';', 2]],
      [['let', 1], [' user ', 2], ['=', 1], [' ', 2], ['get_user', 3], ['::', 1], ['Query', 3], [' { id', 2], [':', 1], [' ', 2], ['1', 4], [' }', 2], ['.', 1], ['run', 3], ['(', 2], ['&mut', 1], [' ', 2], ['*', 1], ['tx)', 2], ['.await?', 1], [';', 2]],
      [['tx', 2], ['.', 1], ['commit', 3], ['()', 2], ['.await?', 1], [';', 2]],
    ]),
  },
  {
    name: 'Stream',
    lines: unpackRust([
      [['use', 1], [' ', 2], ['futures_util', 3], ['::', 1], ['TryStreamExt', 3], [';', 2]],
      [],
      [['#[reylo', 2], ['::', 1], ['sql(', 2], ['"', 5]],
      [['    select id, title from posts', 5]],
      [['    where user_id = :user_id::int order by id', 5]],
      [['"', 5], [')]', 2]],
      [['pub', 1], [' ', 2], ['mod', 1], [' ', 2], ['posts_by_user', 3], [' {}', 2]],
      [],
      [['let', 1], [' ', 2], ['mut', 1], [' posts ', 2], ['=', 1], [' ', 2], ['posts_by_user', 3], ['::', 1], ['Query', 3], [' { user_id', 2], [':', 1], [' ', 2], ['1', 4], [' }', 2], ['.', 1], ['stream', 3], ['(', 2], ['&', 1], ['pool);', 2]],
      [['while', 1], [' ', 2], ['let', 1], [' ', 2], ['Some', 3], ['(post) ', 2], ['=', 1], [' posts', 2], ['.', 1], ['try_next', 3], ['()', 2], ['.await?', 1], [' {', 2]],
      [['    ', 2], ['println!', 3], ['(', 2], ['"{}"', 5], [', post', 2], ['.', 1], ['title);', 2]],
      [['}', 2]],
    ]),
  },
];

/** The Usage section's main.ts for each TypeScript driver, or sqlx pool/transaction/stream in Rust; none turns by itself. */
function Drivers() {
  const [tsAt, setTsAt] = useState(0);
  const [rsAt, setRsAt] = useState(0);
  return (
    <div className="ml-win ml-kinds rh-drivers">
      <WindowBar tsFile="main.ts" rsFile="src/main.rs" />
      <Languages
        panels={{
          TypeScript: (
            <>
              <div className="ml-tabs" role="tablist">
                {data.drivers.map((d, i) => (
                  <button key={`${d.name}:${d.dialect}`} type="button" role="tab" aria-selected={i === tsAt} className={i === tsAt ? 'on' : undefined} onClick={() => setTsAt(i)}>
                    {d.name}
                  </button>
                ))}
              </div>
              <div className="ml-stack">
                {data.drivers.map((d, i) => (
                  <pre key={`${d.name}:${d.dialect}`} className="ml-sql rh-code" data-on={i === tsAt || undefined}>
                    <Code lines={d.ts} />
                  </pre>
                ))}
              </div>
            </>
          ),
          Rust: (
            <>
              <div className="ml-tabs" role="tablist">
                {RUST_DRIVERS.map((d, i) => (
                  <button key={d.name} type="button" role="tab" aria-selected={i === rsAt} className={i === rsAt ? 'on' : undefined} onClick={() => setRsAt(i)}>
                    {d.name}
                  </button>
                ))}
              </div>
              <div className="ml-stack">
                {RUST_DRIVERS.map((d, i) => (
                  <pre key={d.name} className="ml-sql rh-code" data-on={i === rsAt || undefined}>
                    <Code lines={d.lines} />
                  </pre>
                ))}
              </div>
            </>
          ),
        }}
      />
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
    flush: true,
    visual: <OverviewCards />,
  },
  {
    id: 'import',
    languageSwitch: true,
    head: (
      <Languages
        panels={{
          TypeScript: (
            <>
              <h2 className="rh-beat-h">Reylo Engine infers TypeScript types straight from your SQL queries.</h2>
              <p className="rh-beat-note">
                Import <code>.sql</code> files directly into TypeScript and call <code>.run()</code>. Get the full power of SQL without using an ORM or sacrificing DRY code.
              </p>
            </>
          ),
          Rust: (
            <>
              <h2 className="rh-beat-h">Reylo Engine infers Rust types straight from your SQL queries.</h2>
              <p className="rh-beat-note">
                Write inline queries with <code>reylo::query!</code>, or compile <code>.sql</code> files and <code>#[reylo::sql]</code> modules, and run them on sqlx. Get the full power of SQL without using an ORM or hand-written row structs.
              </p>
            </>
          ),
        }}
      />
    ),
    width: 'code',
    visual: <ImportVisual />,
  },
  {
    id: 'how-it-works',
    heading: "Reylo asks your real database for every query's types.",
    note: 'Reylo prepares each statement against your dev database without running it, then reads your schema catalog. TypeScript content mappers, Rust macros, and codegen all share the same engine.',
    width: 'medium',
    visual: (
      <div className="rh-diagram-plain">
        <HowItWorksDiagram />
      </div>
    ),
  },
  {
    id: 'inference',
    heading: 'Real SQL comes back typed, from left joins to nested JSON.',
    note: 'Hover any table name to inspect its declaration, or switch languages and dialects to see how Reylo types real queries.',
    width: 'medium',
    visual: <InferenceExamples />,
  },
  {
    id: 'diagnostics',
    heading: 'Broken SQL fails in your editor at the exact line and column.',
    width: 'code',
    visual: <ErrorWindow />,
  },
  {
    id: 'agents',
    heading: 'Edit one SQL query and every caller updates at once.',
    note: 'No hand-written row structs or duplicate schema types to keep in sync. That keeps diffs small for humans and coding agents alike.',
    width: 'code',
    visual: <AgentEdit />,
  },
  {
    id: 'drivers',
    heading: 'Pass the database client you already use.',
    note: (
      <>
        Pass your existing pool, client, or transaction straight to <code>.run()</code>. Reylo works with native TypeScript drivers, Drizzle, Knex, and Rust&apos;s sqlx.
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
              <section
                key={beat.id}
                id={beat.id}
                className={`rh-bp-band rh-bp-beat rh-beat-${beat.width ?? 'code'}${beat.flush ? ' rh-beat-flush' : ''}`}
              >
                <Crosshairs />
                <span className="rh-bp-index" aria-hidden="true">
                  {String(idx + 1).padStart(2, '0')}
                </span>
                {beat.languageSwitch && !ONE_LANGUAGE && (
                  <div className="rh-beat-lang">
                    <VariantSwitch group="language" values={LANGUAGES} label="Language" />
                  </div>
                )}
                <div className="rh-beat-head">
                  {beat.head ?? (
                    <>
                      <h2 className="rh-beat-h">{beat.heading}</h2>
                      {beat.note && <p className="rh-beat-note">{beat.note}</p>}
                    </>
                  )}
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
