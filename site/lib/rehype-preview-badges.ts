/** A hast node, as much of one as this plugin reads and writes. */
type HastNode = { type: string; value?: string; tagName?: string; name?: string; attributes?: { type: string; name?: string; value?: unknown }[]; children?: HastNode[]; properties?: Record<string, unknown> };

const HEADING = /^h[2-6]$/;

const isPreviewCallout = (node: HastNode | undefined) =>
  node?.type === 'mdxJsxFlowElement' && node.name === 'Callout' && (node.attributes ?? []).some((a) => a.type === 'mdxJsxAttribute' && a.name === 'title' && a.value === 'Preview');

/**
 * A `Preview` chip after the name of each heading whose section opens with a Preview callout
 * (`<Callout title="Preview">` straight under it), so the page and its table of contents, which
 * copies each heading's children, both mark the section as in preview (app/global.css,
 * `.reylo-heading-badge`). Runs before Darjeeling's `rehypeToc`; the heading's id and its section's
 * Markdown are taken from the source before it, so neither carries the chip.
 */
export function rehypePreviewBadges() {
  const visit = (node: HastNode) => {
    const children = node.children ?? [];
    children.forEach((child, i) => {
      if (child.type === 'element' && HEADING.test(child.tagName ?? '')) {
        const next = children.slice(i + 1).find((n) => !(n.type === 'text' && !n.value?.trim()));
        if (isPreviewCallout(next)) child.children?.push({ type: 'element', tagName: 'span', properties: { className: ['reylo-heading-badge'] }, children: [{ type: 'text', value: 'Preview' }] });
      }
      if (child.children) visit(child);
    });
  };
  return (tree: HastNode) => visit(tree);
}
