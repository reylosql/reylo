import { readFileSync } from 'node:fs';
import path from 'node:path';
import { createHighlighter } from 'shiki';
import type { Plugin } from 'vite';
import { pageFiles } from './page-files.ts';
import { declarations } from './table-hovers.ts';
import { type Block, collect, collectFiles, DIALECT_NAME, type Dialect, type MdNode, INFERENCE_CARD, isStatement, moduleTypes, type Modules, parsePage, readInferenceCaptures, readModules, SCHEMA_FILE } from './remark-mapper.ts';
import { formatType, resultType } from '../../src/type-format.ts';

/*
 * What the homepage and language landing pages show (components/home-landing.tsx,
 * typescript-landing.tsx, rust-landing.tsx), read from the docs and the types captured for them
 * (lib/sql-modules.json, lib/inference-captures.json), never typed by hand: the Inference section's
 * cards (content/sections/03-inference.mdx), each h2's first by its id and a later one by its id
 * and place, each with its statement and types in every dialect it has; the main page's schema in
 * each dialect; and the intro's `get_author.sql` with the type its import and Rust macro give.
 * Highlighted here, once, as lines of [text, colour] tokens, so the page ships highlighted text and
 * no highlighter. `virtual:home-examples` is all of them.
 */

/** A line of code: its tokens, each its text and its colour by day and by night, as the docs' code has them (Shiki's github-light and github-dark), and for a table's name, the table, whose declaration a hover shows. */
export type Line = [text: string, light: string, dark: string, table?: string][];
/** A statement's types in Rust, as the docs' inference cards show them (lib/inference-captures.json): `params` is undefined for none; `error` says why Rust can't run it, on a database sqlx has no driver for. */
export type HomeRust = { params?: Line[]; returns: Line[] } | { error: string };
/** A statement's parameters and result, as the docs' inference cards show them: `params` is undefined for none, `returns` is `void` for no rows; `rust` is the same in Rust. `tables` holds the declaration of each table it names. */
export type HomeVariant = { file: string; sql: Line[]; tables: Record<string, Line[]>; params?: Line[]; returns: Line[]; rust?: HomeRust };
export type HomeExample = { id: string; title: string; lede: string; variants: Partial<Record<Dialect, HomeVariant>> };
type HeroCode = { sql: Line[]; ts: Line[]; rs: Line[] };
export type HomeData = {
  examples: HomeExample[];
  /** The homepage's JSON section: each statement of `JSON_STATEMENTS` on Postgres, its types broken for a narrower column. */
  json: ({ name: string; shows: 'params' | 'returns' } & HomeVariant)[];
  /**
   * The intro's get_author.sql, its main.ts and the type of `author`; and its main.rs, and the members the editor offers after `author.` on its last line, `at` characters in.
   */
  intro: { sql: Line[]; tables: Record<string, Line[]>; ts: Line[]; type: Line[]; rs: Line[]; completion: { items: [name: string, type: string][]; at: number } };
  /**
   * The hero's code: the intro's get_author.sql; its main.ts, which imports it and calls it; and the same statement in `reylo::query!`, which rust/demo-docs
   * compiles. `narrow` breaks each at one more place, so that a phone shows it at a size to read.
   * `type` and `rsType` are the type of `author` in each language.
   */
  hero: { wide: HeroCode; narrow: HeroCode; type: Line[]; rsType: Line[] };
  /** The intro's statement with `u.email` added to its select list, and the type then, `email` beside `name`: the first line as it was and as it is, then the type whole. */
  edit: { before: Line; after: Line; rest: Line[]; type: Line[]; added: number };
  /** The editor section's misspelled statement (content/sections/01-setup.mdx), and the error the content mapper gives it (lib/sql-errors.json). */
  error: { file: string; sql: Line[]; line: number; start: number; end: number; message: string; source: string };
  /** One main.ts per driver, from the Adapters page's driver tabs (content/sections/02a-adapters.mdx). */
  drivers: { name: string; dialect: Dialect; ts: Line[] }[];
};

