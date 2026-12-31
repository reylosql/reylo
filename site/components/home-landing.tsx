import type { CSSProperties, ReactNode } from 'react';
import { BaseTabsList, BaseTabsTrigger } from 'darjeeling/components';
import data from 'virtual:home-examples';
import { CompareTable } from './compare-table';
import { Crosshairs, Foot, Install, NEWS, Nav, StickyAnnouncementBar, type InstallMethod } from './home-chrome';
import { HomeDiagram } from './home-diagram';
import { GetReylo, Hosts, JsonExamples, LintRun, MigrateTeaser, RowCounts } from './home-sections';
import { Code, InferenceExamples, Languages, TableHover } from './inference-examples';
import { FileIcon } from './migrate-landing';
import type { Line } from '@/lib/home-examples';
import { LANGUAGES } from '@/lib/languages';
import './home-landing.css';
import './home-blueprint.css';
import './home-sections.css';

/*
 * The homepage, at / (app/routes/home.tsx), for Reylo in TypeScript and Rust: a sticky announcement
 * bar above the nav, continuous 1024px (16 × 64px) vertical blueprint rails with `+` drafting
 * crosshairs and glowing yellow section numbers, and between them a hero of a headline and code,
 * sections of a sentence and what shows it (home-sections.tsx), the closing call to action, and a
 * way to Reylo Migrate, whose own page is migrate-landing.tsx. Every statement and type is captured
 * from the docs (lib/home-examples.ts). Every TypeScript | Rust control joins Darjeeling's persisted
 * `language` group, so switching once updates the whole page and the docs. Nothing reads the scroll
 * position; no tab or dialect turns by itself.
 */

export { NEWS };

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
  heading: string;
  note?: string;
  /** `medium` is 48rem, `wide` the whole column. */
  width: 'medium' | 'wide';
  visual: ReactNode;
};

/* ── The hero ───────────────────────────────────────────────────────────── */

/** A call, and under it the type of `author`, which starts `at` characters in, as an editor shows it on hover. */
function HeroCall({ call, type, at }: { call: Line[]; type: Line[]; at: number }) {
  return (
    <div className="rh-hero-call" style={{ '--rh-at': at } as CSSProperties}>
      <pre className="rh-code">
        <Code lines={call} />
      </pre>
      <pre className="rh-code rh-hero-type">
        <Code lines={type} />
      </pre>
    </div>
  );
}

/**
 * One window whose bar is the language tabs. Both languages keep their place in it, so it is as tall
 * as the taller, and choosing one changes the code and moves nothing. TypeScript imports
 * get_author.sql, which hangs over the window's lower corner; Rust's statement is in the macro.
 * `phone` breaks each at one more place, so that a phone shows it at a size to read.
 */
function HeroCode({ phone = false }: { phone?: boolean }) {
  const { type, rsType } = data.hero;
  const { sql, ts, rs } = phone ? data.hero.narrow : data.hero.wide;
  return (
    <div className="rh-hero-code">
      <div className="ml-win rh-hero-win">
        <Languages
          stack
          bar={
            ONE_LANGUAGE ? (
              <div className="ml-bar">
                <FileIcon />
                main.ts
              </div>
            ) : (
              <BaseTabsList className="rh-hero-tabs" aria-label="Language">
                {LANGUAGES.map((language) => (
                  <BaseTabsTrigger key={language} value={language}>
                    {language}
                  </BaseTabsTrigger>
                ))}
              </BaseTabsList>
            )
          }
          panels={{
            TypeScript: (
              <>
                <HeroCall call={ts} type={type} at={'const '.length} />
                <div className="ml-win rh-hero-sql">
                  <div className="ml-bar">
                    <FileIcon />
                    get_author.sql
                  </div>
                  <pre className="rh-code">
                    <Code lines={sql} tables={data.intro.tables} />
                  </pre>
                </div>
              </>
            ),
            Rust: <HeroCall call={rs} type={rsType} at={'let '.length} />,
          }}
        />
      </div>
    </div>
  );
}

