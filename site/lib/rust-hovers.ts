import type { ShikiTransformer } from 'shiki';

/** A hast node, as much of one as this file reads and writes. */
type HastNode = { type: string; tagName?: string; value?: string; properties?: Record<string, unknown>; children?: HastNode[] };

/*
 * Twoslash-style hover type popups and red error squiggles for Rust code blocks: write directive
 * comments at the top of a `rust` fence:
 *
 *   // @type post = Option<get_post::Row>
 *   // @type[2] post = get_post::Row
 *   // @type post.status = get_post::Status
 *   // @squiggle Option<i64>
 *   // @squiggle[1] Option<i64>
 *
 * Directives are stripped before Shiki tokenizes the block (and stripped from Markdown exports via
 * `stripRustHoverDirectives`). Each `@type` match gets Darjeeling's standard
 * `<Popup className="twoslash-hover">` HAST wrapper, and each `@squiggle` match gets Reylo's red
 * wavy underline class (`.reylo-compare-card-wrong`).
 */

type Directive =
  | { kind: 'type'; expr: string; type: string; occurrence?: number }
  | { kind: 'squiggle'; expr: string; occurrence?: number };

const TYPE_DIRECTIVE_RE = /^[ \t]*\/\/[ \t]*@type(?:\[(\d+)\])?[ \t]+([^=\n]+?)[ \t]*=[ \t]*(.+?)[ \t]*$/;
const SQUIGGLE_DIRECTIVE_RE = /^[ \t]*\/\/[ \t]*@squiggle(?:\[(\d+)\])?[ \t]+(.+?)[ \t]*$/;
const MARK = 'data-reylo-rust-hover';

/** Strips `// @type ...` and `// @squiggle ...` directive lines from MDX or Markdown text. */
export function stripRustHoverDirectives(text: string): string {
  return text
    .replace(/^[ \t]*\/\/[ \t]*@type(?:\[\d+\])?[ \t]+[^=\n]+?=[ \t]*[^\n]*\r?\n?/gm, '')
    .replace(/^[ \t]*\/\/[ \t]*@squiggle(?:\[\d+\])?[ \t]+[^\n]*\r?\n?/gm, '');
}

/** Splits `// @type` and `// @squiggle` lines out of a Rust block, returning clean code and directives. */
function parseDirectives(code: string): { clean: string; directives: Directive[] } {
  const directives: Directive[] = [];
  const kept: string[] = [];
  for (const line of code.split('\n')) {
    const mType = TYPE_DIRECTIVE_RE.exec(line);
    if (mType) {
      directives.push({
        kind: 'type',
        occurrence: mType[1] ? Number.parseInt(mType[1], 10) : undefined,
        expr: mType[2]!.trim(),
        type: mType[3]!.trim(),
      });
      continue;
    }
    const mSquiggle = SQUIGGLE_DIRECTIVE_RE.exec(line);
    if (mSquiggle) {
      directives.push({
        kind: 'squiggle',
        occurrence: mSquiggle[1] ? Number.parseInt(mSquiggle[1], 10) : undefined,
        expr: mSquiggle[2]!.trim(),
      });
      continue;
    }
    kept.push(line);
  }
  return { clean: kept.join('\n'), directives };
}

/**
 * Finds non-overlapping spans of each directive expression in `code`, ignoring `//` comments and
 * `"..."` string literals. Word boundaries are enforced at identifier edges so `id` never matches
 * inside `author_id` or `title`.
 */
