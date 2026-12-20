import type { ReactNode } from 'react';

const INLINE_CODE_RE = /`([^`]+)`/g;

/** Removes Markdown inline-code backticks for plain-text metadata (`<title>`, OG cards, alt text). */
export function stripInlineCode(text: string): string {
  return text.replace(INLINE_CODE_RE, '$1');
}

/** Renders backticked spans inside a blog title as styled `<code>` elements. */
export function renderInlineCode(text: string, className = 'bl-title-code'): ReactNode {
  if (!text.includes('`')) return text;
  const parts: ReactNode[] = [];
  let last = 0;
  for (const match of text.matchAll(INLINE_CODE_RE)) {
    const start = match.index ?? 0;
    if (start > last) parts.push(text.slice(last, start));
    parts.push(
      <code key={start} className={className}>
        {match[1]}
      </code>,
    );
    last = start + match[0].length;
  }
  if (last < text.length) parts.push(text.slice(last));
  return parts;
}
