# Observability

> Subscribe to Reylo query diagnostics in Node.js for tracing, logging, and Postgres schema drift detection.

Trace queries and catch Postgres schema drift at run time.

## Tracing

Subscribe to `reylo:query`, a Node.js [tracing channel](https://nodejs.org/api/diagnostics_channel.html#class-tracingchannel), and wrap each query in a span. Streams aren't traced:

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

What each event holds:

- **Every event.** The `query`, its `params`, and the `client`.
- **Once the query settles.** The `result` or `error` too, and `changed` if a Postgres column changed type ([Schema drift](https://reylo.dev/docs/typescript/observability#schema-drift)).
- **The last event.** Calls end on `asyncEnd`. On a synchronous driver such as `better-sqlite3`, they set `sync` and end on `end`.

Works on Node, Bun, and Cloudflare Workers with the `nodejs_compat` flag. On other runtimes, queries run untraced.

## Schema drift

On Postgres, Reylo compares each result column's type OID against the type your query was built with. No extra query runs.

When a migration retypes a column, Reylo emits a `REYLO_COLUMN_RETYPED` warning once per query per process:

```text
(node:4821) [REYLO_COLUMN_RETYPED] Warning: queries/get_user.sql: the type of "cm_id" changed since the query was built, so values may not match the query's types until the next build.
```

Until the next build, values are decoded as the old type if their text still parses. Otherwise, you get the server's text.

To silence the warning, pass `--no-warnings`. Runtimes without `process.emitWarning` use `console.warn` instead. To send it to your logger, use `process.on("warning")`:

```ts
process.on("warning", (warning) => {
  if (warning.code === "REYLO_COLUMN_RETYPED") {
    logger.warn(warning.message);
  }
});
```

The `reylo:query` event also lists the retyped columns in `changed`. It's set before `asyncEnd`, or before `error` if reading the result failed:

```ts
queries.subscribe({
  asyncEnd({ query, changed }) {
    if (changed) {
      logger.warn(`${query.source}: ${changed.join(", ")} changed type since the build`);
    }
  },
});
```

If every column matches, `changed` is omitted. The same goes for a driver that doesn't report column type OIDs. Every Postgres driver that does is covered, except in these cases:

- **Dropped `NOT NULL`.** The column's type doesn't change, so you can still get `null` where TypeScript expects a value.
- **Added columns under `select *`.** The rows hold only the columns the query was built with, so you can add columns before deploying new code.
- **Columns built as `text`.** They come back as the server's text, whatever the new type.
- **Same kind of value.** Retypes Reylo reads the same way, like `int4` to `int2`.
- **Types your database created.** A retype to an enum, a composite, or an extension's type, like `hstore` or `vector`.
- **Other databases.** MySQL, SQLite, and SQL Server aren't checked, and [ClickHouse](https://reylo.dev/docs/clickhouse#nullability) throws on any mismatch.