function findSpans(code: string, directives: Directive[]): { start: number; end: number; key: string }[] {
  // Mask string literals and line comments with spaces so indices stay identical to `code`.
  const chars = [...code];
  for (let i = 0; i < chars.length; ) {
    const c = chars[i]!;
    if (c === '/' && chars[i + 1] === '/') {
      while (i < chars.length && chars[i] !== '\n') chars[i++] = ' ';
    } else if (c === '"') {
      chars[i++] = ' ';
      while (i < chars.length && chars[i] !== '"') {
        if (chars[i] === '\\' && i + 1 < chars.length) {
          chars[i++] = ' ';
          chars[i++] = ' ';
        } else {
          if (chars[i] !== '\n') chars[i] = ' ';
          i++;
        }
      }
      if (i < chars.length) chars[i++] = ' ';
    } else {
      i++;
    }
  }
  const masked = chars.join('');
  const isIdent = (ch: string | undefined) => !!ch && /[A-Za-z0-9_]/.test(ch);

  const candidates: { start: number; end: number; key: string; len: number; exact: boolean }[] = [];
  directives.forEach((d, idx) => {
    const key = String(idx);
    const expr = d.expr;
    if (!expr) return;
    const startsIdent = isIdent(expr[0]);
    const endsIdent = isIdent(expr[expr.length - 1]);
    let seen = 0;
    let from = 0;
    while (from < masked.length) {
      const at = masked.indexOf(expr, from);
      if (at < 0) break;
      const end = at + expr.length;
      from = at + 1;
      if (startsIdent && isIdent(masked[at - 1])) continue;
      if (endsIdent && isIdent(masked[end])) continue;
      seen++;
      if (d.occurrence !== undefined && seen !== d.occurrence) continue;
      candidates.push({ start: at, end, key, len: expr.length, exact: d.occurrence !== undefined });
    }
  });

  // Prefer longer expressions (e.g. `post.status` over `post`), then indexed occurrences over wildcards.
  candidates.sort((a, b) => b.len - a.len || Number(b.exact) - Number(a.exact) || a.start - b.start);
  const picked: { start: number; end: number; key: string }[] = [];
  for (const c of candidates) {
    if (picked.some((p) => c.start < p.end && c.end > p.start)) continue;
    picked.push({ start: c.start, end: c.end, key: c.key });
  }
  picked.sort((a, b) => a.start - b.start);
  return picked;
}

export const rustHovers: ShikiTransformer = {
  name: 'reylo:rust-hovers',
  preprocess(code, options) {
    if (options.lang !== 'rust' && options.lang !== 'rs') return;
    if (!code.includes('@type') && !code.includes('@squiggle')) return;
    const { clean, directives } = parseDirectives(code);
    if (!directives.length) return;
    const spans = findSpans(clean, directives);
    if (!spans.length) return clean;
    const hasTypeHovers = spans.some(({ key }) => directives[Number(key)]!.kind === 'type');
    if (hasTypeHovers) {
      (this.meta as { reyloRustHovers?: Directive[] }).reyloRustHovers = directives;
    }
    options.decorations = [
      ...(options.decorations ?? []),
      ...spans.map(({ start, end, key }) => {
        const d = directives[Number(key)]!;
        if (d.kind === 'squiggle') {
          return { start, end, properties: { class: 'reylo-compare-card-wrong' } };
        }
        return { start, end, properties: { [MARK]: key } };
      }),
    ];
    return clean;
  },
  pre(pre) {
    if ((this.meta as { reyloRustHovers?: unknown }).reyloRustHovers) this.addClassToHast(pre, 'twoslash');
  },
  root(root) {
    const directives = (this.meta as { reyloRustHovers?: Directive[] }).reyloRustHovers;
    if (!directives) return;
    const popups = new Map<string, HastNode[]>();
    const popup = (key: string) => {
      if (!popups.has(key)) {
        const d = directives[Number(key)]!;
        if (d.kind !== 'type') return [];
        const snippet = `${d.expr}: ${d.type}`;
        const hast = this.codeToHast(snippet, { ...this.options, lang: 'rust', meta: {}, transformers: [], decorations: [] });
        const code = (hast as unknown as HastNode).children![0]!.children![0]!.children!;
        popups.set(key, code);
      }
      return popups.get(key)!;
    };
    const visit = (node: HastNode) => {
      node.children?.forEach((child, i) => {
        if (child.type !== 'element') return;
        const key = child.properties?.[MARK];
        if (typeof key !== 'string') return visit(child);
        delete child.properties![MARK];
        node.children![i] = {
          type: 'element',
          tagName: 'Popup',
          properties: { class: 'twoslash-hover' },
          children: [
            {
              type: 'element',
              tagName: 'PopupContent',
              properties: { class: 'twoslash-popup-container nd-copy-ignore' },
              children: [
                {
                  type: 'element',
                  tagName: 'div',
                  properties: { class: 'twoslash shiki fd-codeblock prose-no-margin reylo-table-decl' },
                  children: [{ type: 'element', tagName: 'code', properties: { class: 'twoslash-popup-code' }, children: popup(key) }],
                },
              ],
            },
            { type: 'element', tagName: 'PopupTrigger', properties: {}, children: [child] },
          ],
        };
      });
    };
    visit(root as unknown as HastNode);
  },
};
