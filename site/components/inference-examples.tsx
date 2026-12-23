'use client';

import { createContext, useContext, useEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { BaseTabs, BaseTabsContent, BaseTabsList, BaseTabsTrigger, prepaintMarks, usePrepaintReady, VariantSwitch } from 'darjeeling/components';
import { useLocation } from 'darjeeling/route';
import data from 'virtual:home-examples';
import { Check, Chevron, DatabaseLogo, useDatabaseMenu } from './database-menu';
import { DIALECT_BADGES, type DialectName } from '@/lib/dialects';
import type { HomeExample, HomeRust, HomeVariant, Line } from '@/lib/home-examples';
import { LANGUAGES, type LanguageName } from '@/lib/languages';
import './inference-examples.css';

/*
 * Interactive inference examples card, shared by the homepage (components/home-landing.tsx),
 * /typescript (components/typescript-landing.tsx), and the docs intro (content/docs/index.mdx):
 * twenty captured examples from Inference, each with hoverable table declarations, database
 * switcher, and TypeScript | Rust switcher synced with the site's `language` group. Pass
 * `language` to lock a card to one language (e.g. TypeScript on /typescript). When rendered inside
 * the docs (`docs`), the database switcher also joins the docs' persisted `dialect` group and shows
 * `<Database> only` on single-dialect queries.
 */

export type Dialect = 'postgres' | 'mysql' | 'sqlite' | 'clickhouse' | 'sqlserver';

/** The examples shown in the click-through card, by Inference's anchors, in its order. Named parameters are left out: `:name` is Reylo's addition to SQL, not what Reylo infers. */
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
  'json-unions',
  'optional-json-keys',
  'json-schema',
  'json-schema:2',
  // The longest queries last, so that clicking through in order meets the short ones first.
  'oneof',
  'bulk-inserts',
  'nested-fetching',
  'typed-json:2',
];

/** The examples the docs' card alone shows, beside those the homepage's and /typescript's share with it. */
const DOCS_ONLY = new Set(['json-unions', 'optional-json-keys', 'json-schema:2']);

/** A tab's own name and caption where the card is a later one in its section, whose heading and lede lean on the card before it. */
const OWN: Record<string, { title?: string; lede?: string }> = {
  'left-joins:2': { title: 'Narrowing in where' },
  'aggregates:2': { title: 'Rollups' },
  'returning-inserts:2': { title: 'Upserts', lede: 'An upsert returns one row, whether it inserts the row or updates it.' },
  'returning-inserts:4': { title: 'Old and new' },
  'json-schema:2': { title: 'JSON paths', lede: "A value read out of a JSON column is typed by the column's JSON Schema." },
};

export const EXAMPLES = SHOWN.map((id) => data.examples.find((e) => e.id === id))
  .filter((e): e is HomeExample => !!e)
  .map((e) => ({ ...e, ...OWN[e.id] }));

/** Every example the Inference section has, shown in the examples card or not. */
export const EXAMPLES_ALL = data.examples;

export const DIALECT_NAMES: Record<Dialect, DialectName> = {
  postgres: 'Postgres',
  mysql: 'MySQL',
  sqlite: 'SQLite',
  clickhouse: 'ClickHouse',
  sqlserver: 'SQL Server',
};

const NAME_TO_DIALECT: Record<DialectName, Dialect> = {
  Postgres: 'postgres',
  MySQL: 'mysql',
  SQLite: 'sqlite',
  ClickHouse: 'clickhouse',
  'SQL Server': 'sqlserver',
};

const ONE_LANGUAGE = LANGUAGES.length === 1;

/**
 * One panel per language, the chosen one shown: Darjeeling's tabs on the docs' `language` group
 * (components/inference-card.tsx, app/root.tsx), so a choice here or in the docs switches every
 * one and holds across visits, and the head script shows the saved one from the first paint
 * (`prepaintMarks`). `bar` is drawn first, inside the root, so its triggers switch the group;
 * without it the panels follow the choice made elsewhere. `stack` keeps every panel in the layout,
 * the hidden ones invisible, so the box is as large as its largest and nothing moves on a switch.
 * A language with no panel shows the first language's.
 */
export function Languages({ className, bar, stack, panels }: { className?: string; bar?: ReactNode; stack?: boolean; panels: Partial<Record<LanguageName, ReactNode>> }) {
  const ref = usePrepaintReady<HTMLDivElement>();
  if (ONE_LANGUAGE) {
    return (
      <div className={className}>
        {bar}
        {panels[LANGUAGES[0]!]}
      </div>
    );
  }
  return (
    <BaseTabs ref={ref} {...prepaintMarks('language', true)} groupId="language" persist defaultValue={LANGUAGES[0]} className={[className, 'rh-langs', stack && 'rh-langs-stack'].filter(Boolean).join(' ')}>
      {bar}
      {LANGUAGES.map((language) => (
        <BaseTabsContent key={language} value={language} forceMount tabIndex={-1} className="rh-lang">
          {panels[language] ?? panels[LANGUAGES[0]!]}
        </BaseTabsContent>
      ))}
    </BaseTabs>
  );
}

