import { use, useMemo } from 'react';
import type { Route } from 'darjeeling/route';
import { ogCardHash } from 'darjeeling/page.server';
import { BlogPostView } from '@/components/blog-post';
import { getMDXComponents } from '@/components/mdx';
import { blogUrl, posts } from '@/lib/blog';
import { loadPost } from '@/lib/blog-content';
import { blogMeta } from '@/lib/blog-meta';
import { stripInlineCode } from '@/lib/inline-code';
import { docsTitle, siteUrl } from '@/lib/layout.shared';
import { fetchStars } from '@/lib/stars';

/** Run at build time, when each post is rendered to a file (vite.config.ts): the post, without its content, which the component loads itself (lib/blog-content.ts), its link preview (app/routes/blog-og.ts), and the GitHub star count for the top bar. */
export async function loader({ params }: Route.LoaderArgs) {
  const post = posts.find((p) => p.slug === params.slug);
  if (!post) throw new Response('Not found', { status: 404 });
  return {
    post,
    image: `${siteUrl}/og/blog/${post.slug}.png?${await ogCardHash(stripInlineCode(post.title))}`,
    stars: await fetchStars(),
  };
}

export function meta({ loaderData }: Route.MetaArgs<typeof loader>): Route.MetaDescriptors {
  if (!loaderData) return [];
  const { post, image } = loaderData;
  const plainTitle = stripInlineCode(post.title);
  return blogMeta({ title: docsTitle(plainTitle), description: post.description, path: `${blogUrl}/${post.slug}`, image, alt: `Reylo: ${plainTitle}`, type: 'article', noindex: post.draft });
}

/** A post is the same tree on every render of its route, as a docs page is (app/routes/page.tsx), so a jump to one of its headings is the browser's own. */
export default function BlogPost({ loaderData }: Route.ComponentProps<typeof loader>) {
  return useMemo(() => <PostContent loaderData={loaderData} />, [loaderData]);
}

const APPENDIX_TOC_HASH_RE = /^#(?:upgrading\b|upgrading-|changelog$|all-changes$|contributors$)/i;

/** A post under the site's top bar and footer, with an author byline and right-hand table of contents. */
function PostContent({ loaderData }: Pick<Route.ComponentProps<typeof loader>, 'loaderData'>) {
  const { post, stars } = loaderData;
  const file = use(loadPost(post.path));
  const rawToc = file.toc.filter((item) => item.depth <= 3);
  // On release posts, fold sub-headings under Upgrading / Changelog / Contributors out of the TOC
  // and mark those trailing top-level sections as a quieter appendix group.
  let inAppendix = false;
  const toc = [];
  for (const item of rawToc) {
    if (item.depth === 2 && APPENDIX_TOC_HASH_RE.test(item.url)) {
      inAppendix = true;
      toc.push({ ...item, appendix: true });
      continue;
    }
    if (inAppendix) {
      if (item.depth === 2) toc.push({ ...item, appendix: true });
      continue;
    }
    toc.push(item);
  }
  return (
    <BlogPostView post={post} toc={toc.length < 2 ? [] : toc} stars={stars}>
      <file.default components={getMDXComponents()} />
    </BlogPostView>
  );
}
