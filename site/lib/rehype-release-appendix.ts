/** A minimal HAST node shape, matching what `rehype-terminal-diff.ts` reads and writes. */
type HastNode = {
  type: string;
  value?: string;
  tagName?: string;
  children?: HastNode[];
  properties?: Record<string, unknown>;
};

type VFileLike = { path?: string; history?: string[] };

const UPGRADING_RE = /^Upgrading\b/i;
const CHANGELOG_RE = /^(Changelog|All changes)$/i;
const CONTRIBUTORS_RE = /^Contributors$/i;
const PR_OR_COMMIT_HREF_RE = /github\.com\/[^/]+\/[^/]+\/(?:pull\/\d+|commit\/[0-9a-f]+)/i;
const PR_OR_ISSUE_HREF_RE = /github\.com\/[^/]+\/[^/]+\/(?:pull\/\d+|issues\/\d+|commit\/[0-9a-f]+)/i;
const GITHUB_PROFILE_HREF_RE = /^https?:\/\/github\.com\/[a-z0-9-]+$/i;
const PR_OR_COMMIT_TEXT_RE = /^(?:#\d+|[0-9a-f]{7,40})$/i;

const textOf = (node: HastNode): string =>
  node.type === 'text' ? (node.value ?? '') : (node.children ?? []).map(textOf).join('');

const isEl = (node: HastNode | undefined, tag?: string): node is HastNode & { type: 'element'; tagName: string } =>
  Boolean(node && node.type === 'element' && (!tag || node.tagName === tag));

const isWhitespace = (node: HastNode | undefined): boolean =>
  Boolean(node && node.type === 'text' && (node.value ?? '').trim() === '');

function addClass(node: HastNode, ...names: string[]) {
  node.properties ||= {};
  const existing = node.properties.className;
  const list = Array.isArray(existing)
    ? existing.map(String)
    : typeof existing === 'string'
      ? existing.split(/\s+/).filter(Boolean)
      : [];
  for (const name of names) {
    if (!list.includes(name)) list.push(name);
  }
  node.properties.className = list;
}

function makeEl(tagName: string, className: string | string[], children: HastNode[], extra?: Record<string, unknown>): HastNode {
  const classes = Array.isArray(className) ? className : className.split(/\s+/).filter(Boolean);
  return {
    type: 'element',
    tagName,
    properties: { ...(classes.length ? { className: classes } : {}), ...extra },
    children,
  };
}

function isPrLink(node: HastNode | undefined): boolean {
  if (!isEl(node, 'a')) return false;
  const href = String(node.properties?.href ?? '');
  const label = textOf(node).trim();
  return PR_OR_COMMIT_HREF_RE.test(href) && PR_OR_COMMIT_TEXT_RE.test(label);
}

/** Ensures a PR/commit anchor renders its label inside `<code>` with the `.bl-pr-chip` class. */
function toPrChip(anchor: HastNode): HastNode {
  const label = textOf(anchor).trim();
  const href = String(anchor.properties?.href ?? '');
  return {
    type: 'element',
    tagName: 'a',
    properties: {
      ...anchor.properties,
      href,
      className: ['bl-pr-chip'],
    },
    children: [makeEl('code', '', [{ type: 'text', value: label }])],
  };
}

/**
 * Formats an `Upgrading` or `Changelog` list item so its linked inline-code PR/commit IDs sit in a
 * clean leading column (`<span class="bl-entry-refs">`) beside plain body text (`<span class="bl-entry-text">`).
 *
 * Handles both:
 * 1. New format: bullets already opening with one or more linked PR/commit chips (`[#779](...) ...`).
 * 2. Legacy release posts (v0.8.0–v0.10.0): bullets ending with trailing parenthesized PR/commit links
 *    like `([#551](...), [#642](...)).` or `([#758](...) by [@user](...)).`, lifting the PR/commit links
 *    to the front while keeping any `by @user` or `closes #N` attribution cleanly in place.
 */
function formatAppendixListItem(li: HastNode) {
  if (!li.children?.length) return;
  // Tight markdown lists put inline nodes directly under `<li>`; loose lists wrap the first paragraph in `<p>`.
  const container = li.children.length === 1 && isEl(li.children[0], 'p') ? li.children[0] : li;
  const nodes = [...(container.children ?? [])];
  if (nodes.length === 0) return;

  // Case 1: already leads with one or more PR/commit links (e.g. `[`#779`](...)`).
  let leadEnd = 0;
  const leadChips: HastNode[] = [];
  while (leadEnd < nodes.length) {
    const cur = nodes[leadEnd];
    if (isWhitespace(cur)) {
      leadEnd++;
      continue;
    }
    if (isPrLink(cur)) {
      leadChips.push(toPrChip(cur!));
      leadEnd++;
      continue;
    }
    if (cur?.type === 'text' && /^[\s,;]+$/.test(cur.value ?? '') && leadChips.length > 0 && isPrLink(nodes[leadEnd + 1])) {
      leadEnd++;
      continue;
    }
    break;
  }

  if (leadChips.length > 0) {
    const rest = nodes.slice(leadEnd);
    if (rest[0]?.type === 'text') {
      rest[0] = { ...rest[0], value: (rest[0].value ?? '').replace(/^[\s\u00a0—–:-]+/, '') };
      if (!rest[0].value) rest.shift();
    }
    applyEntryColumns(li, container, leadChips, rest);
    return;
  }

  // Case 2: legacy trailing parenthesized PR/commit links at the end of the bullet.
  // Walk back past any trailing whitespace or single period to find the closing `)`.
  let endIdx = nodes.length - 1;
  while (endIdx >= 0 && isWhitespace(nodes[endIdx])) endIdx--;
  if (endIdx < 0) return;

  let trailingPunct = '';
  const tailNode = nodes[endIdx];
  if (tailNode?.type === 'text') {
    const trimmedEnd = (tailNode.value ?? '').trimEnd();
    const m = /\)\s*([.!?]?)$/.exec(trimmedEnd);
    if (!m) return;
    trailingPunct = m[1] ?? '';
  } else {
    return;
  }

  // Find the matching opening `(` in an earlier text node (without nesting).
  let openIdx = -1;
  let openPos = -1;
  for (let i = endIdx; i >= 0; i--) {
    const n = nodes[i];
    if (n?.type === 'text') {
      const val = n.value ?? '';
      const limit = i === endIdx ? val.lastIndexOf(')') : val.length;
      const pos = val.lastIndexOf('(', limit - 1);
      if (pos !== -1) {
        openIdx = i;
        openPos = pos;
        break;
      }
    }
  }
  if (openIdx === -1) return;

  // Slice out the interior of `(...)` and see if it contains PR/commit links.
  const beforeOpen = (nodes[openIdx]!.value ?? '').slice(0, openPos);
  const insideFirst = (nodes[openIdx]!.value ?? '').slice(openPos + 1);
  const closePos = (nodes[endIdx]!.value ?? '').lastIndexOf(')');

  const inside: HastNode[] = [];
  if (openIdx === endIdx) {
    // Only text inside parens, so no anchor link.
    return;
  }
  if (insideFirst) inside.push({ type: 'text', value: insideFirst });
  for (let i = openIdx + 1; i < endIdx; i++) inside.push(nodes[i]!);
  const insideLast = (nodes[endIdx]!.value ?? '').slice(0, closePos);
  if (insideLast) inside.push({ type: 'text', value: insideLast });

  const extracted: HastNode[] = [];
  const kept: HastNode[] = [];
  for (let i = 0; i < inside.length; i++) {
    const n = inside[i]!;
    if (isPrLink(n)) {
      extracted.push(toPrChip(n));
    } else {
      kept.push(n);
    }
  }
  if (extracted.length === 0) return;

  // Clean up leftover separators inside `kept` (e.g. `, `, `; `, leading `, ` before `by @user` or `closes #N`).
  const cleanedKept: HastNode[] = [];
  for (const n of kept) {
    if (n.type === 'text') {
      let v = n.value ?? '';
      if (cleanedKept.length === 0) v = v.replace(/^[\s,;]+/, '');
      if (v) cleanedKept.push({ type: 'text', value: v });
    } else {
      cleanedKept.push(n);
    }
  }
  while (cleanedKept.length > 0 && cleanedKept[cleanedKept.length - 1]!.type === 'text') {
    const last = cleanedKept[cleanedKept.length - 1]!;
    const v = (last.value ?? '').replace(/[\s,;]+$/, '');
    if (v) {
      cleanedKept[cleanedKept.length - 1] = { type: 'text', value: v };
      break;
    }
    cleanedKept.pop();
  }
  // Drop pure-separator leftovers with no real words or elements.
  const hasRealKept = cleanedKept.some((n) => n.type !== 'text' || /[a-z0-9]/i.test(n.value ?? ''));

  const rebuilt: HastNode[] = nodes.slice(0, openIdx);
  const trimmedBefore = beforeOpen.replace(/\s+$/, '');
  if (trimmedBefore) rebuilt.push({ type: 'text', value: trimmedBefore });

  if (hasRealKept) {
    rebuilt.push({ type: 'text', value: ' (' });
    rebuilt.push(...cleanedKept);
    rebuilt.push({ type: 'text', value: ')' + trailingPunct });
  } else if (trailingPunct) {
    // Avoid double punctuation like `..` if the text before `(` already ended with `.`.
    const lastText = rebuilt[rebuilt.length - 1]?.type === 'text' ? (rebuilt[rebuilt.length - 1]!.value ?? '') : '';
    if (!/[.!?]$/.test(lastText)) {
      rebuilt.push({ type: 'text', value: trailingPunct });
    }
  }

  applyEntryColumns(li, container, extracted, rebuilt);
}

