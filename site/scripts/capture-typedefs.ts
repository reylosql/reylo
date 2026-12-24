// `nub run capture-typedefs` in site/: what `reylo analyze` prints for each sample of the docs
// (lib/analyze-samples.ts), run as the page shows the command, on a terminal of its own, written to
// lib/analyze-samples.json.
//
// Each sample's schema is built in a scratch database of its own, made again for every sample: on
// Postgres `reylo_capture_typedefs`, on the server REYLO_CAPTURE_POSTGRES names (whose database name
// must start with reylo_capture), and on SQLite a temporary file.
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import postgres from 'postgres';
import { nativeBinary } from '../../src/native.ts';
import { samples, written, type Sample } from '../lib/analyze-samples.ts';

const site = path.resolve(import.meta.dirname, '..');
const DB = 'reylo_capture_typedefs';
const SERVER = process.env.REYLO_CAPTURE_POSTGRES ?? 'postgres://postgres@localhost:54329/reylo_capture';

function fail(message: string): never {
  console.error(`capture-typedefs: ${message}`);
  process.exit(1);
}

/** Builds a sample's schema in a database of its own, whose URL it returns. */
async function build({ dialect, schema }: Sample, project: string): Promise<string> {
  if (dialect === 'sqlite') {
    const file = path.join(project, 'app.db');
    const db = new DatabaseSync(file);
    db.exec(schema);
    db.close();
    return `file:${file}`;
  }
  const url = new URL(SERVER);
  if (!decodeURIComponent(url.pathname.slice(1)).startsWith('reylo_capture')) fail(`${url.href} names no reylo_capture database; the capture drops and makes its databases again, so it only runs where the name says it may`);
  url.pathname = '/postgres';
  const server = postgres(url.href, { max: 1, onnotice: () => {} });
  try {
    await server.unsafe(`drop database if exists "${DB}" with (force)`);
    await server.unsafe(`create database "${DB}"`);
  } finally {
    await server.end();
  }
  url.pathname = `/${DB}`;
  const sql = postgres(url.href, { max: 1, onnotice: () => {} });
  try {
    await sql.unsafe(schema).simple();
  } finally {
    await sql.end();
  }
  return url.href;
}

const dir = mkdtempSync(path.join(tmpdir(), 'reylo-capture-typedefs-'));
const outputs: [Sample, string][] = [];
try {
  mkdirSync(path.join(dir, 'bin'));
  symlinkSync(nativeBinary(), path.join(dir, 'bin', 'reylo'));
  for (const sample of samples()) {
    const project = mkdtempSync(path.join(dir, 'sample-'));
    const url = await build(sample, project);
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
    console.log(`${sample.dialect}: ${sample.command}`);
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
writeFileSync(path.join(site, 'lib', 'analyze-samples.json'), written(outputs));
console.log(`wrote lib/analyze-samples.json: ${outputs.length} outputs`);
