// Server-only loader for Database Deslop canonical Markdown staged into `site/.deslop/`
// by `scripts/deslop-source.ts`. Only imported inside route `loader()` functions so `node:fs`
// and Shiki never enter browser bundles.
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  DESLOP_PACKS,
  DESLOP_REFS_BASE_URL,
  findDeslopPack,
  type DeslopCategory,
  type DeslopRule,
  type PackDocBlock,
  type PackListItem,
  type PackTocItem,
  type ParsedPackPage,
  type RuleTag,
} from './deslop-content';
import { highlightCodeBlock } from './deslop-highlight';
import { siteUrl } from './layout.shared';

const PACK_BY_FILE = new Map(DESLOP_PACKS.map((p) => [p.file, p]));

const SHORT_CATEGORY_TITLES: Record<string, string> = {};

function resolveDeslopDir(): string {
  const fromModule = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../.deslop');
  if (existsSync(path.join(fromModule, 'SKILL.md'))) return fromModule;
  const fromCwd = path.resolve(process.cwd(), '.deslop');
  if (existsSync(path.join(fromCwd, 'SKILL.md'))) return fromCwd;
  throw new Error(
    `Missing staged canonical Database Deslop files in site/.deslop/. Run \`node scripts/deslop-source.ts\` in site/ first.`,
  );
}

function readCanonicalFile(relPath: string): string {
  const dir = resolveDeslopDir();
  const full = path.join(dir, relPath);
  if (!existsSync(full)) {
    throw new Error(`Missing canonical Database Deslop file: ${full}`);
  }
  return readFileSync(full, 'utf8');
}

