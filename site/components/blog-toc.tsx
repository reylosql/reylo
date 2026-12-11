'use client';
import { Fragment, type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react';

export type BlogTocItem = {
  title: ReactNode;
  url: string;
  depth: number;
  appendix?: boolean;
};

/** If a hash targets a heading inside a collapsed changelog `<details>`, open it before scrolling. */
function openDrawerForHash(url: string) {
  const id = url.startsWith('#') ? url.slice(1) : url;
  if (!id) return;
  const target = document.getElementById(id);
  const drawer = target?.closest<HTMLDetailsElement>('details[data-appendix-drawer]');
  if (drawer && !drawer.open) drawer.open = true;
}

/** Lucide's text-align-start, matching Darjeeling's docs TOC header. */
function TocIcon({ className }: { className?: string }) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      width="16"
      height="16"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden="true"
    >
      <path d="M21 5H3" />
      <path d="M15 12H3" />
      <path d="M17 19H3" />
    </svg>
  );
}

function ChevronIcon({ open }: { open: boolean }) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      width="16"
      height="16"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={open ? 'bl-toc-chevron bl-toc-chevron-open' : 'bl-toc-chevron'}
      aria-hidden="true"
    >
      <path d="m6 9 6 6 6-6" />
    </svg>
  );
}

/** Where the stepped vertical line runs for each heading depth, and where its label starts. */
const lineOffset = (depth: number) => (depth <= 2 ? 8 : 20);
const itemOffset = (depth: number) => (depth <= 2 ? 20 : 32);

const idOf = (url: string) => (url.startsWith('#') ? url.slice(1) : null);

/**
 * Scroll-spy for blog post headings: tracks the section currently being read. Picks the last
 * heading whose top is within the reading threshold, falls back to the first heading near the top
 * of the article, and selects the last heading once the reader reaches the bottom of the page.
 */
function useActiveId(items: readonly BlogTocItem[]): string | null {
  const ids = useMemo(() => items.map((item) => idOf(item.url)).filter((id): id is string => id !== null), [items]);
  const [activeId, setActiveId] = useState<string | null>(() => ids[0] ?? null);

  useEffect(() => {
    if (ids.length === 0) {
      setActiveId(null);
      return;
    }

    let raf = 0;
    const threshold = 128;

    const update = () => {
      raf = 0;
      const atBottom = window.innerHeight + window.scrollY >= document.documentElement.scrollHeight - 4;
      if (atBottom) {
        setActiveId(ids[ids.length - 1] ?? null);
        return;
      }
      let current = ids[0] ?? null;
      for (const id of ids) {
        const el = document.getElementById(id);
        if (!el) continue;
        if (el.getBoundingClientRect().top <= threshold) current = id;
        else break;
      }
      setActiveId(current);
    };

    const schedule = () => {
      if (!raf) raf = window.requestAnimationFrame(update);
    };

    update();
    openDrawerForHash(window.location.hash);
    const onHash = () => {
      openDrawerForHash(window.location.hash);
      schedule();
    };
    window.addEventListener('scroll', schedule, { passive: true });
    window.addEventListener('resize', schedule, { passive: true });
    window.addEventListener('hashchange', onHash);
    return () => {
      if (raf) window.cancelAnimationFrame(raf);
      window.removeEventListener('scroll', schedule);
      window.removeEventListener('resize', schedule);
      window.removeEventListener('hashchange', onHash);
    };
  }, [ids]);

  return activeId;
}

type TrackGeometry = {
  width: number;
  height: number;
  d: string;
  positions: Map<string, [top: number, bottom: number]>;
};

/**
 * Sticky right-hand table of contents for blog posts (`toc.length >= 2`), matching Darjeeling's
 * stepped vertical rail and accent active indicator.
 */
