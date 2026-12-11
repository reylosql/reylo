'use client';

import { Fragment, type CSSProperties, type ReactNode, useEffect, useState } from 'react';
import { flushSync } from 'react-dom';
import { useTheme } from 'darjeeling/components';
import { DESLOP_REPO_URL, type CodeLine } from '@/lib/deslop-content';

export async function copyText(text: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const el = document.createElement('textarea');
    el.value = text;
    el.setAttribute('readonly', '');
    el.style.position = 'fixed';
    el.style.opacity = '0';
    document.body.appendChild(el);
    el.select();
    document.execCommand('copy');
    document.body.removeChild(el);
  }
}

/**
 * Recursive inline Markdown renderer supporting backtick code spans (including double-backtick
 * template-literal spans), Markdown links, **bold** (including nested code/links), and *italic*.
 */
export function RichText({ text }: { text: string }): ReactNode {
  const nodes: ReactNode[] = [];
  let i = 0;
  let key = 0;
  let buf = '';

  const flush = () => {
    if (buf) {
      nodes.push(<Fragment key={key++}>{buf}</Fragment>);
      buf = '';
    }
  };

  while (i < text.length) {
    // 1. Double-double backticks used around JS tagged templates: `` `` sql<T>`...` `` ``
    if (text.startsWith('`` `` ', i)) {
      const end = text.indexOf(' `` ``', i + 6);
      if (end !== -1) {
        flush();
        nodes.push(<code key={key++}>{text.slice(i + 6, end).trim()}</code>);
        i = end + 6;
        continue;
      }
    }

    // 2. Double backtick code span: ``...``
    if (text.startsWith('``', i)) {
      const end = text.indexOf('``', i + 2);
      if (end !== -1) {
        flush();
        nodes.push(<code key={key++}>{text.slice(i + 2, end).trim()}</code>);
        i = end + 2;
        continue;
      }
    }

    // 3. Single backtick code span: `...`
    if (text[i] === '`') {
      const end = text.indexOf('`', i + 1);
      if (end !== -1) {
        flush();
        nodes.push(<code key={key++}>{text.slice(i + 1, end)}</code>);
        i = end + 1;
        continue;
      }
    }

    // 4. Markdown link: [label](url)
    if (text[i] === '[') {
      const closeBracket = findClosingBracket(text, i);
      if (closeBracket !== -1 && text[closeBracket + 1] === '(') {
        const closeParen = text.indexOf(')', closeBracket + 2);
        if (closeParen !== -1) {
          const label = text.slice(i + 1, closeBracket);
          const href = text.slice(closeBracket + 2, closeParen).trim();
          const isExternal = /^https?:\/\//.test(href);
          flush();
          nodes.push(
            <a
              key={key++}
              className="ds-inline-link"
              href={href}
              {...(isExternal ? { rel: 'noreferrer noopener', target: '_blank' } : {})}
            >
              <RichText text={label} />
            </a>,
          );
          i = closeParen + 1;
          continue;
        }
      }
    }

    // 5. Bold: **...**
    if (text.startsWith('**', i)) {
      const end = findClosingDoubleStar(text, i + 2);
      if (end !== -1) {
        flush();
        nodes.push(
          <strong key={key++}>
            <RichText text={text.slice(i + 2, end)} />
          </strong>,
        );
        i = end + 2;
        continue;
      }
    }

    // 6. Italic: *...* (not followed by space, and closing * not preceded by space)
    if (text[i] === '*' && text[i + 1] !== ' ' && text[i + 1] !== '*') {
      const end = findClosingSingleStar(text, i + 1);
      if (end !== -1) {
        flush();
        nodes.push(
          <em key={key++}>
            <RichText text={text.slice(i + 1, end)} />
          </em>,
        );
        i = end + 1;
        continue;
      }
    }

    buf += text[i];
    i++;
  }

  flush();
  return nodes;
}

function findClosingBracket(text: string, openIndex: number): number {
  let depth = 0;
  let inCode = false;
  for (let i = openIndex; i < text.length; i++) {
    const ch = text[i];
    if (ch === '`') {
      inCode = !inCode;
      continue;
    }
    if (inCode) continue;
    if (ch === '[') depth++;
    else if (ch === ']') {
      depth--;
      if (depth === 0) return i;
    }
  }
  return -1;
}

function findClosingDoubleStar(text: string, startIndex: number): number {
  let i = startIndex;
  while (i < text.length) {
    if (text.startsWith('`` `` ', i)) {
      const end = text.indexOf(' `` ``', i + 6);
      if (end !== -1) {
        i = end + 6;
        continue;
      }
    }
    if (text.startsWith('``', i)) {
      const end = text.indexOf('``', i + 2);
      if (end !== -1) {
        i = end + 2;
        continue;
      }
    }
    if (text[i] === '`') {
      const end = text.indexOf('`', i + 1);
      if (end !== -1) {
        i = end + 1;
        continue;
      }
    }
    if (text.startsWith('**', i)) return i;
    i++;
  }
  return -1;
}

