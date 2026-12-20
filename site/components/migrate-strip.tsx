import { Link } from 'darjeeling/components';
import { MIGRATE_MARK_DARK, MIGRATE_MARK_LIGHT } from './product-switcher';

/**
 * Quiet companion strip on the Reylo Intro page (`/docs`), surfacing Reylo Migrate right beneath
 * the feature summary without an intrusive bottom callout.
 */
export function MigrateCompanionStrip() {
  return (
    <Link href="/docs/migrate" className="reylo-migrate-strip not-prose">
      <span className="reylo-migrate-strip-icon" aria-hidden="true">
        <svg viewBox="0 0 100 100" width="17" height="17" fill="currentColor">
          <path className="reylo-migrate-mark-light" d={MIGRATE_MARK_LIGHT} />
          <path className="reylo-migrate-mark-dark" d={MIGRATE_MARK_DARK} />
        </svg>
      </span>
      <span className="reylo-migrate-strip-text">
        Need schema migrations too? <strong>Reylo Migrate</strong> models your schema in <code>schema.sql</code>.
      </span>
      <span className="reylo-migrate-strip-cta">
        <span>Migrate docs</span>
        <svg viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M2.5 8h11M9 3.5 13.5 8 9 12.5" />
        </svg>
      </span>
    </Link>
  );
}
