# Reylo example: Blood

A Blood program that runs `.sql` files as typed functions, which `reylo generate:blood` writes, on Postgres through Blood's own `sql.pg`. It is the setup of [Usage with Blood](https://reylo.dev/docs/blood) in the docs.

## Run it

```sh
engine/build.sh --prepare                 # at the repository root, once: fetches what the command's engine builds on
cargo build --release -p reylo-cli        # the reylo command, in target/release
cd examples/blood
createdb reylo_example                    # any Postgres database you can drop tables in
cp .env.example .env                      # DATABASE_URL=postgres://localhost:5432/reylo_example
export DATABASE_URL=postgres://localhost:5432/reylo_example
psql "$DATABASE_URL" -f setup.sql         # creates users and posts
../../target/release/reylo generate:blood db --out db/queries.blood
blood pkg lock
blood run                                 # runs main.blood
blood test                                # 1 test passes
```

Running `blood run` prints ada, the post it creates, and the admin's posts:

```text
ada (admin) joined 2026-12-30T11:15:27.284969
created 3: From main.blood
1: Hello by ada
2: Again by ada
3: From main.blood by ada
```

Each run adds a post; `setup.sql` starts over.

Misspell a column in `db/get_user.sql` and generate again: the error shows at that file's line and column, such as `db/get_user.sql:2:18: column "emial" does not exist (42703)`.

## How Reylo is wired in

- The `db/*.sql` files hold one statement each, with `:name` parameters. The function `app.queries.get_user` returns an `Option` of its row, `list_posts` a `Vec`, and `create_post`, an insert with `returning`, the row it wrote.
- The file `db/queries.blood` is generated, so git ignores it, and it is written before each build. Its namespace is the package's name, then its own.
- In `package.blood`, `sql` and `sql.pg` are the database packages the generated code runs on.
- The `.env` file sets `DATABASE_URL`, which Reylo reads. The program reads the variable from the environment.

## In your own project

- Install the command with Homebrew (`brew install reylosql/tap/reylo`) or `curl -fsSL https://reylo.dev/install.sh | sh`.
