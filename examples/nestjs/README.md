# Reylo example: NestJS

A NestJS API on Node 24+ importing `.sql` files with Reylo and `pg`, without Nest CLI or manual types.

## Run it

> Use a dedicated empty Postgres database. Running `npm run setup` creates `users`, `posts`, and `user_role` once rather than replacing them. An exported `DATABASE_URL` wins over `.env`.

From `examples/nestjs`, copy the files into a fresh temporary folder. Switch `reylo` to the published package before `npm install`, since npm refuses `link:` entries:

```sh
app=$(mktemp -d) && cp -R src setup.sql package.json tsconfig.json .env.example "$app/" && cd "$app"
npm pkg set dependencies.reylo=0.13.0
npm install
createdb reylo_nestjs         # dedicated empty Postgres database
unset DATABASE_URL
cp .env.example .env          # set DATABASE_URL
npm run setup                 # creates users, posts, and user_role once
npm run typecheck             # tsc --noEmit --runExternalCode
npm run build                 # compiles src/ to dist/ and copies src/queries
npm run start                 # serves http://127.0.0.1:3000 with reylo/register
```

In another terminal, query the endpoints and create a post:

```sh
curl -i http://127.0.0.1:3000/users/1
curl -i http://127.0.0.1:3000/posts
curl -i -X POST http://127.0.0.1:3000/posts \
  -H 'Content-Type: application/json' \
  -d '{"user_id": 2, "title": "From curl"}'
```

Verified responses from the seeded data:

- `GET /users/1` returns `200` with `ada`, and `GET /users/2` returns `bob` with `email: null`.
- `GET /users/99` returns `404`, and `GET /users/invalid` returns `400`.
- `GET /posts` returns `200` listing posts with their authors.
- `POST /posts` with `user_id: 2` and `title` returns `201` with `body: null`.

## How Reylo is wired in

- **Direct `tsc` build:** Compiles with `tsc --runExternalCode` without the Nest CLI and copies `src/queries` into `dist/queries` so `dist/` includes the SQL files.
- **Decorator metadata:** In `tsconfig.json`, `experimentalDecorators` and `emitDecoratorMetadata` preserve NestJS injection beside `contentMappers`, while `include: ["src"]` excludes `setup.sql`.
- **Inferred query calls:** In [`src/blog.ts`](./src/blog.ts), `BlogService` calls `.run(this.pool, ...)` on imported queries and `BlogController` returns the inferred results directly.
- **Production startup:** Runs `node --env-file-if-exists=.env --import reylo/register dist/main.js`. Deploy `dist/` with your package manifests, run `npm ci --omit=dev`, and provide `DATABASE_URL` at startup.
- **Editor config:** The `.vscode/` and `.zed/` files point the TypeScript 7 language server at this project's `typescript` package.

## In your own project

Wire an ESM NestJS app to Reylo with four conventions:

- Set `"type": "module"` in `package.json` and keep ESM imports.
- Add top-level `"contentMappers": [{ "package": "reylo" }]` in `tsconfig.json`.
- Add a build step that copies `src/queries` into `dist/queries`, and start compiled code with `node --import reylo/register`.
- Run schema setup only in development against a disposable database.

Contributors working from a prepared checkout keep the `link:` dependency and follow [the parent build instructions](../README.md#running-one-here). Then run `nub install` and the `nub run` equivalents in `examples/nestjs`.
