import { SHOW_BLOOD, SHOW_GO, SHOW_RUST } from './languages.ts';

/** The page that is Rust's alone. The site always builds it, at /docs/rust; while SHOW_RUST is off it is unlisted. */
export const RUST_PAGE = 'rust.mdx';

/** The page that is Go's alone. The site always builds it, at /docs/go; while SHOW_GO is off it is unlisted. */
export const GO_PAGE = 'go.mdx';

/** The page that is Blood's alone. The site always builds it, at /docs/blood; while SHOW_BLOOD is off it is unlisted. */
export const BLOOD_PAGE = 'blood.mdx';

/** Whether a file of content/docs is a page the site builds: every one, the Rust, Go and Blood pages included. */
export const builtPage = (name: string) => name.endsWith('.mdx');

/**
 * Whether a page is unlisted: reachable at its address, but in no list of pages (the sidebar, the
 * pager, the sitemap, /llms.txt) and marked for search engines not to index. The Rust, Go and
 * Blood pages, while their flags are off.
 */
export const unlistedPage = (slug: string) =>
  (!SHOW_RUST && `${slug}.mdx` === RUST_PAGE) || (!SHOW_GO && `${slug}.mdx` === GO_PAGE) || (!SHOW_BLOOD && `${slug}.mdx` === BLOOD_PAGE);

/** What `<tag>…</tag>` wraps: whole lines, the tags on lines of their own, or a phrase inside a line. */
const wrapped = (tag: string) => [new RegExp(`^<${tag}>\\n[\\s\\S]*?\\n</${tag}>\\n`, 'gm'), new RegExp(`<${tag}>.*?</${tag}>`, 'g')] as const;

/** The tags alone, a tag on a line of its own with its line. */
const tags = (tag: string) => [new RegExp(`^</?${tag}>\\n`, 'gm'), new RegExp(`</?${tag}>`, 'g')] as const;

/**
 * A file of content/ with its Rust content kept or left out, as builtContent reads it first
 * (lib/built-content.ts). `<Rust>…</Rust>` wraps what the docs say only while they show Rust, and `<NoRust>…</NoRust>` what they say only while they don't (lib/languages.ts),
 * whether a phrase inside a line, as in the frontmatter, or whole blocks between tags on lines of
 * their own. The one left out goes with its tags, and the other keeps its content without them, so
 * that MDX never sees either tag, and a code tab inside one joins the tabs around it. While the docs
 * leave Rust out, each `<LanguagePanel value="Rust">` goes too.
 */
export function rustContent(source: string): string {
  const [shown, hidden] = SHOW_RUST ? ['Rust', 'NoRust'] : ['NoRust', 'Rust'];
  let out = source;
  for (const pattern of wrapped(hidden)) out = out.replace(pattern, '');
  for (const pattern of tags(shown)) out = out.replace(pattern, '');
  if (!SHOW_RUST) out = out.replace(/^<LanguagePanel value="Rust"(?: \/>|>\n[\s\S]*?\n<\/LanguagePanel>)\n/gm, '');
  return out;
}
