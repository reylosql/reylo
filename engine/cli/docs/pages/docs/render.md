# Render

> How to run Reylo Migrate on Render. The pre-deploy command that migrates your database before each deploy goes live, the database URL it reads, and other images.

Run your migrations as your service's pre-deploy command:

`render.yaml`:

```yaml
services:
  - type: web
    name: app
    runtime: node
    # ...
    preDeployCommand: npx reylo migrate deploy
```

It runs after the build, on an instance of its own. A migration that fails stops the deploy, and the previous one keeps serving. Pre-deploy commands need a paid plan.

> **Previews.** A pull request preview copies production's `DATABASE_URL`, so its first deploy migrates production. Use [preview environments](https://render.com/docs/preview-environments) instead: each gets a new instance of every database your Blueprint declares.

## Database

Declare your database in the Blueprint, and set `DATABASE_URL` from it:

`render.yaml`:

```yaml
databases:
  - name: db

services:
  - type: web
    name: app
    # ...
    envVars:
      - key: DATABASE_URL
        fromDatabase:
          name: db
          property: connectionString
```

## Builds

Run your build on a dry run of the deploy. Its type check then reads the schema the pre-deploy command leaves:

**Build Command**:

```sh
npx reylo migrate deploy --dry-run -- npm run build
```

## Other images

A Next.js standalone build, or any image without your `node_modules`, has no `reylo` command. Copy it from Reylo's image, with your `reylo` directory:

**Dockerfile**:

```dockerfile
COPY --from=ghcr.io/reylosql/reylo:0.13.0 /usr/local/bin/reylo /usr/local/bin/reylo
COPY reylo/ reylo/
```

Copy `.reylo.yaml` too, if you have one. Then run it directly:

`render.yaml`:

```yaml
services:
  - type: web
    name: app
    runtime: docker
    # ...
    preDeployCommand: reylo migrate deploy
```