/** The headline and the code, side by side; on a phone the headline alone, the code after the install. */
function Hero() {
  return (
    <header className="rh-bp-band rh-bp-hero rh-hero">
      <Crosshairs />
      <div className="rh-bp-bg" aria-hidden="true">
        <div className="rh-bp-grid" />
        <div className="rh-bp-aura" />
      </div>
      <div className="rh-hero-grid">
        <h1 className="rh-hero-h1">
          Raw SQL, <br />
          fully typed
        </h1>
        <HeroCode />
      </div>
    </header>
  );
}

/* ── The sections ───────────────────────────────────────────────────────── */

const BEATS: Beat[] = [
  {
    id: 'how-it-works',
    heading: 'Reylo asks your real database for every query’s types.',
    note: 'Reylo prepares each statement against your dev database without running it, then reads your schema catalog. TypeScript content mappers, Rust macros, and codegen all share the same engine.',
    width: 'wide',
    visual: <HomeDiagram />,
  },
  {
    id: 'rows',
    heading: 'Reylo knows how many rows you’ll get back.',
    note: 'At most one, exactly one, or many, worked out from your keys and your query.',
    width: 'wide',
    visual: <RowCounts />,
  },
  {
    id: 'json',
    heading: 'Typed JSON, in and out.',
    note: 'Build it, read it, or insert many rows from it. Every key has a type.',
    width: 'wide',
    visual: <JsonExamples />,
  },
  {
    id: 'inference',
    heading: 'Write any SQL. Get exact types.',
    note: 'Joins, window functions, upserts, subqueries. Pick an example, or hover a table to see its declaration.',
    width: 'medium',
    visual: <InferenceExamples />,
  },
  {
    id: 'lint',
    heading: 'Lint your SQL.',
    note: 'Reylo checks every query against your dev database. It catches misspelled columns, mismatched types, and missing indexes.',
    width: 'wide',
    visual: <LintRun />,
  },
  {
    id: 'databases',
    heading: 'Run on any database host.',
    note: 'Connect to Postgres, MySQL, SQLite, or SQL Server, self-hosted or managed.',
    width: 'wide',
    visual: <Hosts />,
  },
  {
    id: 'compare',
    heading: 'See how Reylo compares to ORMs and query builders.',
    note: 'Hover any cross to see the exact limitation.',
    width: 'wide',
    visual: <CompareTable set="orm" />,
  },
];

/** A section: its number, its sentence, and what shows it. */
function Section({ id, heading, note, width, visual, n }: Beat & { n: number }) {
  return (
    <section id={id} className={`rh-bp-band rh-bp-beat rh-beat-${width}`}>
      <Crosshairs />
      <span className="rh-bp-index" aria-hidden="true">
        {String(n).padStart(2, '0')}
      </span>
      <div className="rh-beat-head">
        <h2 className="rh-beat-h">{heading}</h2>
        {note && <p className="rh-beat-note">{note}</p>}
      </div>
      <div className="rh-visual">{visual}</div>
    </section>
  );
}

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
          <Hero />

          <main className="rh-bp-flow">
            <Section
              n={1}
              id="install"
              heading="A SQL-first toolkit for inference, codegen, and migrations"
              width="wide"
              visual={<GetReylo methods={HOME_INSTALLS} agentPrompt={agentPrompt} />}
            />
            {/* The hero's code, where a phone shows it. */}
            <div className="rh-bp-band rh-phone-code">
              <Crosshairs />
              <HeroCode phone />
            </div>
            {BEATS.map((beat, i) => (
              <Section key={beat.id} n={i + 2} {...beat} />
            ))}
          </main>

          <section className="rh-bp-band rh-bp-end ml-end rh-end">
            <Crosshairs />
            <span className="rh-bp-cta-sep" aria-hidden="true" />
            <span className="rh-bp-end-glow" aria-hidden="true" />
            <div className="rh-bp-end-inner">
              <h2>Ship faster with Reylo</h2>
              <Install methods={HOME_INSTALLS} centered />
            </div>
          </section>

          <MigrateTeaser />
        </div>

        <Foot />
      </div>
    </TableHover>
  );
}
