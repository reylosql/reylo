# Observability

> Subscribe to Reylo query diagnostics in Node.js for tracing, logging, and Postgres schema drift detection.

Trace queries and catch Postgres schema drift at run time.

## Tracing

Subscribe to Node's [tracing channel](https://nodejs.org/api/diagnostics_channel.html#class-tracingchannel) `reylo:query` to wrap each query in a span (streams are untraced):

```ts
import { tracingChannel } from "node:diagnostics_channel";
import type { QueryTrace } from "reylo";

const queries = tracingChannel<QueryTrace & { span: Span }>("reylo:query");

queries.subscribe({
  start(ctx) {
    ctx.span = tracer.startSpan("db.query", {
      attributes: {
        "db.query.summary": ctx.query.source,
        "db.query.text": ctx.query.sql,
      },
    });
  },
  error(ctx) {
    ctx.span.recordException(ctx.error);
  },
  end(ctx) {
    if (ctx.sync) ctx.span.end();
  },
  asyncEnd(ctx) {
    ctx.span.end();
  },
});
```

Each event carries the `query`, its `params` and the `client`. A later event adds `result` or `error` and sets `changed` when a Postgres column changed type ([Schema drift](https://reylo.dev/docs/typescript/observability#schema-drift)). On a synchronous driver such as `better-sqlite3`, a call sets `sync` and ends on `end`. Every other call ends on `asyncEnd`.

The channel is there on Node, on Bun, and on Cloudflare Workers with the `nodejs_compat` flag. Elsewhere, queries run untraced.

## Schema drift

On Postgres, Reylo compares each result column's type OID against the type your query was built with. No extra query runs.

When a migration retypes a column, Reylo emits a `REYLO_COLUMN_RETYPED` warning once per query per process:

```text
(node:4821) [REYLO_COLUMN_RETYPED] Warning: queries/get_user.sql: the type of "cm_id" changed since the query was built, so values may not match the query's types until the next build.
```

Until then, values are decoded as the build's type when their text parses as one. Otherwise they return as the server's text.

Route the warning to your logger through `process.on("warning")`, or silence it with `--no-warnings`. Runtimes without `process.emitWarning` log with `console.warn` instead:

```ts
process.on("warning", (warning) => {
  if (warning.code === "REYLO_COLUMN_RETYPED") {
    logger.warn(warning.message);
  }
});
```

Each `reylo:query` event also sets `changed` to the list of retyped columns before `asyncEnd`, and before `error` when reading the result failed:

```ts
queries.subscribe({
  asyncEnd({ query, changed }) {
    if (changed) {
      logger.warn(`${query.source}: ${changed.join(", ")} changed type since the build`);
    }
  },
});
```

When every column matches or the driver doesn't report column types, `changed` is omitted. Drift detection works on every Postgres driver whose result carries column type OIDs, and skips six cases:

- **Dropped `NOT NULL`.** The column's type doesn't change, so `null` can still return where TypeScript expects a value.
- **Added columns under `select *`.** The rows hold only the columns the query was built with, so you can add columns before deploying new code.
- **Columns built as `text`.** They come back as the server's text, whatever the new type.
- **Same kind of value.** Retypes Reylo reads the same way, like `int4` to `int2`.
- **Types your database created.** A retype to an enum, a composite or an extension's type, like `hstore` or `vector`.
- **Other databases.** MySQL, SQLite, and SQL Server aren't checked, and [ClickHouse](https://reylo.dev/docs/clickhouse#nullability) throws on any mismatch.
