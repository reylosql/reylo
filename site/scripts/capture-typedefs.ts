// `nub run capture-typedefs` in site/: what `reylo analyze` prints for each `<Analyzed>` card of the
// docs (lib/typedefs.ts), as YAML and as JSON, written to lib/typedefs.json, which
// lib/remark-typedefs.ts renders each card from; the build fails on a card it holds nothing for. And
// what it prints for each sample of lib/analyze-samples.ts, run as the page shows the command, on a
// terminal of its own, written to lib/analyze-samples.json.
//
// Each card's schema is built in a scratch database of its own, made again for every card: on
// Postgres and MySQL `reylo_capture_typedefs`, on the servers REYLO_CAPTURE_POSTGRES and
// REYLO_CAPTURE_MYSQL name (whose database names must start with reylo_capture), and on SQLite a
// temporary file. The statement is written to the card's file in a project of its own, and analyzed
// there as the docs show the command run; any diagnostic fails the run.
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readdirSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import postgres from 'postgres';
import mysql from 'mysql2/promise';
import { createClient } from '@clickhouse/client';
import { nativeBinary } from '../../src/native.ts';
import { samples, written, type Sample } from '../lib/analyze-samples.ts';
import { parsePage } from '../lib/remark-mapper.ts';
import { analyzedCards, CAPTURES, keyOf, type AnalyzedCard, type Captures, type CardDialect } from '../lib/typedefs.ts';

const site = path.resolve(import.meta.dirname, '..');
const DB = 'reylo_capture_typedefs';
const SERVERS = {
  postgres: process.env.REYLO_CAPTURE_POSTGRES ?? 'postgres://postgres@localhost:54329/reylo_capture',
  mysql: process.env.REYLO_CAPTURE_MYSQL ?? 'mysql://root@127.0.0.1:54336/reylo_capture',
  clickhouse: process.env.REYLO_CAPTURE_CLICKHOUSE ?? 'http://127.0.0.1:54123/reylo_capture',
};

function fail(message: string): never {
  console.error(`capture-typedefs: ${message}`);
  process.exit(1);
}

/** The server's URL with the scratch database in it, checked to be a capture's own. */
function scratch(dialect: 'postgres' | 'mysql' | 'clickhouse'): URL {
  const u = new URL(SERVERS[dialect]);
  if (!decodeURIComponent(u.pathname.slice(1)).startsWith('reylo_capture')) fail(`${u.href} names no reylo_capture database; the capture drops and makes its databases again, so it only runs where the name says it may`);
  u.pathname = `/${DB}`;
  return u;
}

async function build(dialect: CardDialect, schema: string, dir: string): Promise<string> {
  if (dialect === 'postgres') {
    const url = scratch('postgres');
    const admin = new URL(url);
    admin.pathname = '/postgres';
    const server = postgres(admin.href, { max: 1, onnotice: () => {} });
    try {
      await server.unsafe(`drop database if exists "${DB}" with (force)`);
      await server.unsafe(`create database "${DB}"`);
    } finally {
      await server.end();
    }
    const sql = postgres(url.href, { max: 1, onnotice: () => {} });
    try {
      if (schema) await sql.unsafe(schema).simple();
    } finally {
      await sql.end();
    }
    return url.href;
  }
  if (dialect === 'mysql') {
    const url = scratch('mysql');
    const admin = new URL(url);
    admin.pathname = '/';
    const conn = await mysql.createConnection({ uri: admin.href, multipleStatements: true });
    try {
      await conn.query(`drop database if exists \`${DB}\``);
      await conn.query(`create database \`${DB}\``);
      await conn.query(`use \`${DB}\``);
      if (schema) await conn.query(schema);
    } finally {
      await conn.end();
    }
    return url.href;
  }
  if (dialect === 'clickhouse') {
    const url = scratch('clickhouse');
    const admin = new URL(url);
    admin.pathname = '/';
    const server = createClient({ url: admin.href });
    try {
      await server.command({ query: `DROP DATABASE IF EXISTS \`${DB}\`` });
      await server.command({ query: `CREATE DATABASE \`${DB}\`` });
    } finally {
      await server.close();
    }
    const client = createClient({ url: url.href });
    try {
      // ClickHouse takes one statement a request: a `;` at a line's end parts two.
      for (const statement of schema.split(/;[ \t]*$/m)) if (statement.trim()) await client.command({ query: statement });
    } finally {
      await client.close();
    }
    // A project names the database by this URL after `clickhouse+`.
    return `clickhouse+${url.href}`;
  }
  const file = path.join(dir, `card-${Date.now()}-${Math.random().toString(36).slice(2)}.db`);
  const db = new DatabaseSync(file);
  db.exec(schema);
  db.close();
  return `file:${file}`;
}

