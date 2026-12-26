import { Variant, VariantSwitch, VariantTabs } from 'darjeeling/components';
import type { ReactNode } from 'react';
import { DIALECTS } from '@/lib/dialects';
import { LANGUAGES, type LanguageName } from '@/lib/languages';
import { DialectSwitch } from './dialect-tabs';

/*
 * The inference cards: a statement with the types Reylo infers for it, in one card of
 * labelled rows, Schema (where the example needs one), Query, Params and Returns, every row
 * visible at once, scannable without a click on a tab. Each switch sits on the line of what it
 * changes: the database on the Query row's, the language (TypeScript or Rust) on the
 * Params and Returns band's. The page writes `<InferenceCard>` around a schema
 * block and a statement; lib/remark-mapper.ts fills it with a panel per dialect, the rows read off
 * the statement's captured module, which follow the page's dialect and language choices. Where the
 * docs show one language (lib/languages.ts), its panels show alone, with no language switch.
 * A card is the frame of the code in it, so its class is `dk-plain-code` too, which keeps
 * Darjeeling's own frame off each block.
 */

const ONE_LANGUAGE = LANGUAGES.length === 1;

/** The card. `layout` is `side` (the parameters and the result beside the query) or `rows` (under it). */
export function InferenceCard({ layout = 'side', children }: { layout?: 'side' | 'rows'; children: ReactNode }) {
  return (
    <div className="reylo-inference-card dk-plain-code" data-layout={layout}>
      <div className="reylo-inference-card-scroll">{children}</div>
    </div>
  );
}

/** A static card with the same frame as `<InferenceCard>`, for showing another tool's inferred type beside a statement. */
export function QueryCard({ children }: { children: ReactNode }) {
  return <InferenceCard layout="rows">{children}</InferenceCard>;
}

/** A wide side-by-side comparison card: full-width SQL query on top, two neutral return-type panes (`SQLx` and `Reylo`) underneath. */
export function CompareCard({ children }: { children: ReactNode }) {
  return <div className="reylo-compare-card dk-plain-code">{children}</div>;
}

/** The full-width SQL band at the top of `<CompareCard>`. */
export function CompareCardQuery({ label = 'Query', children }: { label?: string; children: ReactNode }) {
  return (
    <div className="reylo-compare-query">
      <div className="reylo-compare-label">{label}</div>
      <div className="reylo-compare-body">{children}</div>
    </div>
  );
}

/** The 50/50 split container underneath `<CompareCardQuery>` (stacks vertically on phones). */
export function CompareCardSplit({ children }: { children: ReactNode }) {
  return <div className="reylo-compare-split">{children}</div>;
}

/** One side of `<CompareCardSplit>`, headed simply by the tool's name (e.g. `SQLx` or `Reylo`). */
export function CompareCardPane({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="reylo-compare-pane">
      <div className="reylo-compare-pane-title">{title}</div>
      <div className="reylo-compare-body">{children}</div>
    </div>
  );
}

/** One labelled row of the card: its label, then its code. `badge` sits right-aligned on the label's line (for naming another tool, as `sqlx::query!`); `dialects` puts the database switch on the label's line, for the Query row of a card whose statement differs by database. */
export function InferenceCardRow({ label, badge, dialects, children }: { label: string; badge?: string; dialects?: string; children: ReactNode }) {
  const shown = dialects ? DIALECTS.filter((d) => dialects.split(',').includes(d)) : [];
  return (
    <div className="reylo-inference-card-row" data-row={label.toLowerCase()}>
      <div className="reylo-inference-card-label">
        {label}
        {badge && <span className="reylo-card-badge">{badge}</span>}
      </div>
      {dialects && (
        <div className="reylo-inference-card-switch">
          <DialectSwitch dialects={shown.length < DIALECTS.length ? shown.join(',') : undefined} />
        </div>
      )}
      <div className="reylo-inference-card-body">{children}</div>
    </div>
  );
}

/** A quiet link under the card, at its right, that opens its Postgres statement in the playground (/play). */
export function InferenceCardPlay({ href }: { href: string }) {
  // Inside `not-prose`, so the prose's link underline stays off it.
  return (
    <div className="reylo-inference-card-play not-prose">
      <a href={href}>
        <svg viewBox="0 0 10 12" aria-hidden="true">
          <path d="M1 1.2v9.6a.6.6 0 0 0 .92.5l7.4-4.8a.6.6 0 0 0 0-1L1.92.7A.6.6 0 0 0 1 1.2Z" />
        </svg>
        Open in playground
      </a>
    </div>
  );
}

/** The Params and Returns rows together: a column beside the query, or a band under it. */
export function InferenceCardTypes({ children }: { children: ReactNode }) {
  return <div className="reylo-inference-card-types">{children}</div>;
}

/** The Params and Returns rows in each language, following the page's language choice, with the language switch on the band's first line (lib/remark-mapper.ts writes them). With `fixed`, shows its children alone with no switch. */
export function InferenceLanguages({ fixed = false, children }: { fixed?: boolean; children: ReactNode }) {
  if (ONE_LANGUAGE || fixed) return <div className="reylo-inference-languages">{children}</div>;
  return (
    <div className="reylo-inference-languages">
      <div className="reylo-inference-card-switch">
        <VariantSwitch group="language" values={LANGUAGES} label="Language" />
      </div>
      <VariantTabs group="language" values={LANGUAGES} follow>
        {children}
      </VariantTabs>
    </div>
  );
}

/** One language's rows inside `<InferenceLanguages>`. */
export function InferenceLanguage({ value, children }: { value: LanguageName; children: ReactNode }) {
  if (ONE_LANGUAGE) return value === LANGUAGES[0] ? children : null;
  return <Variant value={value}>{children}</Variant>;
}

/** A block outside a card in each language, following the page's language choice, under a `<LanguageSwitch />`: no switch or band of its own. */
export function LanguagePanels({ children }: { children: ReactNode }) {
  if (ONE_LANGUAGE) return children;
  return (
    <VariantTabs group="language" values={LANGUAGES} follow>
      {children}
    </VariantTabs>
  );
}

/** One language's panel inside `<LanguagePanels>`. */
export function LanguagePanel({ value, children }: { value: LanguageName; children: ReactNode }) {
  if (ONE_LANGUAGE) return value === LANGUAGES[0] ? children : null;
  return <Variant value={value}>{children}</Variant>;
}

/** TypeScript | Rust over a block whose panels follow the page's language choice, as Inference's Primitives. */
export function LanguageSwitch() {
  if (ONE_LANGUAGE) return null;
  return (
    <div className="reylo-language-switch">
      <VariantSwitch group="language" values={LANGUAGES} label="Language" />
    </div>
  );
}
