// `node scripts/deslop-source.ts` in site/, which `dev` and `build` run before tsc/vite:
// stages the canonical Markdown of reylosql/database-deslop (`SKILL.md` + `references/**/*.md`)
// into `site/.deslop/` (gitignored). Zero duplicate Markdown is committed in reylosql/reylo.
//
// Resolution priority:
// 1. `process.env.DESLOP_DIR` — accepts either the database-deslop repo root or `skills/database-deslop/`.
// 2. Sibling local checkout — checks 2..5 parent levels up for `database-deslop/skills/database-deslop`
//    (covers both the main repo checkout and `.frizz/worktrees/<slug>/site`).
// 3. Remote GitHub tarball fallback — fetches
//    `https://codeload.github.com/reylosql/database-deslop/tar.gz/${process.env.DESLOP_REF || 'main'}`
//    and extracts `skills/database-deslop/` cleanly into `site/.deslop/`.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

const site = path.resolve(import.meta.dirname, '..');
const out = path.join(site, '.deslop');
const SOURCE_META = path.join(out, '.source.json');
const REPOSITORY = 'reylosql/database-deslop';

type SourceRecord = {
  type: 'env' | 'local' | 'github';
  ref?: string;
  sourcePath?: string;
  hash: string;
  fileCount: number;
};

/** Returns true if `dir` holds `SKILL.md` and `references/`. */
function holdsSkill(dir: string): boolean {
  return (
    existsSync(path.join(dir, 'SKILL.md')) &&
    existsSync(path.join(dir, 'references')) &&
    statSync(path.join(dir, 'references')).isDirectory()
  );
}

// Collects SKILL.md and every .md file under references/, sorted by POSIX relative path.
function collectMarkdownFiles(skillDir: string): string[] {
  const files: string[] = [];
  if (existsSync(path.join(skillDir, 'SKILL.md'))) {
    files.push('SKILL.md');
  }
  const refsRoot = path.join(skillDir, 'references');
  const walk = (dir: string, prefix: string): void => {
    for (const entry of readdirSync(dir).sort()) {
      const full = path.join(dir, entry);
      const rel = prefix ? `${prefix}/${entry}` : entry;
      const st = statSync(full);
      if (st.isDirectory()) walk(full, rel);
      else if (entry.endsWith('.md')) files.push(`references/${rel}`);
    }
  };
  if (existsSync(refsRoot) && statSync(refsRoot).isDirectory()) {
    walk(refsRoot, '');
  }
  return files.sort();
}

/** Deterministic SHA-256 over relative filenames and file contents. */
function hashSkill(skillDir: string, files: string[]): string {
  const hash = createHash('sha256');
  for (const rel of files) {
    hash.update(rel).update('\0').update(readFileSync(path.join(skillDir, rel))).update('\0');
  }
  return hash.digest('hex');
}

function readSourceMeta(): SourceRecord | undefined {
  if (!holdsSkill(out) || !existsSync(SOURCE_META)) return undefined;
  try {
    return JSON.parse(readFileSync(SOURCE_META, 'utf8')) as SourceRecord;
  } catch {
    return undefined;
  }
}

// Copies SKILL.md and references/**\/*.md into site/.deslop/ and writes .source.json.
function stageFromDir(skillDir: string, meta: Omit<SourceRecord, 'hash' | 'fileCount'>): { changed: boolean; fileCount: number } {
  const files = collectMarkdownFiles(skillDir);
  if (!files.includes('SKILL.md') || files.length < 2) {
    throw new Error(`Invalid database-deslop skill directory at ${skillDir}: expected SKILL.md and references/**/*.md`);
  }
  const hash = hashSkill(skillDir, files);
  const existing = readSourceMeta();
  if (
    existing &&
    existing.hash === hash &&
    existing.type === meta.type &&
    existing.ref === meta.ref &&
    existing.sourcePath === meta.sourcePath
  ) {
    return { changed: false, fileCount: files.length };
  }

  rmSync(out, { recursive: true, force: true });
  mkdirSync(out, { recursive: true });
  for (const rel of files) {
    const dest = path.join(out, rel);
    mkdirSync(path.dirname(dest), { recursive: true });
    copyFileSync(path.join(skillDir, rel), dest);
  }
  const record: SourceRecord = { ...meta, hash, fileCount: files.length };
  writeFileSync(SOURCE_META, `${JSON.stringify(record, null, 2)}\n`);
  return { changed: true, fileCount: files.length };
}