const VIRTUAL = 'virtual:home-examples';
const SECTION = 'content/sections/03-inference.mdx';
const INTRO = 'content/docs/index.mdx';
const SETUP = 'content/sections/01-setup.mdx';
const ADAPTERS = 'content/sections/02a-adapters.mdx';
/** The drivers /typescript shows, by tab and dialect, in the order of the docs' feature card that names them. */
const DRIVERS: [name: string, dialect: Dialect][] = [
  ['pg', 'postgres'],
  ['postgres.js', 'postgres'],
  ['Bun.sql', 'postgres'],
  ['Neon', 'postgres'],
  ['mysql2', 'mysql'],
  ['PlanetScale', 'mysql'],
  ['better-sqlite3', 'sqlite'],
  ['node:sqlite', 'sqlite'],
  ['libSQL', 'sqlite'],
  ['Cloudflare D1', 'sqlite'],
  ['Drizzle', 'postgres'],
  ['Knex', 'postgres'],
];
/** The homepage's JSON section: each tab, the docs' statement it shows, and which half of its types is the point. */
const JSON_STATEMENTS: { name: string; page: string; file: string; shows: 'params' | 'returns' }[] = [
  { name: 'Building objects', page: SECTION, file: 'inferred_user_posts.sql', shows: 'returns' },
  { name: 'Subqueries', page: SECTION, file: 'users_with_posts_json.sql', shows: 'returns' },
  { name: 'Reading properties', page: SECTION, file: 'inferred_order_details.sql', shows: 'returns' },
  { name: 'JSON Schema', page: SECTION, file: 'inferred_event_payloads.sql', shows: 'returns' },
  { name: 'Bulk inserts', page: 'content/sections/02b-parameters.mdx', file: 'create_users.sql', shows: 'params' },
];
/** How many characters of a type fit on a line before it breaks: the docs' cards' width (lib/remark-mapper.ts), and the JSON section's. */
const WIDTH = 64;
const JSON_WIDTH = 40;
/** The lines a type may take there before the card, as tall as its tallest example, leaves the others mostly empty. */
const JSON_LINES = 9;
const THEMES = { light: 'github-light', dark: 'github-dark' };

type Token = { content: string; htmlStyle?: Record<string, string> };

/** A heading's or a paragraph's text, inline code in backticks; a heading's `[#id]` comes off. */
function textOf(node: MdNode): string {
  if (node.type === 'text') return String(node.value ?? '');
  if (node.type === 'inlineCode') return `\`${String(node.value ?? '')}\``;
  return (node.children ?? []).map(textOf).join('');
}