export function BlogToc({ items }: { items: readonly BlogTocItem[] }) {
  const activeId = useActiveId(items);
  const railRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const [track, setTrack] = useState<TrackGeometry | null>(null);

  const measure = useCallback(() => {
    const container = listRef.current;
    if (!container || container.clientHeight === 0 || items.length === 0) {
      setTrack(null);
      return;
    }
    let width = 0;
    let height = 0;
    let d = '';
    const raw: [top: number, bottom: number, x: number][] = [];
    const positions = new Map<string, [number, number]>();

    for (let index = 0; index < items.length; index++) {
      const item = items[index]!;
      const id = idOf(item.url);
      if (!id) continue;
      const el = container.querySelector<HTMLAnchorElement>(`a[href="${CSS.escape(item.url)}"]`);
      if (!el) continue;
      const styles = getComputedStyle(el);
      const x = lineOffset(item.depth) + 0.5;
      const top = el.offsetTop + parseFloat(styles.paddingTop);
      const bottom = el.offsetTop + el.clientHeight - parseFloat(styles.paddingBottom);
      const firstAppendix = Boolean(item.appendix) && index > 0 && !items[index - 1]?.appendix;
      width = Math.max(x + 8, width);
      height = Math.max(height, bottom);
      if (raw.length === 0 || firstAppendix) {
        d += ` M${x} ${top} L${x} ${bottom}`;
      } else {
        const [, upperBottom, upperX] = raw[raw.length - 1]!;
        d += ` L ${upperX} ${upperBottom} ${x} ${top} L${x} ${bottom}`;
      }
      raw.push([top, bottom, x]);
      positions.set(id, [top, bottom]);
    }
    setTrack({ width, height, d, positions });
  }, [items]);

  useEffect(() => {
    const container = listRef.current;
    if (!container) return;
    const observer = new ResizeObserver(measure);
    observer.observe(container);
    measure();
    return () => observer.disconnect();
  }, [measure]);

  // Keep the active link inside the sticky rail's viewport when a long post has many headings.
  useEffect(() => {
    const rail = railRef.current;
    const list = listRef.current;
    if (!rail || !list || !activeId || rail.scrollHeight <= rail.clientHeight) return;
    const activeEl = list.querySelector<HTMLAnchorElement>('a[data-active="true"]');
    if (!activeEl) return;
    const margin = 48;
    const box = rail.getBoundingClientRect();
    const rect = activeEl.getBoundingClientRect();
    if (rect.bottom > box.bottom - margin) {
      rail.scrollBy({ top: rect.bottom - box.bottom + margin, behavior: 'smooth' });
    } else if (rect.top < box.top + margin) {
      rail.scrollBy({ top: rect.top - box.top - margin, behavior: 'smooth' });
    }
  }, [activeId]);

  const activeRange = activeId ? track?.positions.get(activeId) : undefined;

  return (
    <aside className="bl-toc" aria-label="On this page">
      <div className="bl-toc-inner" ref={railRef}>
        <div className="bl-toc-title">
          <TocIcon className="bl-toc-icon" />
          <span>On this page</span>
        </div>
        <nav className="bl-toc-nav" aria-label="Table of contents">
          <div className="bl-toc-list" ref={listRef}>
            {track && activeRange ? (
              <svg
                xmlns="http://www.w3.org/2000/svg"
                viewBox={`0 0 ${track.width} ${track.height}`}
                className="bl-toc-thumb"
                aria-hidden="true"
                style={{
                  width: track.width,
                  height: track.height,
                  clipPath: `polygon(0 ${activeRange[0]}px, 100% ${activeRange[0]}px, 100% ${activeRange[1]}px, 0 ${activeRange[1]}px)`,
                }}
              >
                <path d={track.d} strokeWidth="1.5" fill="none" />
              </svg>
            ) : null}
            {items.map((item, index) => {
              const id = idOf(item.url);
              const first = index === 0;
              const last = index === items.length - 1;
              const firstAppendix = Boolean(item.appendix) && index > 0 && !items[index - 1]?.appendix;
              const nextIsFirstAppendix = !last && Boolean(items[index + 1]?.appendix) && !item.appendix;
              const l1 = lineOffset(item.depth);
              const l0 = first || firstAppendix ? l1 : lineOffset(items[index - 1]!.depth);
              const l2 = last || nextIsFirstAppendix ? l1 : lineOffset(items[index + 1]!.depth);
              const bend = `M ${l0 + 0.5} 0 L ${l0 + 0.5} 0 ${l1 + 0.5} 12`;
              const isActive = id !== null && id === activeId;
              return (
                <Fragment key={item.url}>
                  {firstAppendix ? (
                    <div className="bl-toc-appendix-sep" aria-hidden="true">
                      <svg
                        xmlns="http://www.w3.org/2000/svg"
                        width={l1 + 9}
                        height="22"
                        viewBox={`0 0 ${l1 + 9} 22`}
                      >
                        <circle cx={l1 + 0.5} cy="11" r="2.75" />
                      </svg>
                    </div>
                  ) : null}
                  <a
                    href={item.url}
                    onClick={() => openDrawerForHash(item.url)}
                    data-active={isActive ? 'true' : undefined}
                    className={[
                      'bl-toc-item',
                      first && 'bl-toc-item-first',
                      last && 'bl-toc-item-last',
                      item.appendix && 'bl-toc-item-appendix',
                      firstAppendix && 'bl-toc-item-appendix-start',
                    ]
                      .filter(Boolean)
                      .join(' ')}
                    style={{ paddingInlineStart: itemOffset(item.depth) }}
                  >
                    <svg
                      xmlns="http://www.w3.org/2000/svg"
                      className={l1 !== l2 ? 'bl-toc-rail bl-toc-rail-step' : 'bl-toc-rail'}
                      style={{ width: Math.max(l0, l1) + 9 }}
                      aria-hidden="true"
                    >
                      {!firstAppendix && l0 !== l1 ? <path d={bend} strokeWidth="1" fill="none" /> : null}
                      <line
                        x1={l1 + 0.5}
                        y1={firstAppendix ? '0' : l0 === l1 ? '6' : '12'}
                        x2={l1 + 0.5}
                        y2="100%"
                        strokeWidth="1"
                      />
                    </svg>
                    {item.title}
                  </a>
                </Fragment>
              );
            })}
          </div>
        </nav>
      </div>
    </aside>
  );
}

