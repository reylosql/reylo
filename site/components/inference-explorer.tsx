'use client';
import { createContext, useContext, useEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import data from 'virtual:home-examples';
import { DIALECT_BADGES, type DialectName } from '@/lib/dialects';
import type { HomeExample, HomeVariant, Line } from '@/lib/home-examples';
import { Check, Chevron, DatabaseLogo, useDatabaseMenu } from './database-menu';
import './inference-explorer.css';

type Dialect = 'postgres' | 'mysql' | 'sqlite' | 'sqlserver';

const DIALECT_NAMES: Record<Dialect, DialectName> = {
  postgres: 'Postgres',
  mysql: 'MySQL',
  sqlite: 'SQLite',
  sqlserver: 'SQL Server',
};

/** Curated inference capabilities, read from content/sections/03-inference.mdx via virtual:home-examples. */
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
  'json-schema',
  'oneof',
  'bulk-inserts',
  'nested-fetching',
  'typed-json:2',
] as const;

const OWN: Record<string, { title?: string; lede?: string }> = {
  'left-joins:2': { title: 'Narrowing in where' },
  'aggregates:2': { title: 'Rollups' },
  'returning-inserts:2': { title: 'Upserts', lede: 'An upsert returns one row, whether it inserts the row or updates it.' },
  'returning-inserts:4': { title: 'Old and new' },
};

/** Deep-link aliases mapping old /docs/inference#<anchor> slugs to the matching tab id. */
const ALIASES: Record<string, string> = {
  'typed-json': 'typed-json:2',
  'column-types': 'left-joins',
  values: 'aggregates',
};

const EXAMPLES: HomeExample[] = SHOWN.map((id) => data.examples.find((e) => e.id === id))
  .filter((e): e is HomeExample => !!e)
  .map((e) => ({ ...e, ...OWN[e.id] }));

const HoverContext = createContext<{ show: (at: HTMLElement, lines: Line[]) => void; hide: () => void }>({
  show: () => {},
  hide: () => {},
});

function Code({ lines, tables }: { lines: Line[]; tables?: Record<string, Line[]> }) {
  const hover = useContext(HoverContext);
  return lines.map((line, i) => (
    <span key={i} className="reylo-ie-line">
      {line.map(([text, light, dark, table], j) => {
        const style = { '--l': light, '--d': dark } as CSSProperties;
        const declaration = table ? tables?.[table] : undefined;
        if (!declaration) {
          return (
            <span key={j} className="reylo-ie-tok" style={style}>
              {text}
            </span>
          );
        }
        return (
          <span
            key={j}
            className="reylo-ie-tok reylo-ie-ref"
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
    const width = Math.min(576, window.innerWidth - 32);
    setShown({
      lines,
      left: Math.max(16, Math.min(box.left - 14, window.innerWidth - width - 16)) + window.scrollX,
      top: box.bottom + 6 + window.scrollY,
    });
  };
  return (
    <HoverContext.Provider value={{ show, hide }}>
      {children}
      {shown &&
        createPortal(
          <div className="reylo-ie-decl" role="tooltip" style={{ left: shown.left, top: shown.top }} onMouseEnter={keep} onMouseLeave={hide}>
            <pre className="reylo-ie-code">
              <Code lines={shown.lines} />
            </pre>
          </div>,
          document.body,
        )}
    </HoverContext.Provider>
  );
}

function Switch({ dialects, dialect, onDialect }: { dialects: Dialect[]; dialect: Dialect; onDialect: (d: Dialect) => void }) {
  const { open, shut, trigger, menu } = useDatabaseMenu();
  return (
    <div className="reylo-db-switch" data-open={open ? '' : undefined}>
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

function Prose({ text }: { text: string }) {
  return text.split(/(`[^`]+`)/).map((part, i) => (part.startsWith('`') ? <code key={i}>{part.slice(1, -1)}</code> : part));
}

function findExampleIndex(query: string | null): number {
  if (!query) return -1;
  const target = ALIASES[query] ?? query;
  return EXAMPLES.findIndex((e) => e.id === target);
}

/**
 * Interactive multi-tab showcase of Reylo's SQL type inference rules, embedded on the docs Intro
 * page. Reads the exact captured examples from `virtual:home-examples` (backed by
 * `content/sections/03-inference.mdx` and `lib/sql-modules.json`) and supports `?example=<id>`
 * deep links.
 */
export function InferenceExplorer() {
  const [at, setAt] = useState(0);
  const [dialect, setDialect] = useState<Dialect>('postgres');

  useEffect(() => {
    const pick = () => {
      const params = new URLSearchParams(window.location.search);
      const idx = findExampleIndex(params.get('example'));
      if (idx >= 0) setAt(idx);
    };
    pick();
    window.addEventListener('popstate', pick);
    return () => window.removeEventListener('popstate', pick);
  }, []);

  const example = EXAMPLES[at] ?? EXAMPLES[0]!;
  const dialects = (Object.keys(example.variants) as Dialect[]).filter((d) => d in DIALECT_NAMES);
  const shown: Dialect = example.variants[dialect] ? dialect : dialects[0]!;
  const variant: HomeVariant = example.variants[shown]!;

  return (
    <TableHover>
      <div className="reylo-ie not-prose">
        <div className="reylo-inference-card reylo-ie-card" data-layout="rows">
          <div className="reylo-ie-tabs" role="tablist" aria-label="Inference examples">
            {EXAMPLES.map((e, i) => (
              <button
                key={e.id}
                type="button"
                role="tab"
                aria-selected={i === at}
                className={i === at ? 'on' : undefined}
                onClick={() => setAt(i)}
              >
                {e.title}
              </button>
            ))}
          </div>
          <div className="reylo-inference-card-row" data-row="query">
            <div className="reylo-inference-card-label">Query</div>
            {dialects.length > 1 && (
              <div className="reylo-inference-card-switch">
                <Switch dialects={dialects} dialect={shown} onDialect={setDialect} />
              </div>
            )}
            <div className="reylo-inference-card-body">
              <pre className="reylo-ie-code">
                <Code lines={variant.sql} tables={variant.tables} />
              </pre>
            </div>
          </div>
          <div className="reylo-inference-card-types">
            <div className="reylo-inference-card-row" data-row="params">
              <div className="reylo-inference-card-label">Params</div>
              <div className="reylo-inference-card-body">
                <pre className="reylo-ie-code">
                  <Code lines={variant.params ?? [[['void', '#D73A49', '#F97583']]]} />
                </pre>
              </div>
            </div>
            <div className="reylo-inference-card-row" data-row="returns">
              <div className="reylo-inference-card-label">Returns</div>
              <div className="reylo-inference-card-body">
                <pre className="reylo-ie-code">
                  <Code lines={variant.returns} />
                </pre>
              </div>
            </div>
          </div>
        </div>
        <p className="reylo-ie-caption">
          <Prose text={example.lede} />
        </p>
      </div>
    </TableHover>
  );
}
