import type { ReactNode } from 'react';
import { Link } from 'darjeeling/components';
import site from '@/docs.config';
import type { Post } from '@/lib/blog';
import { renderInlineCode } from '@/lib/inline-code';
import { BlogToc, BlogTocMobile, type BlogTocItem } from './blog-toc';
import { Foot, Nav } from './home-chrome';
import './blog-post.css';

const blogUrl = '/blog';

/** Left arrow matching Darjeeling's pager stroke geometry (`viewBox="0 0 16 16"`). */
function BackArrow() {
  return (
    <svg className="bl-back-arrow" viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <path d="M13.5 8h-11M7 3.5 2.5 8 7 12.5" />
    </svg>
  );
}

/** Subtle north-east arrow beside external GitHub release links. */
function ExternalArrow() {
  return (
    <svg className="bl-release-ext" viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <path d="M5.5 4.5h6v6M11.5 4.5l-7 7" />
    </svg>
  );
}

/**
 * A blog post under the site's top bar and footer: no docs sidebar on the left, a balanced reading
 * column in the center (`#nd-page` + `.prose`), an editorial header with author byline and optional
 * GitHub release link, and a sticky right-hand table of contents when the post has at least two
 * headings.
 */
export function BlogPostView({
  post,
  toc,
  stars,
  children,
}: {
  post: Post;
  toc: readonly BlogTocItem[];
  stars?: number;
  children: ReactNode;
}) {
  const hasToc = toc.length >= 2;
  const author = site.author;

  return (
    <div className="ml rh bl bl-post">
      <Nav stars={stars} />
      <div className={hasToc ? 'bl-post-shell bl-post-has-toc' : 'bl-post-shell'}>
        <main className="bl-post-main">
          <article id="nd-page" className="bl-post-article">
            <header className="bl-post-head">
              <Link className="bl-back" href={blogUrl}>
                <BackArrow />
                <span>Blog</span>
              </Link>
              <h1>{renderInlineCode(post.title)}</h1>
              <div className="bl-byline">
                {author ? (
                  <a className="bl-author" href={author.url} rel="noreferrer noopener" target="_blank">
                    <span className="bl-avatar" aria-hidden="true">
                      <img src="/author-colin.png" alt="" width={28} height={28} />
                    </span>
                    <span className="bl-author-name">{author.name}</span>
                  </a>
                ) : null}
                {post.draft ? (
                  <>
                    {author ? (
                      <span className="bl-byline-sep" aria-hidden="true">
                        ·
                      </span>
                    ) : null}
                    <span className="bl-post-draft">Draft</span>
                  </>
                ) : null}
                {post.release ? (
                  <>
                    {author ? (
                      <span className="bl-byline-sep" aria-hidden="true">
                        ·
                      </span>
                    ) : null}
                    <a className="bl-release-link" href={post.release.url} rel="noreferrer noopener" target="_blank">
                      <span className="bl-release-tag">{post.release.tag}</span>
                      <span className="bl-release-label">on GitHub</span>
                      <ExternalArrow />
                    </a>
                  </>
                ) : null}
              </div>
            </header>
            {hasToc ? <BlogTocMobile items={toc} /> : null}
            <div className="prose">{children}</div>
            <footer className="bl-post-foot">
              <Link className="bl-back" href={blogUrl}>
                <BackArrow />
                <span>All posts</span>
              </Link>
            </footer>
          </article>
        </main>
        {hasToc ? <BlogToc items={toc} /> : null}
      </div>
      <Foot />
    </div>
  );
}
