# Reylo example: NestJS

A NestJS API on Node 24+ importing `.sql` files with Reylo and `pg`, without Nest CLI or manual types.

## Run it

> Use a dedicated empty Postgres database. An exported `DATABASE_URL` takes precedence over `.env`.

From the root of a fresh clone, copy the example for the latest npm release. The [Reylo 0.13.0 example](https://github.com/reylosql/reylo/tree/fcec3484100814b5fb62b09a77fd7861b6146252/examples/nestjs) was added after its release tag:

```sh
version=$(npm view reylo@latest version) &&
  test -n "$version" &&
  case "$version" in
    0.13.0) ref=fcec3484100814b5fb62b09a77fd7861b6146252 ;;
    *) ref="refs/tags/v$version" ;;
  esac &&
  app=$(mktemp -d) &&
  git archive -o "$app/example.tar" "$ref" examples/nestjs &&
  tar -xf "$app/example.tar" -C "$app" &&
  cd "$app/examples/nestjs" &&
  npm pkg set "dependencies.reylo=$version" &&
  npm install
```

From the temporary folder, set up the database once and start the API:

```sh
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

| Request | Result |
| --- | --- |
| `GET /users/1` | 200 with `ada`; user `2` returns `bob` with `email: null` |
| `GET /users/99` | 404 when no user matches |
| `GET /users/invalid` or `2147483648` | 400 on either route for non-integer or out-of-range signed 32-bit IDs |
| `GET /posts` | 200 listing posts with their authors |
| `POST /posts` with `user_id: 2` and `title` | 201 with `body: null` |
| `POST /posts` with `user_id: 99` and `title` | 404 when the user does not exist |

## How Reylo is wired in

Node loads the copied `.sql` files at startup through the `reylo/register` preload:

- **Direct `tsc` build:** Compiles with `tsc --runExternalCode` without the Nest CLI and copies `src/queries` into `dist/queries` so `dist/` includes the SQL files.
- **Decorator metadata:** In `tsconfig.json`, `experimentalDecorators` and `emitDecoratorMetadata` preserve NestJS injection beside `contentMappers`, while `include: ["src"]` excludes `setup.sql`.
- **Query calls:** On `main`, [`BlogService`](./src/blog.ts) wraps the pool with `reylo()` from `reylo/adapters/pg`. It uses `db.run()` for reads and `db.try()` for inserts. The [0.13.0 service](https://github.com/reylosql/reylo/blob/fcec3484100814b5fb62b09a77fd7861b6146252/examples/nestjs/src/blog.ts) calls those methods on the queries instead.
- **Missing users:** Only foreign-key violation `23503` on `posts_user_id_fkey` maps to `404` on insert. Other errors propagate.
- **Production startup:** Runs `node --env-file-if-exists=.env --import reylo/register dist/main.js`. Deploy `dist/` with your package manifests, run `npm ci --omit=dev`, and provide `DATABASE_URL` at startup.
- **Editor config:** The `.vscode/` and `.zed/` files point the TypeScript 7 language server at this project's `typescript` package.

## In your own project

Wire an ESM NestJS app to Reylo with four conventions:

- Set `"type": "module"` in `package.json` and keep ESM imports.
- Add top-level `"contentMappers": [{ "package": "reylo" }]` in `tsconfig.json`.
- Add a build step that copies `src/queries` into `dist/queries`, and start compiled code with `node --import reylo/register`.
- Run schema setup only in development against a disposable database.

Contributors working from a prepared checkout keep the `link:` dependency and follow [the parent build instructions](../README.md#running-one-here). Then run `nub install` and the `nub run` equivalents in `examples/nestjs`.
