import { toAgentMarkdown } from 'darjeeling/remark-sections';
import { compactRustTypes, hashOf, INFERENCE_CARD, nativeText, readInferenceCaptures, readModules, type Dialect, type InferenceCaptures, type Modules } from './remark-mapper.ts';
import { stripRustHoverDirectives } from './rust-hovers.ts';
import { DIALECTS } from './dialects.ts';
import { readQueryModule } from '../../src/query-module.ts';
import { formatType, resultType } from '../../src/type-format.ts';
import { NO_PARAMS } from '../../src/query-module.ts';

// The page's Markdown (lib/markdown.ts: /index.md and /llms.txt) and each heading's copy button
// read a section from its source, where an inference card is its schema and statement blocks
// alone: the types the card shows come from lib/sql-modules.json and lib/inference-captures.json
// at build time (lib/remark-mapper.ts). Here each card's source becomes Markdown that carries them.

const CARD = new RegExp(`<${INFERENCE_CARD}(\\b[^>]*)?>([\\s\\S]*?)</${INFERENCE_CARD}>`, 'g');
const QUERY_CARD = /<QueryCard\b[^>]*>([\s\S]*?)<\/QueryCard>/g;
const COMPARE_CARD = /<CompareCard\b[^>]*>([\s\S]*?)<\/CompareCard>/g;
const COMPARE_QUERY = /<CompareCardQuery\b([^>]*)>([\s\S]*?)<\/CompareCardQuery>/g;
const COMPARE_PANE = /<CompareCardPane\b([^>]*)>([\s\S]*?)<\/CompareCardPane>/g;
const CARD_ROW = /<InferenceCardRow\b([^>]*)>([\s\S]*?)<\/InferenceCardRow>/g;
const FENCE = /^```sql([^\n]*)\n([\s\S]*?)\n```$/gm;
const metaOf = (meta: string, name: string) => new RegExp(`(?:^|\\s)${name}="([^"]*)"`).exec(meta)?.[1];
const ALL = DIALECTS.map((d) => d.toLowerCase() as Dialect);

/** A card's source as Markdown with its types, or the source as it is where a module is missing. */
function cardMarkdown(attrs: string, body: string, modules: Modules, captures: InferenceCaptures): string {
  const fixedLang = metaOf(attrs, 'language')?.toLowerCase();
  const schemas = new Map<string, string>();
  const statements = new Map<Dialect, { name: string; text: string }>();
  for (const [, meta = '', text = ''] of body.matchAll(FENCE)) {
    const dialect = metaOf(meta, 'dialect') ?? 'all';
    const dialects = dialect === 'all' ? ALL : (dialect.split(',').map((d) => d.trim()) as Dialect[]);
    if (/(?:^|\s)schema(?:\s|$)/.test(meta)) for (const d of dialects) schemas.set(d, text);
    else {
      const name = metaOf(meta, 'file');
      // A statement shared with SQL Server is written there with `@name` (lib/remark-mapper.ts).
      if (name) for (const d of dialects) statements.set(d, { name, text: d === 'sqlserver' && dialects.length > 1 ? nativeText(text) : text });
    }
  }
  const name = (d: Dialect) => DIALECTS.find((n) => n.toLowerCase() === d)!;
  const label = (dialects: Dialect[]) => dialects.map(name).join(', ').replace(/, ([^,]+)$/, ' and $1');
  // Each dialect's schema, then its query with its types; dialects that read the same share one.
  const shown = ALL.filter((d) => statements.has(d));
  const parts: { dialects: Dialect[]; text: string }[] = [];
  for (const dialect of shown) {
    const statement = statements.get(dialect)!;
    const schema = schemas.get(dialect);
    const hash = hashOf(schema === undefined ? statement.text : `${schema}\n\0\n${statement.text}`);
    let typedBlock: string;
    if (fixedLang === 'rust') {
      const rust = captures[dialect]?.[statement.name]?.[hash]?.rust;
      if (rust === undefined) return body;
      if ('error' in rust) {
        typedBlock = `\`\`\`text\n${rust.error}\n\`\`\``;
      } else {
        const sections = [
          ...(/^pub struct Query;$/.test(rust.params.trim()) ? [] : [`// Params\n${compactRustTypes(rust.params)}`]),
          `// Returns\n${compactRustTypes(rust.returns)}`,
        ].join('\n\n');
        typedBlock = `\`\`\`rust\n${sections}\n\`\`\``;
      }
    } else {
      const module = modules[dialect]?.[statement.name]?.[hash];
      if (module === undefined) return body;
      const read = readQueryModule(module);
      if (read === undefined) throw new Error(`a module lib/inference-card-markdown.ts cannot read:\n${module}`);
      const { params, row, cardinality } = read;
      const types = [
        `// Params\n${params && params !== NO_PARAMS ? formatType(params, 64) : 'void'}`,
        `// Returns\n${formatType(resultType(row, cardinality), 64)}`,
      ].join('\n');
      typedBlock = `\`\`\`ts\n${types}\n\`\`\``;
    }
    const text = `\`\`\`sql\n${statement.text}\n\`\`\`\n\n${typedBlock}`;
    const same = parts.find((p) => p.text === text);
    if (same) same.dialects.push(dialect);
    else parts.push({ dialects: [dialect], text });
  }
  const withSchema = shown.filter((d) => schemas.has(d));
  const oneSchema = new Set(withSchema.map((d) => schemas.get(d))).size === 1;
  const schemaText = withSchema.map((d) => `\`\`\`sql\n-- Schema${oneSchema && withSchema.length === shown.length ? '' : ` (${name(d)})`}\n${schemas.get(d)}\n\`\`\``).slice(0, oneSchema ? 1 : undefined);
  const omitDialectHeading = (parts.length === 1 && parts[0]!.dialects.length === ALL.length) || (fixedLang !== undefined && shown.length === 1);
  const typed = parts.map((p) => (omitDialectHeading ? p.text : `${label(p.dialects)}:\n\n${p.text}`));
  return [...schemaText, ...typed].join('\n\n');
}

