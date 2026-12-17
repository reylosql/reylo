'use client';

import { Link } from 'darjeeling/components';
import { useEffect, useRef, useState } from 'react';
import type { DocsProduct } from '@/lib/layout.shared';
import { wordmark } from './wordmark';

export type { DocsProduct };

const PRODUCTS: readonly { id: DocsProduct; name: string; subtitle: string; href: string }[] = [
  { id: 'reylo', name: 'Reylo', subtitle: 'Typed SQL queries', href: '/docs' },
  { id: 'migrate', name: 'Reylo Migrate', subtitle: 'SQL-first migration tool', href: '/docs/migrate' },
];

// Stacked-hexagon marks for Reylo Migrate: dark mode uses 10.5u equal-gap slabs,
// while light mode uses bolder 14.8u slabs so bright-background halation doesn't thin the 45° wings.
export const MIGRATE_MARK_DARK =
  'M88.16 27.66A2.6 2.6 0 0 1 88.16 31.34L70.76 48.74A2.6 2.6 0 0 1 68.92 49.5L31.08 49.5A2.6 2.6 0 0 1 29.24 48.74L11.84 31.34A2.6 2.6 0 0 1 11.84 27.66L29.24 10.26A2.6 2.6 0 0 1 31.08 9.5L68.92 9.5A2.6 2.6 0 0 1 70.76 10.26ZM10 44.23A1.96 1.96 0 0 1 13.34 42.84L29.3 58.8A2.4 2.4 0 0 0 30.99 59.5L69.01 59.5A2.4 2.4 0 0 0 70.7 58.8L86.66 42.84A1.96 1.96 0 0 1 90 44.23L90 49.01A2.4 2.4 0 0 1 89.3 50.7L70.7 69.3A2.4 2.4 0 0 1 69.01 70L30.99 70A2.4 2.4 0 0 1 29.3 69.3L10.7 50.7A2.4 2.4 0 0 1 10 49.01ZM10 64.72A1.96 1.96 0 0 1 13.34 63.34L29.3 79.3A2.4 2.4 0 0 0 30.99 80L69.01 80A2.4 2.4 0 0 0 70.7 79.3L86.66 63.34A1.96 1.96 0 0 1 90 64.72L90 69.51A2.4 2.4 0 0 1 89.3 71.2L70.7 89.8A2.4 2.4 0 0 1 69.01 90.5L30.99 90.5A2.4 2.4 0 0 1 29.3 89.8L10.7 71.2A2.4 2.4 0 0 1 10 69.51Z';
export const MIGRATE_MARK_LIGHT =
  'M87.95 25.1A2.6 2.6 0 0 1 87.95 28.9L70.75 44.9A2.6 2.6 0 0 1 68.98 45.6L31.02 45.6A2.6 2.6 0 0 1 29.25 44.9L12.05 28.9A2.6 2.6 0 0 1 12.05 25.1L29.25 9.1A2.6 2.6 0 0 1 31.02 8.4L68.98 8.4A2.6 2.6 0 0 1 70.75 9.1ZM10 40.71A2.4 2.4 0 0 1 14.03 38.95L29.31 53.16A2.4 2.4 0 0 0 30.94 53.8L69.06 53.8A2.4 2.4 0 0 0 70.69 53.16L85.97 38.95A2.4 2.4 0 0 1 90 40.71L90 48.95A2.4 2.4 0 0 1 89.23 50.71L70.69 67.96A2.4 2.4 0 0 1 69.06 68.6L30.94 68.6A2.4 2.4 0 0 1 29.31 67.96L10.77 50.71A2.4 2.4 0 0 1 10 48.95ZM10 63.71A2.4 2.4 0 0 1 14.03 61.95L29.31 76.16A2.4 2.4 0 0 0 30.94 76.8L69.06 76.8A2.4 2.4 0 0 0 70.69 76.16L85.97 61.95A2.4 2.4 0 0 1 90 63.71L90 71.95A2.4 2.4 0 0 1 89.23 73.71L70.69 90.96A2.4 2.4 0 0 1 69.06 91.6L30.94 91.6A2.4 2.4 0 0 1 29.31 90.96L10.77 73.71A2.4 2.4 0 0 1 10 71.95Z';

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
    <span className="reylo-switcher-tile" aria-hidden="true">
      <svg viewBox="0 0 100 100" width="17" height="17" fill="currentColor">
        <path className="reylo-migrate-mark-light" d={MIGRATE_MARK_LIGHT} />
        <path className="reylo-migrate-mark-dark" d={MIGRATE_MARK_DARK} />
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
