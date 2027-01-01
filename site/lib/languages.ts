/**
 * Whether the docs show Rust: its page (content/docs/rust.mdx), every `<Rust>` passage and Rust
 * panel of the other pages, and the Rust types on the inference cards. While it is off, the Rust
 * content stays in the pages, and lib/rust-content.ts leaves it out of the build.
 */
export const SHOW_RUST = true;

/**
 * Whether the docs show Go: its page (content/docs/go.mdx) and its sidebar entry. While it is off,
 * the page is still built at /docs/go, unlisted (lib/rust-content.ts).
 */
export const SHOW_GO = false;

/**
 * Whether the docs show Blood: its page (content/docs/blood.mdx) and its sidebar entry. While it is
 * off, the page is still built at /docs/blood, unlisted (lib/rust-content.ts).
 */
export const SHOW_BLOOD = false;

/** Every language the docs are written for. */
export type LanguageName = 'TypeScript' | 'Rust';

/**
 * The languages an inference card shows its types in, in their order: every language choice on the page is one.
 * The type descriptor, Reylo Type Defs, is an internal representation for now, so no card or table offers it.
 * With one language, no switch is drawn.
 */
export const LANGUAGES: readonly LanguageName[] = SHOW_RUST ? ['TypeScript', 'Rust'] : ['TypeScript'];

/**
 * Each language's file extensions, by which a code tab named for a file (`main.ts`, `main.rs`) in a
 * group marked `tab-group="language"` joins the page's one language choice (lib/language-tabs.ts),
 * and the file the homepage's windows name (components/home-landing.tsx). A new language adds its
 * name above and its entry here.
 */
export const LANGUAGE_FILES: Record<LanguageName, { extensions: readonly string[]; main: string; install: string }> = {
  TypeScript: { extensions: ['.ts', '.tsx', '.mts', '.cts'], main: 'main.ts', install: 'npm i reylo' },
  Rust: { extensions: ['.rs'], main: 'main.rs', install: 'cargo add reylo' },
};

/** The language a file is written in, by its extension, or undefined for a file of none of them. */
export const languageOfFile = (file: string): LanguageName | undefined =>
  (Object.keys(LANGUAGE_FILES) as LanguageName[]).find((language) => LANGUAGE_FILES[language].extensions.some((ext) => file.endsWith(ext)));
