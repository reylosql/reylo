import type { Environment } from 'darjeeling/vite';

/**
 * Darjeeling's MDX options (each section's Markdown on its heading, Twoslash with its cache and the
 * `// @hover:` directive, the hanging indent of wrapped code, each distinct popup built once), with
 * Reylo's own: the modules Reylo's mapper produced for the page's `.sql` blocks, put above each
 * importing block (lib/remark-mapper.ts), the type descriptor format's cards, rules and TypeScript
 * on its own page (lib/remark-typedefs.ts), Twoslash's options (lib/twoslash.ts), the Inference
 * cards' types and the error examples' errors in each heading's section Markdown
 * (lib/inference-card-markdown.ts, lib/sql-errors.ts), each code-tab group of one example per language joining the page's language choice (lib/language-tabs.ts), the ```terminal blocks' language (lib/terminal.ts) and the words a line of theirs changes in place (lib/rehype-terminal-diff.ts), GitHub's alerts as callouts (lib/remark-alerts.ts), each table's declaration on hover in `sql` blocks (lib/table-hovers.ts), and a preview heading's chip (lib/preview-headings.ts).
 */
export async function mdxOptions(environment: Environment) {
  const { docsMdxOptions, rehypeSections } = await import('darjeeling/mdx');
  const { remarkMapper } = await import('./remark-mapper.ts');
  const { remarkTypedefs } = await import('./remark-typedefs.ts');
  const { remarkAlerts } = await import('./remark-alerts.ts');
  const { remarkLanguageTabs } = await import('./language-tabs.ts');
  const { reyloTwoslash } = await import('./twoslash.ts');
  const { rehypeInferenceCardSections } = await import('./inference-card-markdown.ts');
  const { rehypeErrorSections } = await import('./sql-errors.ts');
  const { terminal, terminalColors } = await import('./terminal.ts');
  const { rehypeTerminalDiff } = await import('./rehype-terminal-diff.ts');
  const { rehypeReleaseAppendix } = await import('./rehype-release-appendix.ts');
  const { remarkPreviewHeadings, rehypePreviewHeadings } = await import('./preview-headings.ts');
  // The GitHub themes Darjeeling uses, with the colours of the CLI's own output added for ```terminal blocks.
  const { bundledThemes } = await import('shiki');
  const theme = async (name: 'github-light' | 'github-dark', extra: typeof terminalColors.dark) => {
    const base = (await bundledThemes[name]()).default;
    return { ...base, tokenColors: [...(base.tokenColors ?? []), ...extra] };
  };
  const themes = { light: await theme('github-light', terminalColors.light), dark: await theme('github-dark', terminalColors.dark) };
  const { tableHovers } = await import('./table-hovers.ts');
  const { rustHovers } = await import('./rust-hovers.ts');
  const { default: blood } = await import('./blood.tmLanguage.json', { with: { type: 'json' } });
  const options = await docsMdxOptions(environment, { remarkPlugins: [remarkAlerts, remarkTypedefs, remarkMapper, remarkLanguageTabs], twoslash: reyloTwoslash(), langs: ['shellscript', 'sql', terminal, { ...blood, name: 'blood' }], themes, transformers: [rustHovers, tableHovers] });
  // A heading's `[preview]` tag comes off before Darjeeling's remarkHeading gives the heading its id.
  // Its chip goes on between Darjeeling's rehypeSections, which reads each heading's section Markdown
  // from the source, and its rehypeToc, which copies each heading into the table of contents.
  const rehypePlugins = [...(options.rehypePlugins ?? [])];
  const sections = rehypePlugins.indexOf(rehypeSections);
  if (sections < 0) throw new Error("Darjeeling's MDX options no longer hold rehypeSections, which the preview chip goes after");
  rehypePlugins.splice(sections + 1, 0, rehypePreviewHeadings);
  // After Darjeeling's rehypeSections: each inference card's section Markdown carries its types, and
  // each error example its errors. Release blog appendices wrap after section Markdown is captured.
  return { ...options, remarkPlugins: [remarkPreviewHeadings, ...(options.remarkPlugins ?? [])], rehypePlugins: [...rehypePlugins, rehypeTerminalDiff, rehypeInferenceCardSections, rehypeErrorSections, rehypeReleaseAppendix] };
}