const dir = mkdtempSync(path.join(tmpdir(), 'reylo-capture-typedefs-'));
writeFileSync(path.join(dir, 'package.json'), '{}');
// The project's install, as an app's holds it: reylo, this checkout.
mkdirSync(path.join(dir, 'node_modules'), { recursive: true });
symlinkSync(path.resolve(site, '..'), path.join(dir, 'node_modules', 'reylo'));
const captures: Captures = {};
const outputs: [Sample, string][] = [];
mkdirSync(path.join(dir, 'bin'));
symlinkSync(nativeBinary(), path.join(dir, 'bin', 'reylo'));
try {
  for (const sample of samples()) {
    const url = await build(sample.dialect, sample.schema, dir);
    const project = mkdtempSync(path.join(dir, 'sample-'));
    for (const [name, text] of Object.entries({ 'package.json': '{}', ...sample.files })) {
      mkdirSync(path.dirname(path.join(project, name)), { recursive: true });
      writeFileSync(path.join(project, name), text);
    }
    // On a terminal, as the CLI lays its JSON out for a reader only there.
    const pty = ['-c', 'import pty, sys; pty.spawn(sys.argv[1:])', 'sh', '-c', sample.command];
    const out = spawnSync('python3', pty, { cwd: project, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], env: { ...process.env, PATH: `${dir}/bin:${process.env.PATH}`, DATABASE_URL: url, NO_COLOR: '1' } });
    const output = (out.stdout ?? '').replaceAll('\r\n', '\n').trimEnd();
    if (!output || /^reylo analyze: /m.test(output)) fail(`\`${sample.command}\` printed ${output || 'nothing'}`);
    outputs.push([sample, output]);
    console.log(`lib/analyze-samples.ts: ${sample.dialect} ${sample.command}`);
  }
  // Before any page is read, since reading one fills its samples in.
  writeFileSync(path.join(site, 'lib', 'analyze-samples.json'), written(outputs));
  console.log(`wrote lib/analyze-samples.json: ${outputs.length} outputs`);
  // Every page and every section a page holds (lib/page-sections.ts).
  const files = ['docs', 'sections'].flatMap((dir) => readdirSync(path.join(site, 'content', dir)).filter((f) => f.endsWith('.mdx')).map((f) => path.join(site, 'content', dir, f)));
  const found: { file: string; card: AnalyzedCard }[] = files.flatMap((file) => analyzedCards(parsePage(file)).map((card) => ({ file: path.relative(site, file), card })));
  for (const { file, card } of found) {
    const url = await build(card.dialect, card.schema ?? '', dir);
    mkdirSync(path.dirname(path.join(dir, card.file)), { recursive: true });
    writeFileSync(path.join(dir, card.file), `${card.query.trimEnd()}\n`);
    const run = (format: 'yaml' | 'json') => {
      const out = spawnSync(nativeBinary(), ['analyze', card.file, '--url', url, '--format', format], { cwd: dir, encoding: 'utf8', env: { ...process.env, DATABASE_URL: '' } });
      if (out.status !== 0 || !out.stdout.trim()) fail(`${file}:${card.line}: reylo analyze --format ${format} exited ${out.status}: ${out.stderr.trim()}`);
      return out.stdout;
    };
    captures[keyOf(card)] = { dialect: card.dialect, file: card.file, query: card.query, yaml: run('yaml'), json: run('json') };
    console.log(`${file}:${card.line}: ${card.dialect} ${card.file}`);
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
const sorted = Object.fromEntries(Object.entries(captures).sort(([a], [b]) => a.localeCompare(b)));
writeFileSync(path.join(site, 'lib', CAPTURES), `${JSON.stringify(sorted, null, 2)}\n`);
console.log(`wrote lib/${CAPTURES}: ${Object.keys(sorted).length} outputs`);
