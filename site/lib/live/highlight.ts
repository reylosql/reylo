// The live card's highlighting: Shiki with the page's two themes and only the languages the card
// shows, SQL and TypeScript, and Rust while the docs show it (lib/languages.ts), on Shiki's
// JavaScript regex engine, loaded with the editor when a reader first clicks into the card. Its tokens carry `--shiki-light` and `--shiki-dark` as the
// page's own blocks do, so the theme switch colours them the same way.
import { createHighlighterCore, type HighlighterCore } from 'shiki/core';
import { createJavaScriptRegexEngine } from 'shiki/engine/javascript';
import { SHOW_RUST } from '../languages.ts';

export type Token = { content: string; style: string };

/** The languages it highlights; Rust only while the docs show it. */
export type Lang = 'sql' | 'ts' | 'rust';

let highlighter: Promise<HighlighterCore> | undefined;

export function loadHighlighter(): Promise<HighlighterCore> {
  return (highlighter ??= createHighlighterCore({
    themes: [import('shiki/themes/github-light.mjs'), import('shiki/themes/github-dark.mjs')],
    langs: [import('shiki/langs/sql.mjs'), import('shiki/langs/typescript.mjs'), ...(SHOW_RUST ? [import('shiki/langs/rust.mjs')] : [])],
    engine: createJavaScriptRegexEngine(),
  }));
}

/** The text's lines as tokens, each with its two themes' colours as CSS variables. */
export function tokens(h: HighlighterCore, text: string, lang: Lang): Token[][] {
  const lines = h.codeToTokens(text, { lang, themes: { light: 'github-light', dark: 'github-dark' }, defaultColor: false }).tokens;
  return lines.map((line) =>
    line.map((t) => {
      const style = t.htmlStyle;
      return { content: t.content, style: typeof style === 'string' ? style : Object.entries(style ?? {}).map(([k, v]) => `${k}:${v}`).join(';') };
    }),
  );
}
