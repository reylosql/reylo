import { Link } from 'darjeeling/components';
import type { ReactNode } from 'react';
import { HOSTS, type Logo } from './host-logos';

const HOST_BY_KEY: Record<string, Logo | undefined> = {
  supabase: HOSTS.find((h) => h.name === 'Supabase'),
  neon: HOSTS.find((h) => h.name === 'Neon'),
  planetscale: HOSTS.find((h) => h.name === 'PlanetScale'),
  aws: HOSTS.find((h) => h.name === 'Amazon RDS and Aurora'),
  cloudflare: HOSTS.find((h) => h.name === 'Cloudflare D1'),
  turso: HOSTS.find((h) => h.name === 'Turso'),
};

export type CardIconName =
  | 'neon'
  | 'supabase'
  | 'planetscale'
  | 'cloudflare'
  | 'turso'
  | 'aws'
  | 'prisma'
  | 'nextjs'
  | 'vercel'
  | 'render'
  | 'kubernetes'
  | 'railway'
  | 'fly';

function CardIcon({ name }: { name: CardIconName }) {
  const host = HOST_BY_KEY[name];
  if (host) {
    return (
      <span className="reylo-card-icon" aria-hidden="true">
        <svg viewBox={host.viewBox} fill="currentColor">
          {host.paths.map((d, i) => (
            <path key={i} d={d} />
          ))}
        </svg>
      </span>
    );
  }
  if (name === 'vercel') {
    return (
      <span className="reylo-card-icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" fill="currentColor">
          <path d="M12 2.5 23 21.5H1z" />
        </svg>
      </span>
    );
  }
  if (name === 'nextjs') {
    return (
      <span className="reylo-card-icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" className="is-stroke">
          <circle cx="12" cy="12" r="9" />
          <path d="M9 15V9l7 9" />
          <path d="M15 9v4" />
        </svg>
      </span>
    );
  }
  if (name === 'prisma') {
    return (
      <span className="reylo-card-icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" className="is-stroke">
          <path d="M12 3 4 18l8 3 8-3Z" />
          <path d="M12 3v18" />
        </svg>
      </span>
    );
  }
  if (name === 'kubernetes') {
    return (
      <span className="reylo-card-icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" className="is-stroke">
          <path d="M12 3 4 7.5v9L12 21l8-4.5v-9Z" />
          <path d="M12 12 4 7.5M12 12l8-4.5M12 12v9" />
        </svg>
      </span>
    );
  }
  if (name === 'fly') {
    return (
      <span className="reylo-card-icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" className="is-stroke">
          <path d="M12 3 5 12l7 9 7-9Z" />
          <circle cx="12" cy="12" r="2" />
        </svg>
      </span>
    );
  }
  if (name === 'railway') {
    return (
      <span className="reylo-card-icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" className="is-stroke">
          <path d="M4 15h16M4 19h16" />
          <path d="M6 15V9a4 4 0 0 1 4-4h4a4 4 0 0 1 4 4v6" />
        </svg>
      </span>
    );
  }
  // render / generic host
  return (
    <span className="reylo-card-icon" aria-hidden="true">
      <svg viewBox="0 0 24 24" className="is-stroke">
        <rect x="3" y="4" width="18" height="6" rx="1.5" />
        <rect x="3" y="14" width="18" height="6" rx="1.5" />
        <circle cx="7" cy="7" r="0.7" fill="currentColor" />
        <circle cx="7" cy="17" r="0.7" fill="currentColor" />
      </svg>
    </span>
  );
}

/** Two-column grid of destination cards for overview pages such as Deployment. */
export function LinkCards({ children }: { children: ReactNode }) {
  return <div className="reylo-link-cards not-prose">{children}</div>;
}

/** One clickable card linking to a platform or host guide. */
export function LinkCard({
  title,
  href,
  description,
  icon,
  badge,
}: {
  title: string;
  href: string;
  description: string;
  icon?: CardIconName;
  badge?: string;
}) {
  return (
    <Link href={href} className="reylo-link-card">
      <div className="reylo-link-card-head">
        {icon ? <CardIcon name={icon} /> : null}
        <span className="reylo-link-card-title">{title}</span>
        {badge ? <span className="dk-pages-badge">{badge}</span> : null}
        <svg className="reylo-link-card-arrow" viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M5 12h14" />
          <path d="m12 5 7 7-7 7" />
        </svg>
      </div>
      <p className="reylo-link-card-desc">{description}</p>
    </Link>
  );
}
