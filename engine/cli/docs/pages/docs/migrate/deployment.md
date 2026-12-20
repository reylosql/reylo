# Deployment

> Deploy Reylo Migrate on Vercel, Render, Kubernetes, Railway, Fly.io, and managed database platforms.

Run `reylo migrate deploy` in your host's pre-deploy or release hook before new application instances take traffic ([deploying workflow](https://reylo.dev/docs/migrate/usage#deploying)).

## Hosting platforms

Pick your hosting platform for its release hook, build setup, and container image:

  - **[Vercel](https://reylo.dev/docs/vercel)**: Build on a dry-run shadow of the pending schema, then migrate production before traffic switches.
  - **[Render](https://reylo.dev/docs/render)**: Run migrations as your service's pre-deploy command with a direct database URL.
  - **[Kubernetes](https://reylo.dev/docs/kubernetes)**: Ship a migration image as a Helm, Argo CD, or Flux Job, or an init container.
  - **[Railway](https://reylo.dev/docs/railway)**: Configure a pre-deploy command and direct connection string for each deploy.
  - **[Fly.io](https://reylo.dev/docs/fly)**: Run migrations in fly.toml's release command on a temporary Machine.

## Database platforms

These managed databases have platform-specific migration connections, shadow setups, or embedded runners:

  - **[Aurora DSQL](https://reylo.dev/docs/aurora-dsql#migrations)** (preview): Ephemeral shadow clusters, IAM auth tokens, and releasing interrupted runs.
  - **[Prisma Postgres](https://reylo.dev/docs/prisma-postgres#migrations)**: Direct connection strings, shadow databases, and platform-owned schemas.
  - **[Cloudflare D1](https://reylo.dev/docs/d1#migrations)**: Running Reylo migrations locally and applying them to D1 with Wrangler.
  - **[Durable Objects](https://reylo.dev/docs/durable-objects#migrations)**: Bundling locked SQL migrations to run inside your Durable Object constructor.
  - **[Turso](https://reylo.dev/docs/turso#migrations)**: Migrating Turso Cloud over libsql URLs and freeing interrupted locks.
  - **[Database per tenant](https://reylo.dev/docs/database-per-tenant)**: Keep each tenant's SQLite file on the latest schema programmatically on open.

## General deploy sequence

On any other host, test on a shadow in CI before deploying and verify afterward:

```sh
# in CI, before deploying
reylo migrate deploy --dry-run

# during deployment, before new code receives traffic
reylo migrate deploy

# after deployment
reylo migrate status
```
