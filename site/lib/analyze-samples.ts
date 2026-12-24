// What `reylo analyze` prints in the docs' samples. A page writes `{{$ reylo analyze …}}` for a
// command and what it prints, or `{{reylo analyze …}}` for the output alone, and
// lib/built-content.ts fills each in for every reader of the page, its Markdown included.
//
// Each command runs in one of the projects below: `nub run capture-typedefs` runs them all and writes
// lib/analyze-samples.json, each output under a hash of its command and project, so that the build
// fails on a sample whose project changed since. Every path is the site's, where each script runs.
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import path from 'node:path';

export type Sample = { command: string; dialect: 'postgres' | 'sqlite'; schema: string; files: Record<string, string> };

/** The query a page shows as the file `name`, so that its sample is always of the query above it. */
function shown(page: string, name: string): string {
  const source = readFileSync(path.resolve('content/docs', page), 'utf8');
  const query = source.split(`\`\`\`sql title="${name}"\n`)[1]?.split('\n```')[0];
  if (query === undefined) throw new Error(`content/docs/${page} shows no sql block titled ${name}, which its reylo analyze samples read`);
  return `${query}\n`;
}

export function samples(): Sample[] {
  const cli = {
    dialect: 'postgres' as const,
    schema: "create table users (id int8 primary key, email varchar(255) not null, bio text); comment on column users.bio is 'Shown on the profile page';",
    files: { 'queries/get_user.sql': shown('reylo-cli.mdx', 'queries/get_user.sql'), 'queries/broken.sql': '-- One user, by email.\nselect u.id\nfrom users u\nwhere u.emial = :email\n' },
  };
  return [
    { ...cli, command: 'reylo analyze queries/get_user.sql' },
    { ...cli, command: "reylo analyze --sql 'select count(*) as n from users' | cat" },
    { ...cli, command: 'reylo analyze queries/get_user.sql --format typescript' },
    { ...cli, command: 'reylo analyze queries/broken.sql > /dev/null' },
    { command: 'reylo analyze q > types.json', dialect: 'sqlite', schema: 'create table users (id integer primary key, name text not null)', files: { 'q/by_name.sql': 'select id from users where name = :name\n' } },
    { command: 'reylo analyze queries/get_email.sql', dialect: 'postgres', schema: 'create table users (id int8 primary key, email text)', files: { 'queries/get_email.sql': 'select id, email from users where id = :id\n' } },
  ];
}

const hashOf = (sample: Sample) => createHash('sha256').update(JSON.stringify(sample)).digest('hex').slice(0, 16);

/** lib/analyze-samples.json's text: what each sample's command printed. */
export const written = (outputs: [Sample, string][]) => `${JSON.stringify(Object.fromEntries(outputs.map(([sample, output]) => [sample.command, { hash: hashOf(sample), output }])), null, 2)}\n`;

export const fillSamples = (source: string): string =>
  source.replace(/\{\{(\$ )?(reylo analyze [^\n]*?)\}\}/g, (_, prompt: string | undefined, command: string) => {
    const sample = samples().find((s) => s.command === command);
    if (!sample) throw new Error(`lib/analyze-samples.ts has no project to run \`${command}\` in; add one, then run \`nub run capture-typedefs\` in site/`);
    const captured = (JSON.parse(readFileSync(path.resolve('lib/analyze-samples.json'), 'utf8')) as Record<string, { hash: string; output: string }>)[command];
    if (captured?.hash !== hashOf(sample)) throw new Error(`lib/analyze-samples.json holds no current output for \`${command}\`; run \`nub run capture-typedefs\` in site/ (with a scratch Postgres running), then build again.`);
    return `${prompt ? `$ ${command}\n` : ''}${captured.output}`;
  });