/** A static `<QueryCard>` as clean Markdown: each row's label (with badge) above its code fence. */
function queryCardMarkdown(body: string): string {
  const rows: string[] = [];
  for (const [, attrs = '', inner = ''] of body.matchAll(CARD_ROW)) {
    const label = metaOf(attrs, 'label');
    const badge = metaOf(attrs, 'badge');
    const content = inner.trim();
    if (!content) continue;
    if (label && badge) rows.push(`${label} (\`${badge}\`):\n\n${content}`);
    else if (label && label !== 'Query') rows.push(`${label}:\n\n${content}`);
    else rows.push(content);
  }
  return rows.length ? rows.join('\n\n') : body.trim();
}

/** A side-by-side `<CompareCard>` as clean Markdown: each SQL band, then each pane's title and fence. */
function compareCardMarkdown(body: string): string {
  const parts: string[] = [];
  for (const [, attrs = '', inner = ''] of body.matchAll(COMPARE_QUERY)) {
    const label = metaOf(attrs, 'label');
    const content = inner.trim();
    if (!content) continue;
    parts.push(label && label !== 'Query' ? `${label}:\n\n${content}` : content);
  }
  for (const [, attrs = '', inner = ''] of body.matchAll(COMPARE_PANE)) {
    const title = metaOf(attrs, 'title');
    const content = inner.trim();
    if (!content) continue;
    parts.push(title ? `${title}:\n\n${content}` : content);
  }
  return parts.length ? parts.join('\n\n') : body.trim();
}

/** The source with each inference card, query card, and compare card written out as Markdown with its types. */
export function expandInferenceCards(source: string, modules: Modules = readModules(), captures: InferenceCaptures = readInferenceCaptures()): string {
  return stripRustHoverDirectives(
    source
      .replace(CARD, (_, attrs = '', body: string) => cardMarkdown(attrs, body, modules, captures))
      .replace(QUERY_CARD, (_, body: string) => queryCardMarkdown(body))
      .replace(COMPARE_CARD, (_, body: string) => compareCardMarkdown(body)),
  );
}

type Element = { properties?: Record<string, unknown>; children?: Element[] };

/**
 * After Darjeeling's rehypeSections has put each heading's section Markdown on it (`data-section`),
 * each card's text there is replaced by the card with its types, as the page's Markdown has it.
 */
export function rehypeInferenceCardSections() {
  return (tree: Element, file: { value?: unknown }) => {
    const source = String(file.value ?? '');
    const hasCards = source.includes(`<${INFERENCE_CARD}`) || source.includes('<QueryCard') || source.includes('<CompareCard');
    const hasRustHovers = source.includes('@type');
    if (!hasCards && !hasRustHovers) return;
    const modules = hasCards ? readModules() : {};
    const captures = hasCards ? readInferenceCaptures() : {};
    const matches = hasCards ? [...source.matchAll(CARD), ...source.matchAll(QUERY_CARD), ...source.matchAll(COMPARE_CARD)] : [];
    const swaps = matches.map(([card]) => [toAgentMarkdown(card).trim(), toAgentMarkdown(expandInferenceCards(card, modules, captures)).trim()] as const);
    const visit = (node: Element) => {
      const section = node.properties?.['data-section'];
      if (typeof section === 'string') {
        const replaced = swaps.reduce((text, [raw, typed]) => text.replace(raw, typed), section);
        node.properties!['data-section'] = stripRustHoverDirectives(replaced);
      }
      node.children?.forEach(visit);
    };
    visit(tree);
  };
}