/**
 * Compact collapsible "On this page" disclosure for viewports narrower than 1024px, sitting cleanly
 * between the post header and opening paragraph without stealing sticky viewport height on mobile.
 */
export function BlogTocMobile({ items }: { items: readonly BlogTocItem[] }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="bl-toc-mobile">
      <button
        type="button"
        className="bl-toc-mobile-trigger"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
      >
        <span className="bl-toc-mobile-label">
          <TocIcon className="bl-toc-icon" />
          <span>On this page</span>
        </span>
        <ChevronIcon open={open} />
      </button>
      {open ? (
        <nav className="bl-toc-mobile-panel" aria-label="On this page">
          <ul className="bl-toc-mobile-list">
            {items.map((item, index) => {
              const firstAppendix = Boolean(item.appendix) && (index === 0 || !items[index - 1]?.appendix);
              return (
                <li
                  key={item.url}
                  className={[
                    item.depth > 2 && 'bl-toc-mobile-sub',
                    item.appendix && 'bl-toc-mobile-appendix',
                    firstAppendix && 'bl-toc-mobile-appendix-start',
                  ]
                    .filter(Boolean)
                    .join(' ') || undefined}
                >
                  <a
                    href={item.url}
                    onClick={() => {
                      openDrawerForHash(item.url);
                      setOpen(false);
                    }}
                  >
                    {item.title}
                  </a>
                </li>
              );
            })}
          </ul>
        </nav>
      ) : null}
    </div>
  );
}
