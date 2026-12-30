/**
 * The pages whose body is files of content/sections/, by the path of their file in content/docs, in
 * the order each shows them. Every section still belongs to one namespace (lib/page-files.ts), so an
 * import resolves to a statement another page shows. Here, apart from lib/page-files.ts, since the
 * browser reads it too (lib/content.ts) and that module reads the disk.
 */
export const PAGE_SECTIONS: Record<string, readonly string[]> = {
  'typescript.mdx': ['01-setup.mdx'],
  'typescript-client.mdx': ['02a-client.mdx'],
  'typescript-api.mdx': ['02-usage.mdx'],
  'typescript-adapters.mdx': ['02a-adapters.mdx'],
  'typescript-primitives.mdx': ['02d-primitives.mdx'],
  'typescript-inference.mdx': ['02b-parameters.mdx'],
  'typescript-dynamic-queries.mdx': ['02c-clauses.mdx'],
  'typescript-observability.mdx': ['08b-tracing.mdx'],
  'configuration.mdx': ['04-configuration.mdx'],
};