function isPrOrIssueLink(node: HastNode | undefined): boolean {
  if (!isEl(node, 'a')) return false;
  const href = String(node.properties?.href ?? '');
  const label = textOf(node).trim();
  return PR_OR_ISSUE_HREF_RE.test(href) && PR_OR_COMMIT_TEXT_RE.test(label);
}

function isContributorHandleLink(node: HastNode | undefined): boolean {
  if (!isEl(node, 'a')) return false;
  const href = String(node.properties?.href ?? '');
  const label = textOf(node).trim();
  return GITHUB_PROFILE_HREF_RE.test(href) && label.startsWith('@');
}

function applyEntryColumns(li: HastNode, container: HastNode, chips: HastNode[], body: HastNode[]) {
  addClass(li, 'bl-entry-has-refs');
  const refs = makeEl('span', 'bl-entry-refs', chips);
  const text = makeEl('span', 'bl-entry-text', body);
  // PR/commit chips lead each list item inline so continuation lines wrap cleanly to the bullet's edge.
  container.children = [refs, { type: 'text', value: ' ' }, text];
}

/** Formats Contributors lists: real bullets, clean handle styling, and chipified PR/issue refs. */
function formatContributorsBody(nodes: HastNode[]) {
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i]!;
    if (isEl(n, 'p')) {
      const trimmed = textOf(n).trim();
      if (/^Full Changelog:/i.test(trimmed)) {
        addClass(n, 'bl-appendix-compare');
        continue;
      }
      // Label paragraphs directly preceding a list (e.g. "Pull requests:", "Issue reports:").
      let nextIdx = i + 1;
      while (nextIdx < nodes.length && isWhitespace(nodes[nextIdx])) nextIdx++;
      if (isEl(nodes[nextIdx], 'ul') && /:$/.test(trimmed) && trimmed.length <= 40) {
        addClass(n, 'bl-contrib-label');
        const lastChild = n.children?.[n.children.length - 1];
        if (lastChild?.type === 'text') {
          lastChild.value = (lastChild.value ?? '').replace(/:\s*$/, '');
        }
      }
    } else if (isEl(n, 'ul')) {
      for (const li of n.children ?? []) {
        if (!isEl(li, 'li') || !li.children?.length) continue;
        const container = li.children.length === 1 && isEl(li.children[0], 'p') ? li.children[0] : li;
        const children = container.children ?? [];
        const rewritten: HastNode[] = [];
        for (let j = 0; j < children.length; j++) {
          const child = children[j]!;
          if (isContributorHandleLink(child)) {
            addClass(child, 'bl-contrib-handle');
            rewritten.push(child);
            continue;
          }
          if (isPrOrIssueLink(child)) {
            rewritten.push(toPrChip(child));
            continue;
          }
          // Replace bare ` — ` between `@handle` and `#NNN` with a clean space when only refs follow.
          if (
            child.type === 'text' &&
            /^\s*[—–-]\s*$/.test(child.value ?? '') &&
            isContributorHandleLink(children[j - 1]) &&
            isPrOrIssueLink(children[j + 1])
          ) {
            rewritten.push({ type: 'text', value: ' ' });
            continue;
          }
          // Replace `, ` between adjacent `#NNN` chips with a thin space.
          if (
            child.type === 'text' &&
            /^\s*,\s*$/.test(child.value ?? '') &&
            isPrOrIssueLink(children[j - 1]) &&
            isPrOrIssueLink(children[j + 1])
          ) {
            rewritten.push({ type: 'text', value: ' ' });
            continue;
          }
          rewritten.push(child);
        }
        container.children = rewritten;
      }
    }
  }
}