const slug = (s: string) => s.toLowerCase().replace(/`/g, '').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');

/** A paragraph's first sentence, without the colon that hands off to its example. */
const firstSentence = (text: string) => (/^(.*?[.:])(\s|$)/.exec(text)?.[1] ?? text).replace(/:$/, '.');

/** Rust types too tall for the JSON section's card with each `struct` and `enum` on one line where it fits, as `formatType` sets a TypeScript type, and those under the first together. */
function compactRust(types: string): string {
  if (types.split('\n').length <= JSON_LINES) return types;
  const [first, ...rest] = types.split('\n\n').map((block) => {
    const line = block.replace(/\{\n\s+/, '{ ').replace(/,\n\s+/g, ', ').replace(/,\n\}/, ' }');
    return line.length <= WIDTH && !line.includes('\n') ? line : block;
  });
  return rest.length ? `${first}\n\n${rest.join('\n')}` : first!;
}

/** Where a statement names one of the tables, as [start, end, table]: an identifier outside strings and comments, not after a dot, nor an alias after `as`. */
function tableNames(sql: string, tables: Map<string, string>): [number, number, string][] {
  const out: [number, number, string][] = [];
  for (let i = 0; i < sql.length; i++) {
    const c = sql[i];
    if (c === "'") i = sql.indexOf("'", i + 1) < 0 ? sql.length : sql.indexOf("'", i + 1);
    else if (c === '-' && sql[i + 1] === '-') i = sql.indexOf('\n', i) < 0 ? sql.length : sql.indexOf('\n', i);
    else if (/[A-Za-z_]/.test(c)) {
      let end = i;
      while (end < sql.length && /\w/.test(sql[end])) end++;
      const word = sql.slice(i, end).toLowerCase();
      if (tables.has(word) && !/(\.|\bas\s)\s*$/i.test(sql.slice(0, i)) && sql[i - 1] !== ':') out.push([i, end, word]);
      i = end - 1;
    }
  }
  return out;
}

/** Highlighted lines with each table's name a token of its own, marked with the table. */
function markTables(code: string, highlighted: Line[], tables: Map<string, string>): Line[] {
  const spans = tableNames(code, tables);
  if (!spans.length) return highlighted;
  let offset = 0;
  return highlighted.map((line) => {
    const out: Line = [];
    for (const [text, light, dark] of line) {
      const start = offset;
      offset += text.length;
      let at = start;
      for (const [s, e, table] of spans) {
        if (e <= at || s >= offset) continue;
        if (s > at) out.push([text.slice(at - start, s - start), light, dark]);
        out.push([text.slice(Math.max(s, at) - start, Math.min(e, offset) - start), light, dark, table]);
        at = Math.min(e, offset);
      }
      if (at < offset) out.push([text.slice(at - start), light, dark]);
    }
    offset += 1;
    return out;
  });
}

export async function buildHomeData(site = process.cwd(), modules: Modules = readModules(site)): Promise<HomeData> {
  const highlighter = await createHighlighter({ themes: Object.values(THEMES), langs: ['sql', 'ts', 'rust'] });
  const captures = readInferenceCaptures(site);
  const lines = (code: string, lang: 'sql' | 'ts' | 'rust'): Line[] =>
    (highlighter.codeToTokens(code.replace(/\n$/, ''), { lang, themes: THEMES, defaultColor: false }).tokens as Token[][]).map((line) =>
      line.map((t): Line[number] => [t.content, t.htmlStyle?.['--shiki-light'] ?? '#24292e', t.htmlStyle?.['--shiki-dark'] ?? '#e1e4e8']),
    );

  // The Inference section's cards, by the h2 each sits under, and the paragraph before it.
  const tree = parsePage(path.join(site, SECTION));
  const cards: { card: MdNode; title: string; id: string; lede: string }[] = [];
  let title = '';
  let id = '';
  let lede = '';
  const walk = (node: MdNode) => {
    for (const child of node.children ?? []) {
      if (child.type === 'heading' && (child as MdNode & { depth?: number }).depth === 2) {
        const text = textOf(child);
        title = text.replace(/\s*\[#[\w-]+\]\s*$/, '');
        id = /\[#([\w-]+)\]\s*$/.exec(text)?.[1] ?? slug(title);
        lede = '';
      } else if (child.type === 'paragraph' && node.type === 'root') {
        lede = firstSentence(textOf(child));
      } else if (child.type === 'mdxJsxFlowElement' && child.name === INFERENCE_CARD) {
        // A section's first card is its id; a later one, its id and its place, as `subqueries:2`.
        const n = cards.filter((c) => c.id === id || c.id.startsWith(`${id}:`)).length;
        cards.push({ card: child, title, id: n ? `${id}:${n + 1}` : id, lede });
      } else walk(child);
    }
  };
  walk(tree);
  const blocks = collect(tree);

  // The schema every card without its own is analyzed against: the main page's, per dialect.
  const page = collectFiles(pageFiles(site), site);
  const pageTables: Partial<Record<Dialect, Map<string, string>>> = {};
  for (const dialect of Object.keys(DIALECT_NAME) as Dialect[]) {
    const parts = page.filter((b) => b.name === SCHEMA_FILE && b.dialect === dialect).map((b) => b.node.value.replace(/\n$/, ''));
    if (parts.length) pageTables[dialect] = declarations(parts.join('\n\n'));
  }
  /** A statement highlighted, its tables marked, and the declarations of those it names. */
  const statement = (sql: string, tables: Map<string, string>) => {
    const marked = markTables(sql.replace(/\n$/, ''), lines(sql, 'sql'), tables);
    const named = new Set(marked.flat().flatMap((t) => (t[3] ? [t[3]] : [])));
    return { sql: marked, tables: Object.fromEntries([...named].map((t) => [t, lines(tables.get(t)!, 'sql')])) };
  };

  /** A docs statement with the types captured for it, broken at `width` characters; undefined where none was. */
  const variant = (block: Block, width = WIDTH, rustOf = (types: string) => types): HomeVariant | undefined => {
    const { dialect } = block;
    const module = modules[dialect]?.[block.name!]?.[block.hash];
    if (module === undefined) return undefined;
    const { params, row, cardinality } = moduleTypes(module);
    const tables = block.schema !== undefined ? declarations(block.schema) : (pageTables[dialect] ?? new Map<string, string>());
    // The Rust types the docs' card shows (lib/remark-mapper.ts): a unit `Query` says nothing worth a row.
    const captured = captures[dialect]?.[block.name!]?.[block.hash]?.rust;
    const rust: HomeRust | undefined =
      captured === undefined
        ? undefined
        : 'error' in captured
          ? { error: captured.error }
          : { ...(/^pub struct Query;$/.test(captured.params.trim()) ? {} : { params: lines(rustOf(captured.params), 'rust') }), returns: lines(rustOf(captured.returns), 'rust') };
    return {
      file: block.name!.replace(/^inferred_/, ''),
      ...statement(block.node.value, tables),
      ...(params && { params: lines(formatType(params, width), 'ts') }),
      returns: lines(formatType(resultType(row, cardinality), width), 'ts'),
      ...(rust && { rust }),
    };
  };

  const examples: HomeExample[] = [];
  for (const { card, title, id, lede } of cards) {
    const statements = blocks.filter((b) => b.parent === card && isStatement(b));
    const variants: HomeExample['variants'] = {};
    for (const dialect of Object.keys(DIALECT_NAME) as Dialect[]) {
      const block = statements.find((b) => b.dialect === dialect);
      const shown = block && variant(block);
      if (shown) variants[dialect] = shown;
    }
    if (Object.keys(variants).length) examples.push({ id, title, lede, variants });
  }

  // The JSON section's statements, each the last of its name on its page.
  const json = JSON_STATEMENTS.map(({ name, page, file, shows }) => {
    const block = collect(parsePage(path.join(site, page))).findLast((b) => b.name === file && b.dialect === 'postgres' && isStatement(b));
    const shown = block && variant(block, JSON_WIDTH, compactRust);
    if (!shown?.[shows] || !shown.rust || 'error' in shown.rust || !shown.rust[shows]) throw new Error(`lib/home-examples.ts: no captured ${shows} for ${file} in ${page}, in TypeScript and Rust; update the homepage's JSON section.`);
    return { name, shows, ...shown };
  });

  // The intro's statement, and the type of what its import's `.run()` resolves to.
  const intro = collect(parsePage(path.join(site, INTRO))).find((b) => b.name === 'get_author.sql' && b.dialect === 'postgres');
  const introModule = intro && modules.postgres?.['get_author.sql']?.[intro.hash];
  if (!intro || introModule === undefined) throw new Error(`lib/home-examples.ts: no captured module for get_author.sql in ${INTRO}; run \`nub run capture\` in site/.`);
  const { row, cardinality } = moduleTypes(introModule);
  // The intro's main.ts, without its Twoslash directives and the completion it opens.
  const main = collect(parsePage(path.join(site, INTRO))).find((b) => b.name === 'main.ts')?.node.value;
  if (main === undefined) throw new Error(`lib/home-examples.ts: no main.ts block in ${INTRO}.`);
  const ts = main.split('\n').filter((l) => !l.startsWith('// @')).join('\n').replace(/\n+author\?\.[\s\S]*$/, '');
  // The intro's main.rs, its chained call on a line of its own so it fits the hero's window, and the
  // members its completion list offers (`completion="name: type, …"` on the block).
  const rsBlock = collect(parsePage(path.join(site, INTRO))).find((b) => b.name === 'main.rs');
  const rs = (rsBlock?.node.value ?? '').replace(/\n$/, '').replace(/^(let \w+ = [^\n]*?)(\.run\()/m, '$1\n    $2');
  const completionAttr = /(?:^|\s)completion="([^"]*)"/.exec(rsBlock?.node.meta ?? '')?.[1] ?? '';
  const completion = {
    items: !completionAttr ? [] : completionAttr.split(/,\s*(?![^<]*>)/).map((item): [string, string] => [item.slice(0, item.indexOf(':')).trim(), item.slice(item.indexOf(':') + 1).trim()]),
    at: rs.split('\n').at(-1)!.length,
  };
  if (!completion.items.length) throw new Error(`lib/home-examples.ts: ${INTRO}'s main.rs block names no completion members; the hero's Rust type is read from them.`);
  // `author`'s type in Rust, its Row's fields the completion's members.
  const heroRsType = ['let author: Option<Row>', 'struct Row {', ...completion.items.map(([name, type]) => `    ${name}: ${type},`), '}'].join('\n');

  // The hero's code. main.ts's lines are the ones that name the client or the imported query, so a
  // change to how the docs call it reaches the hero with no edit here.
  const heroSql = intro.node.value.replace(/^(?:--[^\n]*\n)+/, '').replace(/\n$/, '');
  const calls = ts.split('\n').filter((l) => /\b(?:sql|getAuthor)\b/.test(l));
  if (calls.length !== 3) throw new Error(`lib/home-examples.ts: ${INTRO}'s main.ts names \`sql\` or getAuthor on ${calls.length} lines, not on their two imports and a call; update the homepage's hero.`);
  const heroTs = `${calls.slice(0, 2).join('\n')}\n\n${calls[2]}`;
  const breakAt = (code: string, at: RegExp, to: string) => {
    const broken = code.replace(at, to);
    if (broken === code) throw new Error(`lib/home-examples.ts: the hero's code has nothing to break at ${at} for a phone; update the homepage's hero.`);
    return broken;
  };
  const heroCode = (sql: string, tsCode: string): HeroCode => ({
    sql: statement(sql, pageTables.postgres ?? new Map<string, string>()).sql,
    ts: lines(tsCode, 'ts'),
    rs: lines(`let author = reylo::query!("\n${sql.replace(/^/gm, '    ')}\n", id = 1).run(&pool).await?;`, 'rust'),
  });
  const hero = {
    wide: heroCode(heroSql, heroTs),
    narrow: heroCode(breakAt(heroSql, /^(select u\.id, u\.name,) /, '$1\n  '), breakAt(heroTs, /^(const author =) /m, '$1\n  ')),
    type: lines(`const author: ${formatType(resultType(row, cardinality), 44)}`, 'ts'),
    rsType: lines(heroRsType, 'rust'),
  };

  // The edit an agent makes: `u.email` added to the select list, and the type it then gives,
  // from the schema's note on the column (`email text unique -- email: string | null`).
  const introSql = intro.node.value.replace(/^(?:--[^\n]*\n)+/, '').replace(/\n$/, '');
  const [first, ...rest] = introSql.split('\n');
  const edited = first.replace('u.name,', 'u.name, u.email,');
  if (edited === first) throw new Error(`lib/home-examples.ts: the intro's get_author.sql no longer selects u.name; update the homepage's edit.`);
  const typeText = `const author: ${formatType(resultType(row, cardinality), 44)}`;
  const typeLines = typeText.split('\n');
  const nameAt = typeLines.findIndex((l) => /^\s+name: string;$/.test(l));
  if (nameAt < 0) throw new Error(`lib/home-examples.ts: the intro's type has no \`name: string\`; update the homepage's edit.`);
  typeLines.splice(nameAt + 1, 0, typeLines[nameAt].replace('name: string', 'email: string | null'));
  const edit = {
    before: lines(first, 'sql')[0]!,
    after: lines(edited, 'sql')[0]!,
    rest: lines(rest.join('\n'), 'sql'),
    type: lines(typeLines.join('\n'), 'ts'),
    added: nameAt + 1,
  };

  // The editor section's misspelled statement, and its captured error.
  const errorBlock = collect(parsePage(path.join(site, SETUP))).find((b) => b.name === 'get_user.sql' && b.dialect === 'postgres' && /\berrors\b/.test(b.node.meta ?? ''));
  const errors = JSON.parse(readFileSync(path.join(site, 'lib/sql-errors.json'), 'utf8')) as Record<string, Record<string, Record<string, { start: { line: number; column: number }; end: { line: number; column: number }; message: string; source: string }[]>>>;
  const captured = errorBlock && errors.postgres?.['get_user.sql']?.[errorBlock.hash]?.[0];
  if (!errorBlock || !captured) throw new Error(`lib/home-examples.ts: no captured error for get_user.sql in ${SETUP}; run \`nub run capture\` in site/.`);
  const error = { file: 'get_user.sql', sql: lines(errorBlock.node.value, 'sql'), line: captured.start.line - 1, start: captured.start.column, end: captured.end.column, message: captured.message, source: captured.source };

  // Each driver's main.ts, without Twoslash's lines.
  const usage = collect(parsePage(path.join(site, ADAPTERS)));
  const drivers = DRIVERS.map(([name, dialect]) => {
    const block = usage.find((b) => b.name === name && b.dialect === dialect);
    if (!block) throw new Error(`lib/home-examples.ts: no ${name} tab for ${dialect} in ${ADAPTERS}.`);
    const code = block.node.value.split('\n').filter((l) => !/^\/\/ (@|---cut---)|^\/\/\/ <reference/.test(l)).join('\n');
    return { name, dialect, ts: lines(code, 'ts') };
  });

  const data: HomeData = {
    examples,
    json,
    hero,
    edit,
    error,
    drivers,
    // The hero shows the statement without the docs' leading comment, which points at the hovers.
    intro: {
      ...statement(intro.node.value.replace(/^(?:--[^\n]*\n)+/, ''), pageTables.postgres ?? new Map()),
      ts: lines(ts, 'ts'),
      type: lines(`const author: ${formatType(resultType(row, cardinality), 44)}`, 'ts'),
      rs: lines(rs, 'rust'),
      completion,
    },
  };
  highlighter.dispose();
  return data;
}

/** The Vite plugin behind `virtual:home-examples`. */
export function homeExamples(): Plugin {
  return {
    name: 'reylo-home-examples',
    resolveId: (id) => (id === VIRTUAL ? `\0${VIRTUAL}` : undefined),
    async load(id) {
      if (id !== `\0${VIRTUAL}`) return;
      const site = process.cwd();
      for (const file of [...new Set([SECTION, INTRO, SETUP, ADAPTERS, ...JSON_STATEMENTS.map((s) => s.page)]), 'lib/sql-modules.json', 'lib/sql-errors.json', 'lib/inference-captures.json']) this.addWatchFile(path.join(site, file));
      return `export default ${JSON.stringify(await buildHomeData(site))};`;
    },
  };
}
