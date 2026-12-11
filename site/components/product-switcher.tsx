'use client';

import { Link } from 'darjeeling/components';
import { useEffect, useRef, useState } from 'react';
import { wordmark } from './wordmark';

export type DocsProduct = 'reylo' | 'migrate';

const PRODUCTS: readonly { id: DocsProduct; name: string; subtitle: string; href: string }[] = [
  { id: 'reylo', name: 'Reylo', subtitle: 'Typed SQL queries', href: '/docs' },
  { id: 'migrate', name: 'Reylo Migrate', subtitle: 'SQL-first migration tool', href: '/docs/migrate' },
];

function ProductIcon({ id }: { id: DocsProduct }) {
  if (id === 'reylo') {
    return (
      <span className="reylo-switcher-tile" aria-hidden="true">
        <svg viewBox="0 0 400 236" width="16" height="10" fill="currentColor">
          <path d={wordmark.mark} />
        </svg>
      </span>
    );
  }
  return (
    <span className="reylo-switcher-tile is-migrate" aria-hidden="true">
      <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
        <path d="M12 3 3 7.5 12 12l9-4.5Z" />
        <path d="M3 12l9 4.5 9-4.5" />
        <path d="M3 16.5 12 21l9-4.5" />
      </svg>
    </span>
  );
}

function ChevronsIcon() {
  return (
    <svg className="reylo-switcher-chevrons" viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="m7 15 5 5 5-5" />
      <path d="m7 9 5-5 5 5" />
    </svg>
  );
}

function CheckIcon() {
  return (
    <svg className="reylo-switcher-check" viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M20 6 9 17l-5-5" />
    </svg>
  );
}

/**
 * Top-left docs switcher between Reylo and Reylo Migrate (Fumadocs root-toggle style).
 * Sits inside Darjeeling's `PageList.header` slot directly under the brand wordmark.
 */
export function ProductSwitcher({ active }: { active: DocsProduct }) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const current = PRODUCTS.find((p) => p.id === active) ?? PRODUCTS[0]!;

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    addEventListener('pointerdown', onPointerDown, true);
    addEventListener('keydown', onKeyDown);
    return () => {
      removeEventListener('pointerdown', onPointerDown, true);
      removeEventListener('keydown', onKeyDown);
    };
  }, [open]);

  return (
    <div ref={rootRef} className="reylo-switcher">
      <button
        ref={triggerRef}
        type="button"
        className="reylo-switcher-trigger"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`Documentation: ${current.name}. Switch product`}
        onClick={() => setOpen((v) => !v)}
      >
        <ProductIcon id={current.id} />
        <span className="reylo-switcher-meta">
          <span className="reylo-switcher-title">{current.name}</span>
          <span className="reylo-switcher-sub">{current.subtitle}</span>
        </span>
        <ChevronsIcon />
      </button>
      {open ? (
        <div className="reylo-switcher-menu" role="menu" aria-label="Switch documentation">
          {PRODUCTS.map((p) => {
            const selected = p.id === current.id;
            return (
              <Link
                key={p.id}
                href={p.href}
                role="menuitemradio"
                aria-checked={selected}
                className="reylo-switcher-option"
                data-active={selected ? '' : undefined}
                onClick={() => setOpen(false)}
              >
                <ProductIcon id={p.id} />
                <span className="reylo-switcher-meta">
                  <span className="reylo-switcher-title">{p.name}</span>
                  <span className="reylo-switcher-sub">{p.subtitle}</span>
                </span>
                <CheckIcon />
              </Link>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}
