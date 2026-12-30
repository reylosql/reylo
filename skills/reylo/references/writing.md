# Writing a query: the rarer forms

- On Postgres, a colon right after a subscript's `[` starts a slice, as Postgres reads it: `tags[:n]` is the first `n` elements, `n` a column. To subscript by a parameter, wrap it in parentheses: `tags[(:i)]`.
- On Postgres, a colon that separates a JSON key from its value or a slice's bounds takes no parameter, however it's spaced: `json_object(title :body)`, `tags[f(x):n]`. Reylo reads it as Postgres's grammar does. A parameter as the value takes a space after the colon, `json_object('k': :v)`, since `'k'::v` is a cast.
- A bulk insert takes one array of objects, as in `createUsers.run(db, { users: [{ name: "Ada", email: "ada@example.com" }, { name: "Grace", email: null }] })`, never an array for each column. Pass it as one JSON parameter, in a `with`:

  ```sql
  with input as (
    select :users::jsonb('{
      "type": "array",
      "items": {
        "type": "object",
        "properties": {
          "name": { "type": "string" },
          "email": { "type": ["string", "null"] }
        },
        "required": ["name", "email"]
      }
    }') as users
  )
  insert into users (name, email)
  select u.name, u.email
  from input, jsonb_to_recordset(input.users) as u(name text, email text)
  ```

  Read the parameter with `json_table` on MySQL (where the `with` goes after `insert into users (name, email)`), `json_each` on SQLite, and `openjson` on SQL Server. Copy each database's form from https://reylo.dev/docs/typescript/inference#bulk-inserts.
- On Postgres, MySQL, and SQLite, `::rows(name[?] type [not null], …)` is shorthand for that insert, and `::row(…)` for one object. Write either right after `insert into <table>` (Reylo generates the column list and checks every member against the table) or anywhere a table goes (`from`, `join`, `update … from`, referenced by alias or parameter name; no `?` outside inserts). A member without `not null` is optional and nullable (`string | null`), while `?` on a `not null` column lets a row omit the key for its database default while refusing `null`; a member can also carry a JSON Schema cast such as `jsonb('…')`. Postgres and SQLite allow rows in one batch to omit different keys, while MySQL throws `ParameterError` unless every row passes the same keys (https://reylo.dev/docs/typescript/inference#structured-parameters).
- A JSON Schema cast, `:p::json('{…}')` or `:p::jsonb('{…}')` (`@p::json('{…}')` on SQL Server; not supported on ClickHouse), types a JSON parameter and checks its value in `.run()` (https://reylo.dev/docs/typescript/inference#json-parameters). A schema `"integer"` accepts `bigint` past 2^53 (`.run()` rejects a `number` past 2^53), wrapping in `nullable(…)` passes SQL `NULL` rather than JSON `null`, and Postgres JSON Schema `CHECK` columns (such as `pg_jsonschema`) infer the parameter schema with no cast.
- A column the statement fills with constants is typed as those values: `select 'user' as kind` gives `kind: "user"`, and a `case` or a `union all` of constants the union of them (`"user" | "org"`). A decimal constant stays a `string`.
- On Postgres, a JSON column a JSON Schema `CHECK` holds is typed by that schema, and so is a key read from it with a literal key, `payload -> 'x'` or `payload ->> 'x'`. JSON the statement builds is typed from its inputs, including object aggregates as `{ [key: string]: V }`: Postgres `json[b]_object_agg(k, v)` (plus 16+ `JSON_OBJECTAGG(k : v)` and `json[b]_object_agg_{strict,unique,unique_strict}`), MySQL `json_objectagg(k, v)`, SQL Server 2025 `JSON_OBJECTAGG(k : v)`, and SQLite `json_group_object(k, v)` (strict or `ABSENT ON NULL` omits SQL `null` values; empty input returns `null` except SQLite's `{}`; wrap in `coalesce(…, '{}')` on Postgres or `coalesce(…, json_object())` on MySQL for a non-null object; ClickHouse uses native `Map(K, V)` pairs instead and `toJSONString()` returns text). Any other JSON value, such as a column with no schema or a value read out of a document, is `Json`, any JSON value, which `reylo` exports (`import type { Json } from "reylo"`). Narrow it or validate it before reading it as a shape; `x as Settings` compiles only where `Settings` is a `type`, not an `interface`. Cast a `->>` read to type it (https://reylo.dev/docs/postgres#json).
- To reuse a query, write it as a `language sql` function on Postgres: Reylo reads the body as the query it is, so a call keeps its columns' nullability and its key (https://reylo.dev/docs/postgres#nullability). A PL/pgSQL function, a body of several statements and a name with several overloads keep the declared `returns`, every column nullable. On Postgres, mark a function that only reads `stable`, so that a filter on its rows can use an index.
- To see how Reylo types a query before writing it into the project, ask the playground's API: `GET https://reylo.dev/play/api/analyze?q=<sql>` answers with its Params, Returns and diagnostics as JSON (`POST` with `{"sql": "<sql>"}` works too). It runs on Postgres, against the docs' example schema of `users`, `posts` and `events`, which `GET https://reylo.dev/play/api/schema` lists; the project's own database is what decides.
- To read a type in the project, hover it or assign a wrong literal to it, as in `const x: "bogus" = row.status`. TypeScript 7 widens a union of literals in its errors, so assigning it to `number` reports `string | null` for an enum column.
- To read how the project's own database types a query, run `npx reylo analyze <file.sql>`: it prints the statement's parameters, columns, types, nullability, cardinality, capabilities (the tables it reads, locks and writes, and whether it changes the schema, a transaction, the session or anything outside the database) and diagnostics as JSON, one line per statement when piped; `--format typescript` prints its parameters and what `.run()` resolves to as TypeScript types, and `--format yaml` prints YAML. In a script, `analyze({ sql })` from `reylo` returns the same, reading the database the project names; pass `url` to read another. Only `reylo analyze` adds, on Postgres, each table read of the statement's plan with the conditions its rows meet (`capabilities.reads`), for lint rules that require a filter such as a tenant's. (https://reylo.dev/docs/typescript/inference).
