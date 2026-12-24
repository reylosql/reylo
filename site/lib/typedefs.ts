// The cards of the type format's page (content/docs/typedefs.mdx).
//
// A `<TypeDef>` card is one kind: its examples, written by hand as one jsonc block of types, each
// under a comment of its own, which the build holds to the format's JSON Schema; the values the kind
// holds (`holds`); and each database's types of the kind (`types`). lib/remark-typedefs.ts renders
// it as rows: Types, Holds and Databases.
import type { MdNode } from './remark-mapper.ts';

export const TYPEDEF = 'TypeDef';

/** The databases a card lists types for, in the order the docs name them. */
export const DATABASES = ['postgres', 'mysql', 'sqlite', 'clickhouse', 'sqlserver'] as const;
export type Database = (typeof DATABASES)[number];
export const DATABASE_NAMES: Record<Database, string> = { postgres: 'Postgres', mysql: 'MySQL', sqlite: 'SQLite', clickhouse: 'ClickHouse', sqlserver: 'SQL Server' };

export type TypeCard = {
  node: MdNode;
  line: number;
  /** The jsonc block of example types, as written. */
  examples: MdNode;
  /** Values the kind holds. */
  holds: string[];
  /** Each database's types of this kind: a type's name, or a phrase ("a composite type"). */
  types: Partial<Record<Database, string[]>>;
};

const attr = (node: MdNode, name: string) => node.attributes?.find((a) => a.type === 'mdxJsxAttribute' && a.name === name)?.value;

/** An attribute written as an expression of JSON (`holds={["true"]}`), or as a string. */
function json<T>(node: MdNode, name: string, empty: T, tag: string): T {
  const value = attr(node, name);
  if (value === undefined || value === null) return empty;
  const source = typeof value === 'string' ? value : String((value as { value?: unknown }).value);
  try {
    return JSON.parse(source) as T;
  } catch {
    throw new Error(`line ${node.position?.start.line ?? '?'}: <${tag} ${name}={…}> is no JSON: ${source}`);
  }
}

function each(tree: MdNode, name: string): MdNode[] {
  const out: MdNode[] = [];
  const walk = (node: MdNode) => {
    for (const child of node.children ?? []) {
      if (child.type === 'mdxJsxFlowElement' && child.name === name) out.push(child);
      else walk(child);
    }
  };
  walk(tree);
  return out;
}

/** Every `<TypeDef>` card of a page's tree. */
export function typeCards(tree: MdNode): TypeCard[] {
  return each(tree, TYPEDEF).map((node) => {
    const line = node.position?.start.line ?? 0;
    const blocks = (node.children ?? []).filter((c) => c.type === 'code');
    if (blocks.length !== 1 || blocks[0]!.lang !== 'jsonc') throw new Error(`line ${line}: a <${TYPEDEF}> card holds one jsonc block, its example types`);
    const types = json<Partial<Record<string, string[]>>>(node, 'types', {}, TYPEDEF);
    const unknown = Object.keys(types).find((d) => !(DATABASES as readonly string[]).includes(d));
    if (unknown) throw new Error(`line ${line}: <${TYPEDEF} types={…}> names ${unknown}; name ${DATABASES.join(', ')}`);
    return { node, line, examples: blocks[0]!, holds: json(node, 'holds', [], TYPEDEF), types: types as TypeCard['types'] };
  });
}

/** The JSON values a jsonc block holds, in order: each top-level value, its comments dropped. */
export function values(text: string): unknown[] {
  // Line comments, outside strings.
  let plain = '';
  for (let i = 0, quoted = false; i < text.length; i++) {
    const c = text[i]!;
    if (quoted) {
      plain += c;
      if (c === '\\') plain += text[++i] ?? '';
      else if (c === '"') quoted = false;
    } else if (c === '"') {
      quoted = true;
      plain += c;
    } else if (c === '/' && text[i + 1] === '/') {
      while (i < text.length && text[i] !== '\n') i++;
      plain += '\n';
    } else plain += c;
  }
  // Each value from its opening bracket to the one that closes it.
  const out: unknown[] = [];
  let i = 0;
  while (i < plain.length) {
    while (i < plain.length && /\s/.test(plain[i]!)) i++;
    if (i >= plain.length) break;
    let depth = 0;
    let quoted = false;
    const start = i;
    for (; i < plain.length; i++) {
      const c = plain[i]!;
      if (quoted) {
        if (c === '\\') i++;
        else if (c === '"') quoted = false;
      } else if (c === '"') quoted = true;
      else if (c === '{' || c === '[') depth++;
      else if ((c === '}' || c === ']') && --depth === 0) {
        i++;
        break;
      }
    }
    out.push(JSON.parse(plain.slice(start, i)));
  }
  return out;
}
