// `nub run export-cli-docs` in site/: renders every published docs page through the site's own
// Markdown pipeline (`lib/markdown.ts`, the same pipeline behind `reylo.dev/llms.txt` and `*.md`)
// and copies `skills/` into `engine/cli/docs/`, where `engine/cli/build.rs` compresses and embeds
// them for `reylo agent docs` and `reylo agent skill`.
//
//   nub run export-cli-docs          write engine/cli/docs/
//   nub run export-cli-docs --check  exit 1 if engine/cli/docs/ differs from what would be written
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { contentSlugOf, pageGroups } from '../lib/layout.shared.tsx';
import { inspectTwoslashCache, markdownOf } from '../lib/markdown.ts';

type ManifestPage = { slug: string; title: string; file: string };
type ManifestGroup = { label: string; pages: ManifestPage[] };
type ManifestSkillRef = { path: string; file: string };
type ManifestSkill = { name: string; file: string; references: ManifestSkillRef[] };
type Manifest = { version: string; groups: ManifestGroup[]; skills: ManifestSkill[] };

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const siteDir = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(siteDir, '..');
const outDir = path.join(repoRoot, 'engine', 'cli', 'docs');
const skillsDir = path.join(repoRoot, 'skills');

// `builtContent`, `remark-mapper`, `sql-errors`, and `typedefs` read relative to `site/`.
process.chdir(siteDir);

const rawArgs = process.argv.slice(2).filter((arg) => arg !== '--');
const checkOnly = rawArgs.includes('--check');
const unknown = rawArgs.filter((arg) => arg !== '--check');
if (unknown.length) {
  console.error(`export-cli-docs: unexpected argument ${unknown.join(', ')}\nUsage: nub run export-cli-docs [--check]`);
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

const pkg = JSON.parse(readFileSync(path.join(repoRoot, 'package.json'), 'utf8')) as { version: string };
const ANSWERED_QUERY = /^[ \t]*\/\/[ \t]*\^\?[ \t]+\S/;

const orderedSlugs = pageGroups.flatMap((group) => group.items.flatMap((item) => [item.href, ...(item.items ?? []).map((c) => c.href)]));
let { missing: missingCache, expectedByHref } = inspectTwoslashCache(orderedSlugs);
if (missingCache.length) {
  if (checkOnly) {
    console.error(`export-cli-docs: Twoslash query cache is missing or stale (${missingCache.length} block${missingCache.length === 1 ? '' : 's'}):\n${missingCache.map((m) => `  ${m}`).join('\n')}\n\nRun \`nub run build\` in site/ first.`);
    process.exit(1);
  }
  console.log(`export-cli-docs: populating Twoslash query cache via site build (${missingCache.length} missing/stale)...`);
  execFileSync(process.execPath, [path.join(siteDir, 'scripts', 'playground-engine.ts')], { cwd: siteDir, stdio: 'inherit' });
  execFileSync(process.execPath, [path.join(siteDir, 'node_modules', 'vite', 'bin', 'vite.js'), 'build'], { cwd: siteDir, stdio: 'inherit' });
  ({ missing: missingCache, expectedByHref } = inspectTwoslashCache(orderedSlugs));
  if (missingCache.length) {
    throw new Error(`export-cli-docs: Twoslash query cache still missing after vite build:\n${missingCache.join('\n')}`);
  }
}

const files = new Map<string, string>();
const seenSlugs = new Set<string>();
const groups: ManifestGroup[] = [];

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
    const file = `pages/${slug.slice(1)}.md`;
    const body = normalize(await markdownOf(contentSlugOf(slug)));
    if (!body.trim()) throw new Error(`${slug}: rendered markdown is empty`);
    const expectedQueries = expectedByHref.get(slug) ?? 0;
    if (expectedQueries > 0) {
      const answered = body.split('\n').filter((line) => ANSWERED_QUERY.test(line)).length;
      if (answered < expectedQueries) {
        throw new Error(`${slug}: expected at least ${expectedQueries} answered Twoslash ^? queries in rendered markdown, found ${answered}`);
      }
    }
    files.set(file, body);
    pages.push({ slug, title, file });
  }
  if (pages.length) groups.push({ label, pages });
}

if (!groups.length) throw new Error('export-cli-docs: no docs pages exported');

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
  console.log(`engine/cli/docs: up to date (${seenSlugs.size} pages, ${skills.length} skills, v${pkg.version})`);
} else {
  rmSync(outDir, { recursive: true, force: true });
  for (const [rel, content] of [...files.entries()].sort(([a], [b]) => byCodeUnit(a, b))) {
    const full = path.join(outDir, rel);
    mkdirSync(path.dirname(full), { recursive: true });
    writeFileSync(full, content, 'utf8');
  }
  const refCount = skills.reduce((n, s) => n + s.references.length, 0);
  console.log(`engine/cli/docs: ${seenSlugs.size} pages, ${skills.length} skills (${refCount} references), v${pkg.version}`);
}
