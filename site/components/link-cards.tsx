import { LinkCard as DarjeelingLinkCard, LinkCards } from 'darjeeling/components';
import { DIALECT_LOGOS } from './dialect-logos';
import { HOSTS, type Logo } from './host-logos';

const HOST_BY_KEY: Record<string, Logo | undefined> = {
  supabase: HOSTS.find((h) => h.name === 'Supabase'),
  neon: HOSTS.find((h) => h.name === 'Neon'),
  planetscale: HOSTS.find((h) => h.name === 'PlanetScale'),
  aws: HOSTS.find((h) => h.name === 'Amazon RDS and Aurora'),
  cloudflare: HOSTS.find((h) => h.name === 'Cloudflare D1'),
  turso: HOSTS.find((h) => h.name === 'Turso'),
  postgres: DIALECT_LOGOS.Postgres,
  mysql: DIALECT_LOGOS.MySQL,
  sqlite: DIALECT_LOGOS.SQLite,
  clickhouse: DIALECT_LOGOS.ClickHouse,
  sqlserver: DIALECT_LOGOS['SQL Server'],
};

export type CardIconName =
  | 'neon'
  | 'supabase'
  | 'planetscale'
  | 'cloudflare'
  | 'turso'
  | 'aws'
  | 'prisma'
  | 'drizzle'
  | 'sqlx'
  | 'nextjs'
  | 'vercel'
  | 'render'
  | 'kubernetes'
  | 'railway'
  | 'fly'
  | 'postgres'
  | 'mysql'
  | 'sqlite'
  | 'clickhouse'
  | 'sqlserver'
  | 'tenant';

function CardIcon({ name }: { name: CardIconName }) {
  const host = HOST_BY_KEY[name];
  if (host) {
    return (
      <svg viewBox={host.viewBox} fill="currentColor">
        {host.paths.map((d, i) => (
          <path key={i} d={d} />
        ))}
      </svg>
    );
  }
  if (name === 'vercel') {
    return (
      <svg viewBox="0 0 24 24" fill="currentColor">
        <path d="M12 2.5 23 21.5H1z" />
      </svg>
    );
  }
  if (name === 'nextjs') {
    return (
      <svg viewBox="0 0 24 24" className="is-stroke">
        <circle cx="12" cy="12" r="9" />
        <path d="M9 15V9l7 9" />
        <path d="M15 9v4" />
      </svg>
    );
  }
  if (name === 'prisma') {
    return (
      <svg viewBox="0 0 24 24" className="is-stroke">
        <path d="M12 3 4 18l8 3 8-3Z" />
        <path d="M12 3v18" />
      </svg>
    );
  }
  if (name === 'drizzle') {
    return (
      <svg viewBox="0 0 24 24" className="is-stroke">
        <path d="M7 17 11 7M13 17l4-10" />
      </svg>
    );
  }
  if (name === 'sqlx') {
    return (
      <svg viewBox="0 0 24 24" className="is-stroke">
        <path d="M6.5 7.5 11 12l-4.5 4.5" />
        <path d="M13 7.5 18 16.5M18 7.5 13 16.5" />
      </svg>
    );
  }
  if (name === 'tenant') {
    return (
      <svg viewBox="0 0 24 24" className="is-stroke">
        <ellipse cx="12" cy="5.5" rx="7" ry="2.5" />
        <path d="M5 5.5v6c0 1.4 3.1 2.5 7 2.5s7-1.1 7-2.5v-6" />
        <path d="M5 11.5v6c0 1.4 3.1 2.5 7 2.5s7-1.1 7-2.5v-6" />
      </svg>
    );
  }
  if (name === 'kubernetes') {
    return (
      <svg viewBox="0 0 24 24" className="is-stroke">
        <path d="M12 3 4 7.5v9L12 21l8-4.5v-9Z" />
        <path d="M12 12 4 7.5M12 12l8-4.5M12 12v9" />
      </svg>
    );
  }
  if (name === 'fly') {
    return (
      <svg viewBox="0 0 24 24" className="is-stroke">
        <path d="M12 3 5 12l7 9 7-9Z" />
        <circle cx="12" cy="12" r="2" />
      </svg>
    );
  }
  if (name === 'railway') {
    return (
      <svg viewBox="0 0 24 24" className="is-stroke">
        <path d="M4 15h16M4 19h16" />
        <path d="M6 15V9a4 4 0 0 1 4-4h4a4 4 0 0 1 4 4v6" />
      </svg>
    );
  }
  // render / generic host
  return (
    <svg viewBox="0 0 24 24" className="is-stroke">
      <rect x="3" y="4" width="18" height="6" rx="1.5" />
      <rect x="3" y="14" width="18" height="6" rx="1.5" />
      <circle cx="7" cy="7" r="0.7" fill="currentColor" />
      <circle cx="7" cy="17" r="0.7" fill="currentColor" />
    </svg>
  );
}

export { LinkCards };

/** One clickable card linking to a platform, dialect, or comparison guide, backed by Darjeeling's `<LinkCard>`. */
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
  return <DarjeelingLinkCard title={title} href={href} description={description} icon={icon ? <CardIcon name={icon} /> : undefined} badge={badge} />;
}
