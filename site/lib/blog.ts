import { blog } from 'collections/server';
import { githubUrl } from '@/lib/layout.shared';

/** The blog's address. */
export const blogUrl = '/blog';

/** Draft posts render in dev or when `REYLO_SHOW_DRAFTS=1` is set; production builds omit them. */
const includeDrafts = import.meta.env.DEV || process.env.REYLO_SHOW_DRAFTS === '1';

/** A post as its page and the blog's list show it. */
export interface Post {
  /** Its address under /blog, its file's name. */
  slug: string;
  /** Its file in content/blog. */
  path: string;
  title: string;
  description: string;
  /** Its date as the frontmatter writes it, YYYY-MM-DD. */
  date: string;
  /** Its date as a reader reads it: November 21, 2026. */
  shown: string;
  /** True when the post carries `draft: true` in frontmatter (omitted from production builds). */
  draft?: boolean;
  /** A release's post: its GitHub release, which lists every change. */
  release?: { tag: string; url: string };
}

// The posts of content/blog, newest first. Read at build time only, by the routes' loaders; the
// browser loads each post's content itself (lib/blog-content.ts).
export const posts: Post[] = blog
  .map((entry) => ({
    slug: entry.info.path.replace(/\.mdx?$/, ''),
    path: entry.info.path,
    title: entry.title,
    description: entry.description,
    date: entry.date,
    shown: new Date(`${entry.date}T00:00:00Z`).toLocaleDateString('en-US', { year: 'numeric', month: 'long', day: 'numeric', timeZone: 'UTC' }),
    draft: entry.draft ? true : undefined,
    release: entry.release ? { tag: entry.release, url: `${githubUrl}/releases/tag/${entry.release}` } : undefined,
  }))
  .filter((post) => includeDrafts || !post.draft)
  .sort((a, b) => b.date.localeCompare(a.date) || b.slug.localeCompare(a.slug));
