// `db.stream()`'s connection on a postgres.js pool (src/stream.ts).
import { checkedOut } from "./cancel.ts";
import { jsTexts, postgresJs } from "./drivers-postgres.ts";
import type { AnyClient } from "./definition.ts";
import { textOf } from "./postgres-values.ts";
import { streaming } from "./stream.ts";

/** `db.stream()` on a postgres.js pool. */
export const streamPostgresJs = (sql: AnyClient) =>
  streaming(postgresJs, sql, async (signal) => {
    if (typeof sql.reserve !== "function") throw new TypeError("stream() takes a connection of its own for each query, which postgres.js 3.4 and later reserve on a pool: pass reylo() the client postgres() returns, not a transaction's.");
    const own = await checkedOut<AnyClient>(sql.reserve(), signal, (c) => c.release());
    let running: AnyClient | undefined;
    return {
      async ask(text, values = []) {
        const rows = await jsTexts((running = own.unsafe(text, values.map((v) => own.typed(textOf(v), 705)))));
        return { rows, fields: (rows.columns ?? []).map((f) => ({ name: f.name, dataTypeID: f.type })) };
      },
      // The stream keeps its connection until the cancel has landed, so that it stops no later statement. postgres.js 3's cancel() drops the promise that says when, which its canceller returns.
      cancel: () => (running?.canceller ? running.canceller(running) : running?.cancel()),
      release: () => own.release(),
    };
  }, async (text) => await jsTexts(sql.unsafe(text)));
