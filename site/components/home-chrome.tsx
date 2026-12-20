import { useState } from 'react';
import { BaseTabs, BaseTabsContent, prepaintMarks, usePrepaintReady } from 'darjeeling/components';
import { StarPill } from './star-pill';
import { Wordmark } from './wordmark';
import { VariadicMark } from './migrate-landing';
import { LANGUAGE_FILES, LANGUAGES, SHOW_RUST, type LanguageName } from '@/lib/languages';
import { githubUrl, introUrl } from '@/lib/layout.shared';
import './home-landing.css';

/*
 * The homepage's bar, install row and foot (components/home-landing.tsx), which the blog's index
 * (components/blog-index.tsx) and the product landings (migrate, typescript, rust) share, in the
 * styles of home-landing.css. Their own module, so the blog's page doesn't load the homepage's
 * examples.
 */

/** The blog post (content/blog) the announcement banner links: the latest launch, which a patch release never replaces. */
export const NEWS = { href: '/blog/reylo-0-13-0', title: 'Reylo v0.13 — Reylo for Rust, Postgres streaming, and savepoints' };

/** Sticky full-width release banner sitting at the very top of blueprint landing pages, above the main navigation bar. */
export function StickyAnnouncementBar({ href = NEWS.href, title = NEWS.title }: { href?: string; title?: string } = {}) {
  return (
    <div className="rh-top-banner" role="region" aria-label="Latest release">
      <a className="rh-top-banner-link" href={href}>
        <span className="rh-new-chip">
          <span>New</span>
        </span>
        <span className="rh-top-banner-title">{title}</span>
        <span className="rh-top-banner-arrow" aria-hidden="true">
          →
        </span>
      </a>
    </div>
  );
}

/** Precision `+` drafting crosshairs placed on the exact left and right vertical rail intersections. */
export function Crosshairs({ bottom = false }: { bottom?: boolean }) {
  return (
    <>
      <span className="rh-xhair rh-xhair-tl" aria-hidden="true" />
      <span className="rh-xhair rh-xhair-tr" aria-hidden="true" />
      {bottom && (
        <>
          <span className="rh-xhair rh-xhair-bl" aria-hidden="true" />
          <span className="rh-xhair rh-xhair-br" aria-hidden="true" />
        </>
      )}
    </>
  );
}

/** The homepage's links: the docs, the playground, Migrate and the blog. */
const LINKS: [label: string, href: string][] = [
  ['Docs', introUrl],
  ['Playground', '/play'],
  ['Migrate', '/migrate'],
  ['Blog', '/blog'],
];

/** The bar at the top of the homepage, the blog's index and the product landings: the Reylo wordmark (always linking to `/`), the links and the star pill with its note. */
export function Nav({ stars, links = LINKS }: { stars?: number; links?: [label: string, href: string][] }) {
  return (
    <nav className="ml-nav rh-nav">
      <a className="ml-brand ml-wordmark" href="/" aria-label="Reylo">
        <Wordmark />
      </a>
      <div className="ml-links rh-links">
        {links.map(([label, href]) => (
          <a key={label} href={href}>
            {label}
          </a>
        ))}
        <span className="rh-star-wrap">
          <StarPill stars={stars} />
          <StarNote />
        </span>
      </div>
    </nav>
  );
}

const INSTALL = 'npm i reylo';

export type InstallMethod = {
  label: string;
  command: string;
  prompt?: string;
};

export function CopyIcon({ done }: { done: boolean }) {
  return done ? (
    <svg viewBox="0 0 16 16" aria-hidden="true">
      <path d="M3 8.5l3.2 3.2L13 4.8" />
    </svg>
  ) : (
    <svg viewBox="0 0 16 16" aria-hidden="true">
      <rect x="5.25" y="5.25" width="8.5" height="8.5" rx="1.75" />
      <path d="M10.75 5.25v-1.5a1.5 1.5 0 0 0-1.5-1.5h-5.5a1.5 1.5 0 0 0-1.5 1.5v5.5a1.5 1.5 0 0 0 1.5 1.5h1.5" />
    </svg>
  );
}

