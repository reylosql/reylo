# Reylo examples

One complete, working project for each setup the [docs](https://reylo.dev/#setup) describe, one on ClickHouse, whose parameters and client are its own, and one in Rust. Each types its queries against a live database, and runs them in every mode its tool has: a dev server, a production build, a bundle, a test runner. The TypeScript ones import them as `.sql` files. They are the models to copy when you set Reylo up in a project of your own, and each README's "How Reylo is wired in" section lists every line Reylo needs.

| Example | Setup | Database and driver | What runs |
| --- | --- | --- | --- |
| [node](./node) | `node --import reylo/register` ([Node](https://reylo.dev/#setup-node)) | Postgres, Reylo's client | a script, and tests with Node's test runner |
| [nestjs](./nestjs) | `tsc --runExternalCode` and `node --import reylo/register` | Postgres, pg | a NestJS HTTP API (`GET /users/:id`, `GET /posts`, `POST /posts`) |
| [nub](./nub) | the preload in `nub.jsonc` ([nub](https://reylo.dev/#setup-nub)) | SQLite, Reylo's client | a script, and tests with `nub --test` |
| [bun](./bun) | the preload in `bunfig.toml`, and `Bun.build` with `reylo/bun` ([Bun](https://reylo.dev/#setup-bun)) | SQLite, Reylo's client | a script, `bun test`, and a bundle |
| [vite](./vite) | `reylo/vite` in a React Router app ([Vite](https://reylo.dev/#setup-vite)) | Postgres, pg | the dev server, the production server, and Vitest |
| [nextjs](./nextjs) | `withReylo` from `reylo/next`: the loader under Turbopack and webpack, and the type check inside `next build` ([Next.js](https://reylo.dev/#setup-nextjs)) | Postgres, Reylo's client | an App Router app: `next dev`, and `next build` and `next start` with each bundler |
| [esbuild](./esbuild) | `reylo/esbuild`: a standalone ES module ([esbuild](https://reylo.dev/#setup-esbuild)) | Postgres, Reylo's client | an HTTP server, bundled into one file that runs with plain `node` |
| [rolldown](./rolldown) | `reylo/rolldown`: a standalone ES module ([Rolldown](https://reylo.dev/docs/typescript#setup-vite)) | Postgres, Reylo's client | an HTTP server, bundled into one file that runs with plain `node` |
| [rollup](./rollup) | `reylo/rollup`, with Sucrase for the TypeScript ([Rollup](https://reylo.dev/docs/typescript#setup-vite)) | Postgres, Reylo's client | an HTTP server, bundled into one file that runs with plain `node` |
| [webpack](./webpack) | `reylo/webpack` ([webpack](https://reylo.dev/#setup-webpack)) | MySQL, Reylo's client | an HTTP server, bundled into one ES module |
| [rspack](./rspack) | `reylo/webpack` ([Rspack](https://reylo.dev/#setup-rspack)) | Postgres, pg | an HTTP server, bundled into one ES module |
| [jest](./jest) | `reylo/jest` ([Jest](https://reylo.dev/#setup-jest)) | SQLite, better-sqlite3 | Jest, in an ES module run and a CommonJS run |
| [cloudflare-workers](./cloudflare-workers) | `reylo/vite` beside the Cloudflare Vite plugin | SQLite, Cloudflare D1 (the local database wrangler keeps) and a Durable Object's own database | a Worker in workerd: `vite dev`, the build and `vite preview`, Vitest inside workerd, and `wrangler deploy --dry-run`, all without a Cloudflare account |
| [clickhouse](./clickhouse) | `node --import reylo/register`, on [ClickHouse](https://reylo.dev/docs/clickhouse) | ClickHouse, `@clickhouse/client` | a script, and tests with Node's test runner |
| [rust](./rust) | `#[reylo::sqlx::sql]` ([Rust](https://reylo.dev/docs/rust)) | Postgres, sqlx | a program, and tests with `cargo test` |

Every example has the same two tables, `users` and `posts`, and the same three queries: `get_user.sql` (a row or `null`), `list_posts.sql` (an array) and `create_post.sql` (an insert). The ClickHouse example has a fourth, `delete_post.sql`, which removes what its tests insert where the others roll a transaction back. Every one also carries the editor settings of [Editors](https://reylo.dev/#editors) for VS Code, Cursor and Zed.

## Using one in your own project

For the latest npm version, use the [released examples](https://github.com/reylosql/reylo/tree/release/examples) or the [NestJS quickstart](./nestjs#run-it). The examples on `main` can use unreleased APIs.

Each README explains the setup under "How Reylo is wired in". Install the packages from npm instead of copying the local links:

```sh
npm install reylo
npm install -D typescript
```

Each README's "In your own project" lists anything else that exists only because the example lives in this repository, such as the Turbopack root in Next.js.

The examples pin TypeScript to `7.1.2`: a range such as `^7.1.2`, which `npm install -D typescript` writes, also takes newer releases.

## Running one here

The Rust example builds the crates of this repository, and its README has its steps. Each other one links the package built from this repository, `dist/reylo`, as a `link:` dependency, and finds the engine `dist/engine-<platform>` beside it, which the build links into `dist/reylo/node_modules` where an install would put it. Build them once at the repository root, and again after a change to `src/` or the engine:

```sh
nub run build            # writes dist/, building the engine with cargo
cd examples/<name>
nub install              # or pnpm install; npm does not take link: dependencies
```

Then follow the example's README: it names the database to point `DATABASE_URL` at, the setup that creates the tables, and each command with what it prints. The script `scripts/gates.sh` runs every example this way, each against a database of its own (`scripts/gates.sh --only example`).