function findClosingSingleStar(text: string, startIndex: number): number {
  let i = startIndex;
  while (i < text.length) {
    if (text[i] === '`') {
      const end = text.indexOf('`', i + 1);
      if (end !== -1) {
        i = end + 1;
        continue;
      }
    }
    if (text[i] === '*' && text[i - 1] !== ' ' && text[i + 1] !== '*') return i;
    i++;
  }
  return -1;
}

export function CopyIcon({ done, className }: { done: boolean; className?: string }) {
  return done ? (
    <svg
      className={className}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M3 8.5l3.2 3.2L13 4.8" />
    </svg>
  ) : (
    <svg
      className={className}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <rect x="5.25" y="5.25" width="8.5" height="8.5" rx="1.75" />
      <path d="M10.75 5.25v-1.5a1.5 1.5 0 0 0-1.5-1.5h-5.5a1.5 1.5 0 0 0-1.5 1.5v5.5a1.5 1.5 0 0 0 1.5 1.5h1.5" />
    </svg>
  );
}

export function ExternalArrow({ className }: { className?: string }) {
  return (
    <svg
      className={className}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M5.5 4.5h6v6M11.5 4.5l-7 7" />
    </svg>
  );
}

export function BackArrow({ className }: { className?: string }) {
  return (
    <svg
      className={className}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M13 8H3.5M7.5 4 3.5 8l4 4" />
    </svg>
  );
}

export function RightArrow({ className }: { className?: string }) {
  return (
    <svg
      className={className}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M3.5 8h9M8.5 4l4 4-4 4" />
    </svg>
  );
}

export function ThemeToggle() {
  const { setTheme, resolvedTheme } = useTheme();
  const [mounted, setMounted] = useState(false);
  useEffect(() => setMounted(true), []);
  const current = mounted ? resolvedTheme : null;

  const toggle = () => {
    const next = current === 'light' ? 'dark' : 'light';
    if (document.startViewTransition) {
      document.startViewTransition(() => flushSync(() => setTheme(next)));
    } else {
      setTheme(next);
    }
  };

  return (
    <button
      type="button"
      className="ds-theme-toggle"
      aria-label={current === 'light' ? 'Switch to dark theme' : 'Switch to light theme'}
      onClick={toggle}
      data-theme-toggle=""
    >
      <span className={current === 'light' ? 'ds-theme-opt ds-theme-opt-active' : 'ds-theme-opt'}>
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <circle cx="12" cy="12" r="4" />
          <path d="M12 2v2" />
          <path d="M12 20v2" />
          <path d="m4.93 4.93 1.41 1.41" />
          <path d="m17.66 17.66 1.41 1.41" />
          <path d="M2 12h2" />
          <path d="M20 12h2" />
          <path d="m6.34 17.66-1.41 1.41" />
          <path d="m19.07 4.93-1.41 1.41" />
        </svg>
      </span>
      <span className={current === 'dark' ? 'ds-theme-opt ds-theme-opt-active' : 'ds-theme-opt'}>
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M20.985 12.486a9 9 0 1 1-9.473-9.472c.405-.022.617.46.402.803a6 6 0 0 0 8.268 8.268c.344-.215.825-.004.803.401" />
        </svg>
      </span>
    </button>
  );
}

export function HighlightedLines({ lines }: { lines: CodeLine[] }) {
  return (
    <pre className="ds-pre">
      <code>
        {lines.map((line, i) => (
          <span className="ds-code-line" key={i}>
            {line.length === 0
              ? '\n'
              : line.map(([text, light, dark], j) => (
                  <span
                    key={j}
                    style={{ '--shiki-light': light, '--shiki-dark': dark } as CSSProperties}
                  >
                    {text}
                  </span>
                ))}
            {i < lines.length - 1 ? '\n' : ''}
          </span>
        ))}
      </code>
    </pre>
  );
}

export function DeslopFooter() {
  return (
    <footer className="ds-foot">
      <a href={`${DESLOP_REPO_URL}/blob/main/LICENSE`} rel="noreferrer noopener" target="_blank">
        MIT licensed
      </a>
      <span className="ds-meta-sep" aria-hidden="true">·</span>
      <a href={DESLOP_REPO_URL} rel="noreferrer noopener" target="_blank">
        Open source on GitHub
      </a>
      <span className="ds-meta-sep" aria-hidden="true">·</span>
      <span>
        Maintained by <a href="https://reylo.dev">Reylo</a>
      </span>
    </footer>
  );
}