/**
 * The install command, with "Read the docs", which opens the docs (`docs`, the intro by default) at their top: side by side where the width allows. `centered` centres the two.
 * Given an `agentPrompt`, a quiet "Copy agent prompt" sits on its own line under them, the next step for a reader who sets projects up with a coding agent.
 * With `methods`, renders a method switcher (defaulting to the first item, e.g. `curl`) over a fixed-width command stack so switching never shifts "Read the docs".
 * With `languages`, the command follows the site's chosen language (`npm i reylo` or `cargo add reylo`).
 */
export function Install({
  centered,
  docs = introUrl,
  agentPrompt,
  primaryAgentPrompt = false,
  languages = false,
  methods,
  command: fixedCommand,
}: {
  centered?: boolean;
  docs?: string;
  agentPrompt?: string;
  primaryAgentPrompt?: boolean;
  languages?: boolean;
  methods?: readonly InstallMethod[];
  command?: string;
}) {
  const [copied, setCopied] = useState(false);
  const [methodAt, setMethodAt] = useState(0);
  const [language, setLanguage] = useState<LanguageName>(LANGUAGES[0]!);
  const activeMethod = methods?.[methodAt];
  const command = activeMethod?.command ?? fixedCommand ?? (languages ? LANGUAGE_FILES[language].install : INSTALL);
  const prompt = activeMethod?.prompt ?? '$';
  const showPrimaryAgent = primaryAgentPrompt && agentPrompt !== undefined;
  return (
    <div className={`ml-install rh-install${centered ? ' ml-centered' : ''}${methods && methods.length > 1 ? ' rh-install-multi' : ''}`}>
      <div className="ml-big">
        <div className="ml-box">
          {methods && methods.length > 1 && (
            <div className="rh-install-labels" role="tablist" aria-label="Install method">
              {methods.map((m, i) => (
                <button
                  key={m.label}
                  type="button"
                  role="tab"
                  aria-selected={i === methodAt}
                  className={i === methodAt ? 'on' : undefined}
                  onClick={() => {
                    setMethodAt(i);
                    setCopied(false);
                  }}
                >
                  {m.label}
                </button>
              ))}
            </div>
          )}
          <div className="ml-cmd">
            <span className="ml-dollar">{prompt}</span>
            {methods && methods.length > 1 ? (
              <span className="rh-cmd-stack">
                {methods.map((m, i) => (
                  <span key={m.label} className="rh-cmd-item" data-on={i === methodAt || undefined} aria-hidden={i !== methodAt || undefined}>
                    {m.command}
                  </span>
                ))}
              </span>
            ) : !fixedCommand && languages && LANGUAGES.length > 1 ? (
              <InstallCommands value={language} onValueChange={setLanguage} />
            ) : (
              <span>{command}</span>
            )}
            <button
              type="button"
              className="ml-copybtn"
              aria-label="Copy the command"
              onClick={() => {
                void navigator.clipboard.writeText(command);
                setCopied(true);
                setTimeout(() => setCopied(false), 1400);
              }}
            >
              <CopyIcon done={copied} />
            </button>
          </div>
        </div>
        {showPrimaryAgent ? (
          <CopyAgentPromptButton text={agentPrompt} />
        ) : (
          <a className="ml-docs ml-docs-primary" href={docs}>
            Read the docs
            <svg viewBox="0 0 16 16" aria-hidden="true">
              <path d="M2.5 8h11M9 3.5 13.5 8 9 12.5" />
            </svg>
          </a>
        )}
      </div>
      {!showPrimaryAgent && agentPrompt !== undefined && <CopyAgentPromptLink text={agentPrompt} />}
    </div>
  );
}

/**
 * `languages`' commands, one per language, following the site's choice of language (the docs'
 * `language` tab group): every command server-rendered so the head script shows the saved one from
 * the first paint, and the choice is held here too for the copy button.
 */
function InstallCommands({ value, onValueChange }: { value: LanguageName; onValueChange: (v: LanguageName) => void }) {
  const ref = usePrepaintReady<HTMLDivElement>();
  return (
    <BaseTabs ref={ref} {...prepaintMarks('language', true)} groupId="language" persist value={value} onValueChange={(v: string) => onValueChange(v as LanguageName)} className="rh-langs rh-install-cmds">
      {LANGUAGES.map((l) => (
        <BaseTabsContent key={l} value={l} forceMount tabIndex={-1} className="rh-lang">
          {LANGUAGE_FILES[l].install}
        </BaseTabsContent>
      ))}
    </BaseTabs>
  );
}