function resolveEnvDir(raw: string): string {
  const candidate = path.resolve(raw);
  if (holdsSkill(candidate)) return candidate;
  const nested = path.join(candidate, 'skills', 'database-deslop');
  if (holdsSkill(nested)) return nested;
  throw new Error(`DESLOP_DIR (${raw}) holds neither SKILL.md + references/ nor skills/database-deslop/`);
}

function findSiblingCheckout(): string | undefined {
  const candidates = [
    path.resolve(site, '../../database-deslop/skills/database-deslop'),
    path.resolve(site, '../../../database-deslop/skills/database-deslop'),
    path.resolve(site, '../../../../database-deslop/skills/database-deslop'),
    path.resolve(site, '../../../../../database-deslop/skills/database-deslop'),
  ];
  for (const dir of candidates) {
    if (holdsSkill(dir)) return dir;
  }
  return undefined;
}

class Unreachable extends Error {}

async function stageFromGithub(ref: string): Promise<void> {
  const existing = readSourceMeta();
  if (existing && existing.type === 'github' && existing.ref === ref && !process.env.DESLOP_REFRESH) {
    console.log(`site/.deslop: ${existing.fileCount} files from ${REPOSITORY}@${ref} (cached)`);
    return;
  }

  const url = `https://codeload.github.com/${REPOSITORY}/tar.gz/${ref}`;
  const token = process.env.GITHUB_TOKEN;
  const headers: Record<string, string> = { 'user-agent': 'reylo-site' };
  if (token) headers.authorization = `Bearer ${token}`;

  let res: Response;
  try {
    res = await fetch(url, { headers });
  } catch (error) {
    throw new Unreachable(`${url}: ${(error as Error).cause ?? (error as Error).message}`);
  }
  if (!res.ok) {
    throw new Unreachable(`${url}: ${res.status} ${res.statusText}`);
  }
  const tarball = new Uint8Array(await res.arrayBuffer());

  const temp = mkdtempSync(path.join(tmpdir(), 'reylo-deslop-'));
  try {
    const archive = path.join(temp, 'database-deslop.tar.gz');
    const unpackDir = path.join(temp, 'unpacked');
    writeFileSync(archive, tarball);
    mkdirSync(unpackDir);
    execFileSync('tar', ['-xzf', archive, '-C', unpackDir]);

    const topEntries = readdirSync(unpackDir).filter((name) => statSync(path.join(unpackDir, name)).isDirectory());
    const skillDir = topEntries
      .map((entry) => path.join(unpackDir, entry, 'skills', 'database-deslop'))
      .find((dir) => holdsSkill(dir));

    if (!skillDir) {
      throw new Error(`${url} did not contain skills/database-deslop/SKILL.md and references/`);
    }
    const { fileCount } = stageFromDir(skillDir, { type: 'github', ref });
    console.log(`site/.deslop: staged ${fileCount} files from ${REPOSITORY}@${ref} (${Math.round(tarball.length / 1024)} KB)`);
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
}

async function main(): Promise<void> {
  const envDir = process.env.DESLOP_DIR?.trim();
  if (envDir) {
    const dir = resolveEnvDir(envDir);
    const { changed, fileCount } = stageFromDir(dir, { type: 'env', sourcePath: dir });
    console.log(`site/.deslop: ${fileCount} files from DESLOP_DIR (${dir})${changed ? '' : ' (up to date)'}`);
    return;
  }

  const sibling = findSiblingCheckout();
  if (sibling) {
    const { changed, fileCount } = stageFromDir(sibling, { type: 'local', sourcePath: sibling });
    console.log(`site/.deslop: ${fileCount} files from local checkout (${sibling})${changed ? '' : ' (up to date)'}`);
    return;
  }

  const ref = process.env.DESLOP_REF?.trim() || 'main';
  try {
    await stageFromGithub(ref);
  } catch (error) {
    if (error instanceof Unreachable && holdsSkill(out)) {
      const prev = readSourceMeta();
      console.warn(
        `site/.deslop: kept cached files (${prev ? `${prev.type}${prev.ref ? `@${prev.ref}` : ''}` : 'unknown source'}), since fetching ${REPOSITORY}@${ref} failed: ${(error as Error).message}`,
      );
      return;
    }
    throw error;
  }
}

main().catch((error: Error) => {
  console.error(`scripts/deslop-source.ts: ${error.message}`);
  process.exit(1);
});
