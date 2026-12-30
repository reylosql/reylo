import { readFile } from 'node:fs/promises';
import { builtContent } from './built-content.ts';
import { SHOW_RUST } from './languages.ts';

/** Where each prompt for a coding agent is written, in an `<AgentPrompt>` card: Reylo's in Setup, and Reylo Migrate's on its intro. */
export const agentPromptFiles = {
  reylo: 'content/sections/01-setup.mdx',
  migrate: 'content/docs/migrate.mdx',
} as const;

/** Multi-tool setup prompt copied from the homepage hero's primary "Copy agent prompt" button. */
const HOME_AGENT_STEPS = [
  `Detect the project's ${SHOW_RUST ? 'language, database' : 'database'}, and what the user wants (typed SQL queries, migrations, or both). Ask first if unclear.`,
  'For TypeScript typed .sql imports: follow https://reylo.dev/docs/typescript (install reylo and typescript, configure contentMappers and the runtime/bundler plugin, and check matching examples at https://github.com/reylosql/reylo/tree/release/examples).',
  ...(SHOW_RUST
    ? ['For Rust compile-time SQL inference on sqlx: follow https://reylo.dev/docs/rust (cargo add reylo, reylo::sqlx::query! / #[reylo::sqlx::sql] or reylo_build::rust_sqlx() / reylo generate:rust-sqlx).']
    : []),
  'For declarative schema.sql migrations: follow https://reylo.dev/docs/migrate and https://reylo.dev/docs/migrate/usage (install the reylo CLI, configure DATABASE_URL or .reylo.yaml, run reylo migrate init, and ask before dropping any column or table).',
  'Install the matching agent skill(s) for future sessions: npx skills add https://github.com/reylosql/reylo/tree/release --skill reylo and/or npx skills add https://github.com/reylosql/reylo/tree/release --skill reylo-migrate.',
];

export const HOME_AGENT_PROMPT = `Set up Reylo in this project. Reylo has two parts — Reylo Engine (SQL query type inference and codegen for ${SHOW_RUST ? 'TypeScript and Rust' : 'TypeScript'}) and Reylo Migrate (declarative schema.sql migrations) — which can be used together or on their own. Fetch any docs page as Markdown with Accept: text/markdown, or read the full index at https://reylo.dev/llms.txt.

${HOME_AGENT_STEPS.map((step, i) => `${i + 1}. ${step}`).join('\n')}
`;

/**
 * The prompt an `<AgentPrompt>` card in `file` holds, as its copy button copies it, so a button on
 * another page (the docs intro's, a landing's) copies the same text. Run at build time.
 */
export async function readAgentPrompt(file: string): Promise<string | undefined> {
  const text = builtContent(await readFile(file, 'utf8'));
  const prompt = text.match(/<AgentPrompt[^>]*>\s*```text\n([\s\S]*?)\n```\s*<\/AgentPrompt>/)?.[1];
  return prompt === undefined ? undefined : `${prompt}\n`;
}
