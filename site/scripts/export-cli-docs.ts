// `nub run export-cli-docs` in site/: builds the docs site (`vite build`, unless `--no-build` is
// passed right after `nub run build`) and snapshots every published prerendered Markdown page from
// `site/build/client/` alongside `skills/` into `engine/cli/docs/`, where `engine/cli/build.rs`
// compresses and embeds them for `reylo agent docs` and `reylo agent skill`.
//
//   nub run export-cli-docs                 build site and write engine/cli/docs/
//   nub run export-cli-docs --check         build site and exit 1 if engine/cli/docs/ differs
//   nub run export-cli-docs --check --no-build  compare against an already-fresh site/build/client/
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { pageGroups } from '../lib/layout.shared.tsx';

type ManifestPage = { slug: string; title: string; file: string };
type ManifestGroup = { label: string; pages: ManifestPage[] };
type ManifestSkillRef = { path: string; file: string };
type ManifestSkill = { name: string; file: string; references: ManifestSkillRef[] };
type Manifest = { version: string; groups: ManifestGroup[]; skills: ManifestSkill[] };

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const siteDir = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(siteDir, '..');
const buildClientDir = path.join(siteDir, 'build', 'client');
const outDir = path.join(repoRoot, 'engine', 'cli', 'docs');
const skillsDir = path.join(repoRoot, 'skills');

const rawArgs = process.argv.slice(2).filter((arg) => arg !== '--');
const checkOnly = rawArgs.includes('--check');
const noBuild = rawArgs.includes('--no-build');
const unknown = rawArgs.filter((arg) => arg !== '--check' && arg !== '--no-build');
if (unknown.length) {
  console.error(`export-cli-docs: unexpected argument ${unknown.join(', ')}\nUsage: nub run export-cli-docs [--check] [--no-build]`);
  process.exit(2);
}

/** Deterministic code-unit comparison so ordering never depends on OS locale. */
const byCodeUnit = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);

/** Normalize line endings to LF with a single trailing newline for clean cross-platform diffs. */
function normalize(text: string): string {
  const lf = text.replace(/\r\n/g, '\n');
  return lf.endsWith('\n') ? lf : `${lf}\n`;
}

/** Collect every file under `dir` as sorted POSIX paths relative to `base`. */
function walkAllFiles(base: string, dir = base): string[] {
  if (!existsSync(dir)) return [];
  const out: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true }).sort((a, b) => byCodeUnit(a.name, b.name))) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walkAllFiles(base, full));
    else if (entry.isFile()) out.push(path.relative(base, full).split(path.sep).join('/'));
  }
  return out;
}