/* ── Code & table declaration hovers ────────────────────────────────────── */

const HoverContext = createContext<{ show: (at: HTMLElement, lines: Line[]) => void; hide: () => void } | null>(null);

/**
 * Highlighted lines, as lib/home-examples.ts tokenized them, each token in its colour by day and by
 * night (`.rh-tok` picks one; a window, dark on either theme, takes the night's). A table's name,
 * where `tables` holds its declaration, is underlined, and shows the declaration on hover or focus.
 */
export function Code({ lines, tables }: { lines: Line[]; tables?: Record<string, Line[]> }) {
  const hover = useContext(HoverContext);
  return lines.map((line, i) => (
    <span key={i} className="rh-line">
      {line.map(([text, light, dark, table], j) => {
        const style = { '--l': light, '--d': dark } as CSSProperties;
        const declaration = table ? tables?.[table] : undefined;
        if (!declaration || !hover) {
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
export function Tokens({ line }: { line: Line }) {
  return line.map(([text, light, dark], j) => (
    <span key={j} className="rh-tok" style={{ '--l': light, '--d': dark } as CSSProperties}>
      {text}
    </span>
  ));
}

/**
 * One popover for the page, as Twoslash shows a type: under the table's name, holding its `create
 * table`. It sits on the page's body, since the card clips what overflows it; it stays while the
 * pointer moves from the name into it, so a long declaration can be scrolled.
 */
export function TableHover({ children }: { children: ReactNode }) {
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

/* ── The inference card ─────────────────────────────────────────────────── */

function TypeScriptTypes({ variant }: { variant: HomeVariant }) {
  return (
    <>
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
    </>
  );
}

/**
 * The docs' inference card (components/inference-card.tsx, `.reylo-inference-card` in
 * app/global.css): Query, with the database switch at the right of its label's line, then Params
 * and Returns in a band under it.
 */
export function Card({
  variant,
  dialects,
  dialect,
  onDialect,
  tabs,
  syncDialect = false,
  language,
}: {
  variant: HomeVariant;
  dialects: Dialect[];
  dialect: Dialect;
  onDialect: (d: Dialect) => void;
  tabs?: ReactNode;
  syncDialect?: boolean;
  language?: LanguageName;
}) {
  return (
    <div className="rh-card">
      {tabs}
      <div className="rh-card-row">
        <div className="rh-card-label">Query</div>
        {dialects.length > 1 ? (
          <Switch dialects={dialects} dialect={dialect} onDialect={onDialect} syncDialect={syncDialect} />
        ) : syncDialect ? (
          <span className="reylo-dialect-only rh-switch">
            <DatabaseLogo name={DIALECT_NAMES[dialect]} />
            {DIALECT_NAMES[dialect]} only
          </span>
        ) : null}
        <pre className="rh-code">
          <Code lines={variant.sql} tables={variant.tables} />
        </pre>
      </div>
      <div className="rh-card-types">
        {language ? (
          language === 'Rust' ? (
            <RustTypes rust={variant.rust} />
          ) : (
            <TypeScriptTypes variant={variant} />
          )
        ) : (
          <>
            {!ONE_LANGUAGE && (
              <div className="rh-card-lang">
                <VariantSwitch group="language" values={LANGUAGES} label="Language" />
              </div>
            )}
            <Languages
              panels={{
                TypeScript: <TypeScriptTypes variant={variant} />,
                Rust: <RustTypes rust={variant.rust} />,
              }}
            />
          </>
        )}
      </div>
    </div>
  );
}

/** A statement's Rust types, as the docs' card shows them: Params where it has any, then Returns; or why Rust can't run it, on a database sqlx has no driver for. */
function RustTypes({ rust }: { rust?: HomeRust }) {
  if (!rust) return null;
  if ('error' in rust) {
    return (
      <div className="rh-card-row">
        <div className="rh-card-label">Error</div>
        <pre className="rh-code rh-card-error">{rust.error}</pre>
      </div>
    );
  }
  return (
    <>
      {rust.params && (
        <div className="rh-card-row">
          <div className="rh-card-label">Params</div>
          <pre className="rh-code">
            <Code lines={rust.params} />
          </pre>
        </div>
      )}
      <div className="rh-card-row">
        <div className="rh-card-label">Returns</div>
        <pre className="rh-code">
          <Code lines={rust.returns} />
        </pre>
      </div>
    </>
  );
}

/** The docs' database switch (components/database-menu.tsx), over the card's own choice of dialect, or synced with the docs' persisted `dialect` group when `syncDialect` is set. */
function Switch({ dialects, dialect, onDialect, syncDialect }: { dialects: Dialect[]; dialect: Dialect; onDialect: (d: Dialect) => void; syncDialect: boolean }) {
  const { open, shut, trigger, menu } = useDatabaseMenu();
  const label = DIALECT_NAMES[dialect];
  if (syncDialect) {
    return (
      <div className="reylo-db-switch rh-switch" data-open={open ? '' : undefined}>
        <span className="reylo-db-value">
          <DatabaseLogo name={label} />
          {label}
        </span>
        <Chevron />
        <button type="button" className="reylo-db-hit" aria-label={`Database: ${label}`} {...trigger} />
        {menu(
          <BaseTabsList aria-label="Database" className="reylo-db-list">
            {dialects.map((d) => {
              const name = DIALECT_NAMES[d];
              return (
                <BaseTabsTrigger key={d} value={name} data-state={d === dialect ? 'active' : undefined} onClick={shut}>
                  <DatabaseLogo name={name} />
                  <span>{name}</span>
                  {DIALECT_BADGES[name] ? <span className="reylo-db-badge">{DIALECT_BADGES[name]}</span> : null}
                  <Check />
                </BaseTabsTrigger>
              );
            })}
          </BaseTabsList>,
        )}
      </div>
    );
  }
  return (
    <div className="reylo-db-switch rh-switch" data-open={open ? '' : undefined}>
      <span className="reylo-db-value">
        <DatabaseLogo name={label} />
        {label}
      </span>
      <Chevron />
      <button type="button" className="reylo-db-hit" aria-label={`Database: ${label}`} {...trigger} />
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

/** Deep-link aliases mapping legacy anchor slugs to their matching example tab id. */
const EXAMPLE_ALIASES: Record<string, string> = {
  'typed-json': 'typed-json:2',
  'column-types': 'left-joins',
  values: 'aggregates',
  'json-paths': 'json-schema:2',
};

function findExampleIndex(examples: HomeExample[], query: string | null): number {
  if (!query) return -1;
  const target = EXAMPLE_ALIASES[query] ?? query;
  return examples.findIndex((e) => e.id === target);
}

const SHARED = EXAMPLES.filter((e) => !DOCS_ONLY.has(e.id));

function ExamplesBody({ docs, language }: { docs: boolean; language?: LanguageName }) {
  const { search } = useLocation();
  // The one list the query string, the tabs and the panel all read.
  const examples = docs ? EXAMPLES : SHARED;
  const [at, setAt] = useState(0);
  const [dialect, setDialect] = useState<Dialect>('postgres');
  useEffect(() => {
    const idx = findExampleIndex(examples, new URLSearchParams(search).get('example'));
    if (idx >= 0) setAt(idx);
  }, [examples, search]);
  const example = examples[at]!;
  const shown: Dialect = example.variants[dialect] ? dialect : (Object.keys(example.variants)[0] as Dialect);
  const tabs = (
    <div className="rh-tabs" role="tablist" aria-label="Examples">
      {examples.map((e, i) => (
        <button key={e.id} type="button" role="tab" aria-selected={i === at} className={i === at ? 'on' : undefined} onClick={() => setAt(i)}>
          {e.title}
        </button>
      ))}
    </div>
  );
  const inner = (
    <>
      <Card variant={example.variants[shown]!} dialects={Object.keys(example.variants) as Dialect[]} dialect={shown} onDialect={setDialect} tabs={tabs} syncDialect={docs} language={language} />
      <p className="rh-ex-caption">
        <Prose text={example.lede} />
      </p>
    </>
  );
  if (docs) {
    return (
      <div className="rh rh-ex rh-ex-docs not-prose">
        <BaseTabs
          groupId="dialect"
          persist
          value={DIALECT_NAMES[dialect]}
          onValueChange={(value) => {
            const next = NAME_TO_DIALECT[value as DialectName];
            if (next) setDialect(next);
          }}
        >
          {inner}
        </BaseTabs>
      </div>
    );
  }
  return (
    <section className="rh-examples">
      <div className="rh-ex">{inner}</div>
    </section>
  );
}

/**
 * The Inference section's examples in one interactive inference card: their names as tabs across
 * its top, balanced across rows, with the picked example's lede as a caption under it. The reader
 * picks one; none turns by itself. Wraps itself in `<TableHover>` when not already inside one
 * (such as inside MDX on the docs intro).
 */
export function InferenceExamples({ docs = false, language }: { docs?: boolean; language?: LanguageName }) {
  const hasHover = useContext(HoverContext) !== null;
  const body = <ExamplesBody docs={docs} language={language} />;
  return hasHover ? body : <TableHover>{body}</TableHover>;
}
