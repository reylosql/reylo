# The `reylo` Postgres extension

Reylo's analysis of a statement, in SQL. Nothing is executed.

```sql
CREATE EXTENSION reylo;

SELECT reylo.analyze('select id, email from users where id = :id');
-- {"kind": "select", "cardinality": "at_most_one",
--  "params": [{"name": "id", "type": {"bits": 32, "kind": "integer", "label": "int4"}, …}],
--  "columns": [{"name": "id", …}, {"name": "email", "nullable": true, …}], …}
```

| Function | Returns |
| --- | --- |
| `reylo.analyze(query text)` | The type and nullability of each parameter and column, the shape of any JSON the statement builds, how many rows it returns, and what it may read, write or call |
| `reylo.describe(query text)` | What the server's own Parse and Describe report: parameter types, and each column's name, type and table column |
| `reylo.relation(rel regclass)` | A table's or view's columns and unique keys |
| `reylo.function(fn regprocedure)` | A function's arguments and declared result |
| `reylo.type(t regtype)` | One type |
| `reylo.version()` | The extension's version and Reylo's |

Types are in [Reylo's type format](../spec/README.md). Every function runs with the caller's rights.

A call to a `language sql` function is typed from the function's body. For any other language it is typed from the declared result:

```sql
CREATE FUNCTION post_json(int) RETURNS json LANGUAGE sql STABLE
  BEGIN ATOMIC SELECT json_build_object('id', id, 'title', title) FROM posts WHERE id = $1; END;

SELECT reylo.analyze('select post_json(:id) as post') #> '{columns,0,type,schema,properties}';
-- {"id": {"type": "integer", …}, "title": {"type": "string"}}
```

## Install

Postgres 14 or later, its server headers, and Rust:

```sh
make PG_CONFIG=/path/to/pg_config
sudo make install PG_CONFIG=/path/to/pg_config
```

A database's owner can then run `CREATE EXTENSION reylo`. It needs no preload and no superuser.

## Limits

- A statement may be 1 MB long.
- Each analysis runs in a process of its own, which the session starts for it and which ends with it, under the session's limits. Where they leave it too little memory, the call fails with `53200`, and the session goes on.

## Development

`src/pgreylo.c` is the Postgres side. It forks a process for each analysis, which runs the engine (`src/lib.rs`, over `../engine`) and asks the backend over a socket for each statement to describe and each catalog query to run. `test/server.sh <pg_config>` tests an installed build against a throwaway cluster.