/** Extract frontmatter `name:` from a SKILL.md file. */
function skillFrontmatterName(text: string, file: string): string {
  const match = /^---\n([\s\S]*?)\n---/.exec(normalize(text));
  const name = match?.[1]?.match(/^name:\s*(.+)$/m)?.[1]?.trim().replace(/^["']|["']$/g, '');
  if (!name) throw new Error(`${file}: missing frontmatter name:`);
  return name;
}

if (!noBuild) {
  // Always build the docs site fresh through Vite + Darjeeling so mounted package sources (`src/`),
  // lockfiles (`site/pnpm-lock.yaml`), Darjeeling updates, captured SQL tables, and `package.json`
  // version changes are resolved by the site's own content-addressed build with zero guessed inputs.
  execFileSync(process.execPath, [path.join(siteDir, 'scripts', 'playground-engine.ts')], { cwd: siteDir, stdio: 'inherit' });
  execFileSync(process.execPath, [path.join(siteDir, 'node_modules', 'vite', 'bin', 'vite.js'), 'build'], { cwd: siteDir, stdio: 'inherit' });
} else if (!existsSync(path.join(buildClientDir, 'docs.md'))) {
  console.error('export-cli-docs: site/build/client/docs.md is missing (run `nub run build` in site/ first, or omit --no-build)');
  process.exit(1);
}

const pkg = JSON.parse(readFileSync(path.join(repoRoot, 'package.json'), 'utf8')) as { version: string };
const ANSWERED_QUERY = /^[ \t]*\/\/[ \t]*\^\?[ \t]+\S/gm;
const UNANSWERED_QUERY = /^[ \t]*\/\/[ \t]*\^\?[ \t]*$/m;

const files = new Map<string, string>();
const seenSlugs = new Set<string>();
const groups: ManifestGroup[] = [];
let totalAnsweredQueries = 0;

for (const group of pageGroups) {
  const label = group.label ?? 'Docs';
  const pages: ManifestPage[] = [];
  const items = group.items.flatMap((item) => [item, ...(item.items ?? [])]);
  for (const item of items) {
    const slug = item.href;
    if (!slug.startsWith('/docs')) throw new Error(`unexpected docs href outside /docs: ${slug}`);
    if (seenSlugs.has(slug)) throw new Error(`duplicate docs slug in pageGroups: ${slug}`);
    seenSlugs.add(slug);

    const title = item.badge ? `${item.title} (${item.badge.toLowerCase()})` : item.title;
    const relMd = `${slug.slice(1)}.md`;
    const renderedPath = path.join(buildClientDir, relMd);
    if (!existsSync(renderedPath)) {
      throw new Error(`${slug}: missing prerendered markdown at ${path.relative(repoRoot, renderedPath)}`);
    }
    const body = normalize(readFileSync(renderedPath, 'utf8'));
    if (!body.trim()) throw new Error(`${slug}: rendered markdown is empty`);
    if (UNANSWERED_QUERY.test(body)) throw new Error(`${slug}: rendered markdown contains unanswered Twoslash ^? query`);
    totalAnsweredQueries += body.match(ANSWERED_QUERY)?.length ?? 0;

    const file = `pages/${relMd}`;
    files.set(file, body);
    pages.push({ slug, title, file });
  }
  if (pages.length) groups.push({ label, pages });
}

if (!groups.length) throw new Error('export-cli-docs: no docs pages exported');
if (totalAnsweredQueries === 0) throw new Error('export-cli-docs: no answered Twoslash ^? queries found in rendered docs');

const skills: ManifestSkill[] = [];
for (const entry of readdirSync(skillsDir, { withFileTypes: true }).sort((a, b) => byCodeUnit(a.name, b.name))) {
  if (!entry.isDirectory()) continue;
  const skillRoot = path.join(skillsDir, entry.name);
  const skillMdPath = path.join(skillRoot, 'SKILL.md');
  if (!existsSync(skillMdPath)) continue;

  const skillBody = normalize(readFileSync(skillMdPath, 'utf8'));
  const frontName = skillFrontmatterName(skillBody, path.relative(repoRoot, skillMdPath));
  if (frontName !== entry.name) {
    throw new Error(`skills/${entry.name}/SKILL.md declares name "${frontName}", expected "${entry.name}"`);
  }
  const skillFile = `skills/${entry.name}/SKILL.md`;
  files.set(skillFile, skillBody);

  const references: ManifestSkillRef[] = [];
  for (const rel of walkAllFiles(skillRoot).filter((f) => f.endsWith('.md') && f !== 'SKILL.md')) {
    const refFile = `skills/${entry.name}/${rel}`;
    files.set(refFile, normalize(readFileSync(path.join(skillRoot, rel), 'utf8')));
    references.push({ path: rel, file: refFile });
  }
  skills.push({ name: entry.name, file: skillFile, references });
}

if (!skills.length) throw new Error('export-cli-docs: no skills found under skills/');

const manifest: Manifest = { version: pkg.version, groups, skills };
files.set('manifest.json', `${JSON.stringify(manifest, null, 2)}\n`);

if (checkOnly) {
  const existing = new Set(walkAllFiles(outDir));
  const diffs: string[] = [];
  for (const [rel, expected] of [...files.entries()].sort(([a], [b]) => byCodeUnit(a, b))) {
    const full = path.join(outDir, rel);
    if (!existing.has(rel)) {
      diffs.push(`missing: ${rel}`);
    } else if (normalize(readFileSync(full, 'utf8')) !== expected) {
      diffs.push(`changed: ${rel}`);
    }
    existing.delete(rel);
  }
  for (const extra of [...existing].sort(byCodeUnit)) {
    diffs.push(`extra: ${extra}`);
  }
  if (diffs.length) {
    console.error(`engine/cli/docs is out of date (${diffs.length} difference${diffs.length === 1 ? '' : 's'}):\n${diffs.map((d) => `  ${d}`).join('\n')}\n\nRun \`nub run export-cli-docs\` in site/.`);
    process.exit(1);
  }
  console.log(`engine/cli/docs: up to date (${seenSlugs.size} pages, ${skills.length} skills, ${totalAnsweredQueries} Twoslash queries, v${pkg.version})`);
} else {
  rmSync(outDir, { recursive: true, force: true });
  for (const [rel, content] of [...files.entries()].sort(([a], [b]) => byCodeUnit(a, b))) {
    const full = path.join(outDir, rel);
    mkdirSync(path.dirname(full), { recursive: true });
    writeFileSync(full, content, 'utf8');
  }
  const refCount = skills.reduce((n, s) => n + s.references.length, 0);
  console.log(`engine/cli/docs: ${seenSlugs.size} pages, ${skills.length} skills (${refCount} references), ${totalAnsweredQueries} Twoslash queries, v${pkg.version}`);
}
