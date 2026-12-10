/** A node of mdast or hast, as much of one as these plugins read and write. */
type Node = { type: string; tagName?: string; value?: string; children?: Node[]; data?: { hProperties?: Record<string, unknown> }; properties?: Record<string, unknown> };

/** A heading's `[preview]` tag, at its end or before its custom id (`## Name [preview] [#id]`). */
const TAG = /[ \t]*\[preview\](?=[ \t]*(?:\[#[^\]\s]+\])?[ \t]*$)/;

/** Markdown with each preview heading written `## Name (preview)`: a page's own Markdown, and each heading's section. */
export const previewInMarkdown = (text: string) => text.replace(new RegExp(`^(#{1,6}[ \\t].*?)${TAG.source}`, 'gm'), '$1 (preview)');

const visit = (node: Node, each: (node: Node) => void) => {
  for (const child of node.children ?? []) {
    each(child);
    visit(child, each);
  }
};

/**
 * A heading written `## Name [preview]` is a preview section. The tag comes off before Darjeeling
 * gives the heading its id, so neither the id nor the search index carries it, and the heading is
 * marked for rehypePreviewHeadings.
 */
export function remarkPreviewHeadings() {
  return (tree: Node) =>
    visit(tree, (node) => {
      const last = node.type === 'heading' ? node.children?.at(-1) : undefined;
      if (last?.type !== 'text' || !TAG.test(last.value ?? '')) return;
      last.value = last.value!.replace(TAG, '');
      node.data = { ...node.data, hProperties: { ...node.data?.hProperties, 'data-preview': '' } };
    });
}

/**
 * A preview section's `Preview` chip after its heading's name (app/global.css,
 * `.reylo-heading-badge`), which Darjeeling's rehypeToc, after this, copies into the table of
 * contents with the rest of the heading. And each heading's section Markdown, which Darjeeling's
 * rehypeSections, before this, read from the source, with its preview headings written `(preview)`.
 */
export function rehypePreviewHeadings() {
  return (tree: Node) =>
    visit(tree, (node) => {
      const properties = node.type === 'element' ? node.properties : undefined;
      if (!properties) return;
      if (typeof properties['data-section'] === 'string') properties['data-section'] = previewInMarkdown(properties['data-section']);
      if (!('data-preview' in properties)) return;
      delete properties['data-preview'];
      node.children?.push({ type: 'element', tagName: 'span', properties: { className: ['reylo-heading-badge'] }, children: [{ type: 'text', value: 'Preview' }] });
    });
}
