import { languageOfFile, type LanguageName } from './languages.ts';
import type { Attribute, MdNode } from './remark-mapper.ts';

/*
 * Code tabs that are one example in each language, as the intro's TypeScript | Rust: consecutive
 * blocks with a `tab` named for the language (or for a file, whose language names it), the first
 * marked `tab-group="language"`, which Darjeeling's remarkCodeTab has made one CodeBlockTabs element.
 * Its tabs take as values the language each is written in (lib/languages.ts), so the group is the same
 * `language` group as the inference cards' switch: a choice in either switches both, on every page,
 * and holds across visits. A block whose language Twoslash doesn't run carries its completion list
 * on its fence, `completion="name: type, …"`, which opens at the end of its last line
 * (components/completion.tsx): a `<Completion>` around the block would part it from its tabs.
 */

const GROUP = 'language';
/** Every language a tab may be named for, whether or not the docs show it. */
const NAMES: readonly string[] = ['TypeScript', 'Rust'] satisfies readonly LanguageName[];

const attr = (node: MdNode, name: string) => node.attributes?.find((a) => a.type === 'mdxJsxAttribute' && a.name === name);
const attribute = (name: string, value: string): Attribute => ({ type: 'mdxJsxAttribute', name, value });

/** The file name's language, or an error naming the tab. */
function language(file: unknown, at: MdNode): string {
  const name = typeof file === 'string' ? (NAMES.includes(file as LanguageName) ? file : languageOfFile(file)) : undefined;
  if (!name) throw new Error(`line ${at.position?.start.line ?? '?'}: the code tab "${String(file)}" is in a tab-group="${GROUP}" group, but its name is a file of no language lib/languages.ts lists.`);
  return name;
}

/** Every node of the tree, each with its parent, depth first. */
function* nodes(node: MdNode, parent?: MdNode): Generator<[MdNode, MdNode | undefined]> {
  yield [node, parent];
  for (const child of node.children ?? []) yield* nodes(child, node);
}

export function remarkLanguageTabs() {
  return (tree: MdNode) => {
    for (const [node, parent] of [...nodes(tree)]) {
      if (node.type === 'mdxJsxFlowElement' && node.name === 'CodeBlockTabs' && attr(node, 'groupId')?.value === GROUP) {
        const defaultValue = attr(node, 'defaultValue');
        if (defaultValue) defaultValue.value = language(defaultValue.value, node);
        for (const child of node.children ?? []) {
          if (child.name === 'CodeBlockTab') {
            const value = attr(child, 'value')!;
            value.value = language(value.value, child);
          } else if (child.name === 'CodeBlockTabsList') {
            for (const trigger of child.children ?? []) {
              const value = attr(trigger, 'value');
              if (value) value.value = language(value.value, trigger);
            }
          }
        }
      }
      const match = node.type === 'code' ? /(?:^|\s)completion="([^"]*)"/.exec(node.meta ?? '') : null;
      if (match && parent) {
        node.meta = (node.meta ?? '').replace(match[0], '').trim();
        const last = String(node.value ?? '').replace(/\n$/, '').split('\n').at(-1) ?? '';
        const at = parent.children!.indexOf(node);
        parent.children![at] = { type: 'mdxJsxFlowElement', name: 'Completion', attributes: [attribute('items', match[1]!), attribute('at', String(last.length))], children: [node] };
      }
    }
  };
}