/**
 * "Leave a star!" in a hand, under the pill, and an arrow drawn from the end of it, sweeping right and
 * then up into the middle of the pill's underside; on a wide window, mirrored onto the pill's right. Drawn from the pill's own box (`.rh-star-note`), so
 * it lands on the pill at every width; the nav scrolls away with the page, and the note with it.
 */
function StarNote() {
  return (
    <>
      <svg className="rh-star-note rh-star-note-left" viewBox="0 0 170 84" fill="none" aria-hidden="true">
        <text x="62" y="62" textAnchor="end" transform="rotate(-4 62 62)">
          Leave a star!
        </text>
        <path d="M 72 57 C 110 63, 144 36, 150 3" />
        <path d="M 142 15 L 150 3 L 158 14" />
      </svg>
      <svg className="rh-star-note rh-star-note-right" viewBox="0 0 170 84" fill="none" aria-hidden="true">
        <text x="66" y="62" transform="rotate(-4 66 62)">
          Leave a star!
        </text>
        <path d="M 58 57 C 34 60, 20 36, 20 3" />
        <path d="M 12 14 L 20 3 L 28 15" />
      </svg>
    </>
  );
}

const FOOT_LINKS: [label: string, href: string][] = [
  ['Docs', introUrl],
  ...(SHOW_RUST ? ([['TypeScript', '/typescript'], ['Rust', '/rust']] as [string, string][]) : []),
  ['Inference', '/docs#inference'],
  ['Playground', '/play'],
  ['Migrate', '/migrate'],
  ['Blog', '/blog'],
  ['GitHub', githubUrl],
  ['npm', 'https://www.npmjs.com/package/reylo'],
  ...(SHOW_RUST ? ([['crates.io', 'https://crates.io/crates/reylo']] as [string, string][]) : []),
];

/** The foot of the homepage, the blog's index and the product landings: Reylo wordmark and links above a quiet colophon bar. */
export function Foot({ links = FOOT_LINKS }: { links?: [label: string, href: string][] }) {
  return (
    <footer className="ml-foot">
      <div className="ml-foot-top">
        <a className="ml-foot-brand" href="/" aria-label="Reylo">
          <Wordmark />
        </a>
        <div className="ml-foot-links">
          {links.map(([label, href]) => (
            <a key={label} href={href}>
              {label}
            </a>
          ))}
        </div>
      </div>
      <div className="ml-foot-bottom">
        <div className="ml-foot-legal">
          <span className="ml-foot-copy">© 2026 Pullfrog, Inc.</span>
          <span className="ml-foot-sep" aria-hidden="true">·</span>
          <span className="ml-license">MIT License</span>
        </div>
        <a className="ml-variadic" href="https://variadic.sh">
          <VariadicMark />A Variadic project
        </a>
      </div>
    </footer>
  );
}

/** Lucide's sparkles, the mark of Darjeeling's "Copy agent prompt": the prompt is for a coding agent. */
function SparklesIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z" />
      <path d="M20 3v4" />
      <path d="M22 5h-4" />
      <path d="M4 17v2" />
      <path d="M5 18H3" />
    </svg>
  );
}

/** Primary yellow "Copy agent prompt" button beside the hero install command (zero width shift on click). */
function CopyAgentPromptButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className="ml-docs ml-docs-primary rh-agent-primary"
      onClick={() => {
        void navigator.clipboard.writeText(text);
        setCopied(true);
        setTimeout(() => setCopied(false), 1600);
      }}
    >
      {copied ? <CopyIcon done /> : <SparklesIcon />}
      <span className="ml-agent-label">
        <span data-shown={!copied || undefined}>Copy agent prompt</span>
        <span data-shown={copied || undefined} aria-live="polite">
          Copied
        </span>
      </span>
    </button>
  );
}

/** "Copy agent prompt" under the install row, as a link: it copies the setup prompt the docs' agent card holds, and says "Copied" in the same place. */
function CopyAgentPromptLink({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className="ml-agent"
      onClick={() => {
        void navigator.clipboard.writeText(text);
        setCopied(true);
        setTimeout(() => setCopied(false), 1600);
      }}
    >
      <SparklesIcon />
      <span className="ml-agent-label">
        <span data-shown={!copied || undefined}>Copy agent prompt</span>
        <span data-shown={copied || undefined} aria-live="polite">
          Copied
        </span>
      </span>
    </button>
  );
}