function countListItems(nodes: HastNode[]): number {
  let count = 0;
  const walk = (n: HastNode) => {
    if (isEl(n, 'li')) count++;
    for (const c of n.children ?? []) walk(c);
  };
  for (const n of nodes) walk(n);
  return count;
}

function formatAllListItems(nodes: HastNode[]) {
  const walk = (n: HastNode) => {
    if (isEl(n, 'ul') || isEl(n, 'ol')) {
      for (const c of n.children ?? []) {
        if (isEl(c, 'li')) formatAppendixListItem(c);
      }
      return;
    }
    for (const c of n.children ?? []) walk(c);
  };
  for (const n of nodes) walk(n);
}

function chevronSvg(): HastNode {
  return {
    type: 'element',
    tagName: 'svg',
    properties: {
      className: ['bl-appendix-chevron'],
      viewBox: '0 0 16 16',
      fill: 'none',
      ariaHidden: 'true',
    },
    children: [
      {
        type: 'element',
        tagName: 'path',
        properties: { d: 'M4.25 6.25 8 10l3.75-3.75' },
        children: [],
      },
    ],
  };
}

type AppendixKind = 'upgrading' | 'changelog' | 'contributors';

function appendixKindOf(node: HastNode): AppendixKind | null {
  if (!isEl(node, 'h2')) return null;
  const label = textOf(node).trim();
  if (UPGRADING_RE.test(label)) return 'upgrading';
  if (CHANGELOG_RE.test(label)) return 'changelog';
  if (CONTRIBUTORS_RE.test(label)) return 'contributors';
  return null;
}