function slugifyHeading(text: string): string {
  return text
    .replace(/``[^`]+``|`([^`]+)`/g, (_, inner: string | undefined) => inner ?? '')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/&/g, 'and')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
}

function stripHeadingRuleRefs(text: string): string {
  return text.replace(/\s*\(#\d+(?:,\s*#\d+)*\)\s*$/, '').trim();
}

const packAnchorMaps = new Map<string, Map<string, string>>();

/** Maps raw Markdown heading anchors (including rule-number suffixes) to cleaned HTML heading ids. */
function packAnchorMap(relFile: string): Map<string, string> {
  const cached = packAnchorMaps.get(relFile);
  if (cached) return cached;
  const map = new Map<string, string>();
  const usedIds = new Set<string>();
  const raw = readCanonicalFile(`references/${relFile}`);
  let inCode = false;
  for (const line of raw.split(/\r?\n/)) {
    if (/^`{3,}/.test(line.trim())) {
      inCode = !inCode;
      continue;
    }
    if (inCode) continue;
    const m = /^#{2,3}\s+(.+?)\s*$/.exec(line.trim());
    if (!m) continue;
    const rawHeading = m[1]!.trim();
    const cleanHeading = stripHeadingRuleRefs(rawHeading);
    const base = slugifyHeading(cleanHeading) || 'section';
    let cleanId = base;
    if (usedIds.has(cleanId)) {
      let n = 2;
      while (usedIds.has(`${base}-${n}`)) n++;
      cleanId = `${base}-${n}`;
    }
    usedIds.add(cleanId);
    map.set(slugifyHeading(rawHeading), cleanId);
  }
  packAnchorMaps.set(relFile, map);
  return map;
}

function stripInlineFormatting(text: string): string {
  return text
    .replace(/``\s+``\s*([^`]+`[^`]*`[^`]*?)\s*``\s+``/g, '$1')
    .replace(/``([^`]+)``/g, '$1')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/\*([^*]+)\*/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .trim();
}

/**
 * Rewrites relative `references/...` links in canonical `SKILL.md` so standalone `/deslop.md` and
 * `Copy for your agent` point straight to canonical `https://reylo.dev/deslop/<slug>.md` URLs
 * for the 19 stack packs and GitHub URLs for the 6 core SQL guides.
 */
function rewriteSkillLinks(raw: string): string {
  return raw.replace(/\]\(references\/([^)#\s]+)(#[^)\s]+)?\)/g, (_match, rel: string, hash: string | undefined) => {
    const suffix = hash ?? '';
    const pack = PACK_BY_FILE.get(rel);
    if (pack) {
      return `](${siteUrl}/deslop/${pack.slug}.md${suffix})`;
    }
    return `](${DESLOP_REFS_BASE_URL}/${rel}${suffix})`;
  });
}

/**
 * Rewrites relative `../...` links inside a canonical stack pack `.md` file.
 * - For `mode === 'markdown'` (`/deslop/<slug>.md` and Copy button): sibling packs resolve to
 *   `https://reylo.dev/deslop/<other>.md`, and core guides resolve to canonical GitHub URLs.
 * - For `mode === 'html'` (rendered `/deslop/<slug>` page): sibling packs resolve to `/deslop/<other>`
 *   (checked by `darjeeling-check-links`), and core guides resolve to canonical GitHub URLs.
 */
function rewritePackLinks(raw: string, mode: 'markdown' | 'html'): string {
  return raw.replace(
    /\[([^\]]+)\]\(\.\.\/([^)#\s]+)(#[^)\s]+)?\)/g,
    (_match, label: string, rel: string, hash: string | undefined) => {
      const suffix = hash ?? '';
      const pack = PACK_BY_FILE.get(rel);
      const displayLabel = mode === 'html' ? label.replace(/^\.\.\//, '') : label;
      if (pack) {
        let htmlSuffix = suffix;
        if (mode === 'html' && suffix.startsWith('#')) {
          const mapped = packAnchorMap(pack.file).get(suffix.slice(1));
          if (mapped) htmlSuffix = `#${mapped}`;
        }
        const href = mode === 'html' ? `/deslop/${pack.slug}${htmlSuffix}` : `${siteUrl}/deslop/${pack.slug}.md${suffix}`;
        return `[${displayLabel}](${href})`;
      }
      return `[${displayLabel}](${DESLOP_REFS_BASE_URL}/${rel}${suffix})`;
    },
  );
}

/** Returns canonical `SKILL.md` with standalone absolute links for `/deslop.md` and `Copy for your agent`. */
export function loadSkillMarkdown(): string {
  return rewriteSkillLinks(readCanonicalFile('SKILL.md'));
}

/** Returns canonical stack pack Markdown with standalone absolute links for `/deslop/<slug>.md` and Copy button. */
export function loadPackMarkdown(slug: string): string | null {
  const pack = findDeslopPack(slug);
  if (!pack) return null;
  return rewritePackLinks(readCanonicalFile(`references/${pack.file}`), 'markdown');
}

export type LoadedDeslopIndex = {
  version: string;
  categories: DeslopCategory[];
  skillMarkdown: string;
};

/** Parses the 5 categories and 37 rules verbatim from canonical `site/.deslop/SKILL.md`. */
export function loadDeslopIndex(): LoadedDeslopIndex {
  const raw = readCanonicalFile('SKILL.md');

  // Verify every declared stack pack exists in staged `site/.deslop/references/`.
  const dir = resolveDeslopDir();
  for (const pack of DESLOP_PACKS) {
    const filePath = path.join(dir, 'references', pack.file);
    if (!existsSync(filePath)) {
      throw new Error(`Expected canonical stack pack ${pack.file} at ${filePath}`);
    }
  }

  const versionMatch = /^\s*version:\s*"([^"]+)"/m.exec(raw);
  const version = versionMatch?.[1] ?? '0.1.0';

  const rulesHeader = /^## Rules\b.*$/m.exec(raw);
  if (!rulesHeader || rulesHeader.index === undefined) {
    throw new Error('Could not locate "## Rules" section in canonical SKILL.md');
  }
  const rulesSection = raw.slice(rulesHeader.index + rulesHeader[0].length);
  const lines = rulesSection.split(/\r?\n/);

  const categories: DeslopCategory[] = [];
  let current: { title: string; rules: DeslopRule[] } | null = null;

  for (const line of lines) {
    if (/^##\s+/.test(line)) break;
    const catMatch = /^###\s+(.+?)\s*$/.exec(line);
    if (catMatch) {
      if (current) {
        categories.push(finalizeCategory(current.title, current.rules));
      }
      current = { title: catMatch[1]!, rules: [] };
      continue;
    }
    const ruleMatch = /^(\d+)\.\s+\*\*(.+?)\*\*\s+`\[(audit|design)\]`:\s+(.+)$/.exec(line);
    if (ruleMatch && current) {
      current.rules.push({
        number: Number(ruleMatch[1]),
        title: ruleMatch[2]!.trim(),
        tag: ruleMatch[3] as RuleTag,
        body: ruleMatch[4]!.trim(),
      });
    }
  }
  if (current) {
    categories.push(finalizeCategory(current.title, current.rules));
  }

  const totalRules = categories.reduce((sum, cat) => sum + cat.rules.length, 0);
  if (categories.length === 0 || totalRules === 0) {
    throw new Error(`Parsed ${categories.length} categories and ${totalRules} rules from canonical SKILL.md`);
  }

  return {
    version,
    categories,
    skillMarkdown: rewriteSkillLinks(raw),
  };
}

function finalizeCategory(title: string, rules: DeslopRule[]): DeslopCategory {
  const first = rules[0]?.number ?? 0;
  const last = rules[rules.length - 1]?.number ?? 0;
  const pad = (n: number) => String(n).padStart(2, '0');
  return {
    id: slugifyHeading(title),
    title,
    shortTitle: SHORT_CATEGORY_TITLES[title] ?? title,
    range: `${pad(first)}–${pad(last)}`,
    rules,
  };
}

/**
 * Parses a canonical stack pack Markdown document into structured blocks with Shiki-highlighted
 * code fences and clean internal/external links.
 */
export async function loadPackPage(slug: string): Promise<ParsedPackPage | null> {
  const pack = findDeslopPack(slug);
  if (!pack) return null;

  const raw = readCanonicalFile(`references/${pack.file}`);
  const htmlReady = rewritePackLinks(raw, 'html');
  const lines = htmlReady.split(/\r?\n/);

  let title = `${pack.label} stack pack`;
  let verified = '';
  let intro = '';
  let idx = 0;

  // Skip leading blank lines
  while (idx < lines.length && lines[idx]!.trim() === '') idx++;

  // H1 title
  const h1Match = /^#\s+(.+?)\s*$/.exec(lines[idx] ?? '');
  if (h1Match) {
    title = h1Match[1]!.trim();
    idx++;
  }

  while (idx < lines.length && lines[idx]!.trim() === '') idx++;

  // Optional `*Verified: ...*` subtitle line
  const verifiedMatch = /^\*(Verified:[^*]+)\*\s*$/.exec(lines[idx] ?? '');
  if (verifiedMatch) {
    verified = verifiedMatch[1]!.trim();
    idx++;
  }

  while (idx < lines.length && lines[idx]!.trim() === '') idx++;

  // Optional opening intro paragraph before the first H2
  const introLines: string[] = [];
  while (
    idx < lines.length &&
    lines[idx]!.trim() !== '' &&
    !/^(#{1,6}\s|```|- |\* |\d+\.\s|>|\|)/.test(lines[idx]!)
  ) {
    introLines.push(lines[idx]!.trim());
    idx++;
  }
  if (introLines.length > 0) {
    intro = introLines.join(' ');
  }

  const blocks: PackDocBlock[] = [];
  const toc: PackTocItem[] = [];
  const usedIds = new Set<string>();

  const uniqueId = (headingText: string): string => {
    const base = slugifyHeading(headingText) || 'section';
    if (!usedIds.has(base)) {
      usedIds.add(base);
      return base;
    }
    let n = 2;
    while (usedIds.has(`${base}-${n}`)) n++;
    const id = `${base}-${n}`;
    usedIds.add(id);
    return id;
  };

  while (idx < lines.length) {
    const line = lines[idx]!;
    const trimmed = line.trim();

    if (trimmed === '') {
      idx++;
      continue;
    }

    // Fenced code block
    const fenceMatch = /^```([a-zA-Z0-9_-]*)\s*$/.exec(trimmed);
    if (fenceMatch) {
      const lang = fenceMatch[1] || 'text';
      idx++;
      const codeLines: string[] = [];
      while (idx < lines.length && !/^```\s*$/.test(lines[idx]!.trim())) {
        codeLines.push(lines[idx]!);
        idx++;
      }
      if (idx < lines.length) idx++; // consume closing ```
      const rawCode = codeLines.join('\n');
      blocks.push({
        type: 'code',
        lang,
        raw: rawCode,
        lines: await highlightCodeBlock(rawCode, lang),
      });
      continue;
    }

    // H2 / H3 heading
    const headingMatch = /^(#{2,3})\s+(.+?)\s*$/.exec(trimmed);
    if (headingMatch) {
      const level = headingMatch[1]!.length as 2 | 3;
      const text = stripHeadingRuleRefs(headingMatch[2]!.trim());
      const id = uniqueId(text);
      blocks.push({ type: 'heading', level, id, text });
      toc.push({
        title: stripInlineFormatting(text),
        url: `#${id}`,
        depth: level,
      });
      idx++;
      continue;
    }

    // Blockquote
    if (trimmed.startsWith('> ')) {
      const quoteLines: string[] = [];
      while (idx < lines.length && lines[idx]!.trim().startsWith('>')) {
        quoteLines.push(lines[idx]!.trim().replace(/^>\s?/, ''));
        idx++;
      }
      blocks.push({ type: 'blockquote', text: quoteLines.join(' ') });
      continue;
    }

    // GFM Table
    if (trimmed.startsWith('|') && idx + 1 < lines.length && /^\|[\s:-]+\|/.test(lines[idx + 1]!.trim())) {
      const parseRow = (row: string) =>
        row
          .trim()
          .replace(/^\|/, '')
          .replace(/\|$/, '')
          .split('|')
          .map((cell) => cell.trim());
      const headers = parseRow(lines[idx]!);
      idx += 2; // skip header + separator
      const rows: string[][] = [];
      while (idx < lines.length && lines[idx]!.trim().startsWith('|')) {
        rows.push(parseRow(lines[idx]!));
        idx++;
      }
      blocks.push({ type: 'table', headers, rows });
      continue;
    }

    // Unordered or ordered list (with nested bullet items)
    const ulMatch = /^(\s*)[-*]\s+(.+)$/.exec(line);
    const olMatch = /^(\s*)\d+\.\s+(.+)$/.exec(line);
    if (ulMatch || olMatch) {
      const ordered = Boolean(olMatch);
      const baseIndent = (ulMatch ?? olMatch)![1]!.length;
      const items: PackListItem[] = [];
      const stack: { indent: number; list: PackListItem[] }[] = [{ indent: baseIndent, list: items }];

      while (idx < lines.length) {
        const cur = lines[idx]!;
        if (cur.trim() === '') break;
        const itemMatch = /^(\s*)(?:[-*]|\d+\.)\s+(.+)$/.exec(cur);
        if (itemMatch) {
          const indent = itemMatch[1]!.length;
          const text = itemMatch[2]!.trim();
          const newItem: PackListItem = { text };
          if (indent > stack[stack.length - 1]!.indent) {
            const parentList = stack[stack.length - 1]!.list;
            const prev = parentList[parentList.length - 1];
            if (prev) {
              prev.children ??= [];
              stack.push({ indent, list: prev.children });
            }
          } else {
            while (stack.length > 1 && indent < stack[stack.length - 1]!.indent) {
              stack.pop();
            }
          }
          stack[stack.length - 1]!.list.push(newItem);
          idx++;
        } else if (/^\s{2,}\S/.test(cur) && items.length > 0) {
          // Continuation line of the most recent list item
          const topList = stack[stack.length - 1]!.list;
          const lastItem = topList[topList.length - 1];
          if (lastItem) lastItem.text = `${lastItem.text} ${cur.trim()}`;
          idx++;
        } else {
          break;
        }
      }
      blocks.push({ type: 'list', ordered, items });
      continue;
    }

    // Paragraph
    const paraLines: string[] = [];
    while (
      idx < lines.length &&
      lines[idx]!.trim() !== '' &&
      !/^(#{1,6}\s|```|\s*[-*]\s|\s*\d+\.\s|>|\|)/.test(lines[idx]!)
    ) {
      paraLines.push(lines[idx]!.trim());
      idx++;
    }
    if (paraLines.length > 0) {
      blocks.push({ type: 'paragraph', text: paraLines.join(' ') });
    } else {
      idx++;
    }
  }

  return {
    pack,
    title,
    plainTitle: stripInlineFormatting(title),
    verified,
    intro,
    blocks,
    toc,
    rawMarkdown: rewritePackLinks(raw, 'markdown'),
    githubUrl: `${DESLOP_REFS_BASE_URL}/${pack.file}`,
    rawUrl: `/deslop/${pack.slug}.md`,
  };
}
