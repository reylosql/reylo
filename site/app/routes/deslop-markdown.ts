import { loadSkillMarkdown } from '@/lib/deslop-loader';

// /deslop.md: standalone Markdown rulebook for coding agents and `curl -fsSL https://reylo.dev/deslop.md`.
// Read at build/SSR time from canonical `site/.deslop/SKILL.md`; vercel.json also serves it at
// /deslop when a client sends `Accept: text/markdown`.
export function loader() {
  return new Response(loadSkillMarkdown(), {
    headers: { 'Content-Type': 'text/markdown; charset=utf-8' },
  });
}