/**
 * Wraps the trailing `Upgrading`, `Changelog` / `All changes`, and `Contributors` sections of
 * release blog posts (`content/blog/*.mdx`) in a quieter appendix register:
 * - `Upgrading`: compact bordered card (open by default) with a quiet count badge.
 * - `Changelog` / `All changes`: collapsed `<details>` drawer with section/change counts.
 * - `Contributors`: compact endnotes footer strip.
 * - Every `Upgrading` and `Changelog` bullet leads with its linked inline-code PR/commit chip(s).
 *
 * Non-release blog posts and docs pages pass through untouched.
 */
export function rehypeReleaseAppendix() {
  return (tree: HastNode, file?: VFileLike) => {
    const filePath = (file?.path ?? file?.history?.[0] ?? '').replace(/\\/g, '/');
    if (!filePath.includes('/content/blog/') && !filePath.startsWith('content/blog/')) return;
    if (!tree.children?.length) return;

    const firstIdx = tree.children.findIndex((child) => appendixKindOf(child) !== null);
    if (firstIdx === -1) return;

    const mainNodes = tree.children.slice(0, firstIdx);
    const tailNodes = tree.children.slice(firstIdx);

    const sections: Array<{ kind: AppendixKind; heading: HastNode; body: HastNode[] }> = [];
    for (const node of tailNodes) {
      const kind = appendixKindOf(node);
      if (kind) {
        sections.push({ kind, heading: node, body: [] });
      } else if (sections.length > 0) {
        sections[sections.length - 1]!.body.push(node);
      } else {
        mainNodes.push(node);
      }
    }

    const renderedSections: HastNode[] = [];
    for (const sec of sections) {
      if (sec.kind === 'upgrading') {
        formatAllListItems(sec.body);
        const itemCount = countListItems(sec.body);
        const badgeText = itemCount === 1 ? '1 breaking change' : `${itemCount} breaking changes`;
        addClass(sec.heading, 'bl-appendix-h2');
        renderedSections.push(
          makeEl('section', ['bl-appendix-card', 'bl-upgrade-card'], [
            makeEl('div', 'bl-appendix-card-head', [
              sec.heading,
              ...(itemCount > 0 ? [makeEl('span', 'bl-appendix-count', [{ type: 'text', value: badgeText }])] : []),
            ]),
            makeEl('div', 'bl-appendix-card-body', sec.body),
          ]),
        );
      } else if (sec.kind === 'changelog') {
        // Pull any trailing `**Full Changelog:** ...` paragraph out of the collapsed drawer if it
        // lives at the very end of the Changelog section (when there is no Contributors section).
        let trailingCompare: HastNode | null = null;
        for (let i = sec.body.length - 1; i >= 0; i--) {
          const n = sec.body[i]!;
          if (isWhitespace(n)) continue;
          if (isEl(n, 'p') && /^Full Changelog:/i.test(textOf(n).trim())) {
            trailingCompare = sec.body.splice(i, 1)[0]!;
            addClass(trailingCompare, 'bl-appendix-compare');
          }
          break;
        }
        formatAllListItems(sec.body);
        const subCount = sec.body.filter((n) => isEl(n, 'h3')).length;
        const itemCount = countListItems(sec.body);
        const parts: string[] = [];
        if (subCount > 0) parts.push(`${subCount} ${subCount === 1 ? 'section' : 'sections'}`);
        if (itemCount > 0) parts.push(`${itemCount} ${itemCount === 1 ? 'change' : 'changes'}`);
        addClass(sec.heading, 'bl-appendix-h2', 'bl-appendix-drawer-h2');

        renderedSections.push(
          makeEl(
            'details',
            'bl-appendix-drawer',
            [
              makeEl('summary', 'bl-appendix-drawer-head', [
                makeEl('span', 'bl-appendix-drawer-title', [sec.heading]),
                makeEl('span', 'bl-appendix-drawer-meta', [
                  ...(parts.length ? [makeEl('span', 'bl-appendix-count', [{ type: 'text', value: parts.join(' · ') }])] : []),
                  chevronSvg(),
                ]),
              ]),
              makeEl('div', 'bl-appendix-drawer-body', sec.body),
            ],
            { dataAppendixDrawer: 'true' },
          ),
        );
        if (trailingCompare) {
          renderedSections.push(makeEl('div', 'bl-appendix-compare-wrap', [trailingCompare]));
        }
      } else {
        addClass(sec.heading, 'bl-appendix-h2', 'bl-appendix-contrib-h2');
        formatContributorsBody(sec.body);
        renderedSections.push(makeEl('section', 'bl-appendix-contrib', [sec.heading, ...sec.body]));
      }
    }

    tree.children = [...mainNodes, makeEl('div', 'bl-appendix', renderedSections)];
  };
}
