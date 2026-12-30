# The `reylo` Postgres extension

Run Reylo's SQL type analysis inside Postgres without executing the statement:

```sql
CREATE EXTENSION reylo;

SELECT reylo.analyze('select id, email from users where id = :id');
-- {"kind": "select", "cardinality": "at_most_one",
--  "params": [{"name": "id", "type": {"bits": 32, "kind": "integer", "label": "int4"}, …}],
--  "columns": [{"name": "id", …}, {"name": "email", "nullable": true, …}], …}
```

The extension exposes six functions. Every function runs with the caller's rights, and `reylo.analyze` and `reylo.describe` only read the catalog:

| Function | Returns |
| --- | --- |
| `reylo.analyze(query text)` | Parameter and column types and nullability, built JSON shapes, cardinality, and what the statement may read, write or call |
| `reylo.describe(query text)` | Server Parse and Describe metadata: parameter types, plus each column's name, type and table column |
| `reylo.relation(rel regclass)` | Columns and unique keys for a table or view |
| `reylo.function(fn regprocedure)` | A function's arguments and declared result |
| `reylo.type(t regtype)` | A single type descriptor |
| `reylo.version()` | The extension and Reylo versions |

Types follow [Reylo's type format](../spec/README.md).

Calls to a `language sql` function are typed from its body. Other languages use the declared result:

```sql
CREATE FUNCTION post_json(int) RETURNS json LANGUAGE sql STABLE
  BEGIN ATOMIC SELECT json_build_object('id', id, 'title', title) FROM posts WHERE id = $1; END;

SELECT reylo.analyze('select post_json(:id) as post') #> '{columns,0,type,value,type,fields}';
-- [{"name": "id", "type": {"kind": "integer", …}}, {"name": "title", "type": {"kind": "string", …}}]
```

## Install

Build and install with Postgres 14 or later, its server headers, and Rust:

```sh
make PG_CONFIG=/path/to/pg_config
sudo make install PG_CONFIG=/path/to/pg_config
```

A database owner can then run `CREATE EXTENSION reylo`. The extension is trusted, so it needs no preload and no superuser.

## Limits

- Statements may be at most 1 MB.
- Each `reylo.analyze` call runs the engine in a dedicated process under the session's limits. That process starts with the call and ends with it.
- If memory runs short, the call fails with SQLSTATE `53200` and the session continues.
- A query cancel or `statement_timeout` ends the analysis immediately.

## Development

The Postgres side lives in `src/pgreylo.c`, and the Rust wrapper lives in `src/lib.rs` over `../engine`. For each analysis, the extension forks a process to run the engine. That process asks the backend over a socket to describe statements and run catalog queries.

Test an installed build against a throwaway cluster:

```sh
test/server.sh <pg_config>
```
