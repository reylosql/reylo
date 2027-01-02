// sql.stream() of Reylo's own MySQL driver: a result's rows one at a time, on a connection of its
// own, read no faster than the loop takes them.
import { named, statementOf } from "./adapter.ts";
import { either } from "./cancel.ts";
import type { AbortSignal, AnyClient, Marks } from "./definition.ts";
import { asPrepared, castMysql2, mysql2 as driver, MYSQL2, mysql2Rows, refusesPrepares, WRITTEN } from "./drivers-mysql.ts";
import type { Typed } from "./mysql-literals.ts";
import { castDouble, castText, outside, PLAIN, textWith, unformatted } from "./mysql-text.ts";
import { cuttable, type Lend } from "./scope.ts";
import { encode, sent, type Statement } from "./statement.ts";
import { streams } from "./stream.ts";
import { pieceOf, type Pieces } from "./piece.ts";
import { Pending, type Written } from "./tag.ts";

/** What a stream sends: its text, prepared where the server prepares it, or with its values written in where it holds none or the server takes no other. */
type Sent = { readonly text: string; readonly values: unknown[]; readonly marks: Marks | undefined; readonly typed?: Typed; readonly sqlMode?: Statement<"mysql">["sqlMode"]; readonly options?: object; readonly cast?: unknown; readonly plain?: boolean; readonly rowsAsArray?: boolean | undefined };

/** The rows of a statement on the connection `lend` gives, each as `read` gives it. `end` ends the stream these are of. */
async function* rows(lend: Lend, end: () => Promise<unknown>, server: { texts: boolean }, { text, values, marks, typed, sqlMode, options, cast, plain, rowsAsArray }: Sent, read: (row: any, fields: any) => unknown, signal?: any): AsyncGenerator<any, void, undefined> {
  if (signal?.aborted) throw signal.reason;
  const { on, give, free, halt } = await lend(signal, end), core: AnyClient = on["connection"];
  let halting: Promise<unknown> | undefined;
  let done = false, failed: unknown, fields: unknown, stream: any, stopped: unknown;
  let over: Promise<void> | undefined;
  /** Gives the connection back, once. */
  const finish = () => (over ??= (async () => {
    free?.();
    signal?.removeEventListener("abort", abort);
    core.off("error", gone).off("end", gone);
    await halting;
    // A loop left early closes a connection of its own, which stops the rows nobody asked for. A transaction's reads past them.
    await give(done, failed);
  })());
  /** Ends the rows with an error, now or as soon as there are any. The loop may be between two of them, and never ask for the next. */
  const stop = (error: unknown) => {
    stopped ??= error;
    if (!stream) return;
    stream.destroy(stopped);
    failed ??= stopped;
    finish().catch(() => {});
  };
  const abort = () => {
    // Where the connection outlives the stream, the server stops what it still sends.
    if (stream) halting = halt?.stop(on);
    stop(signal.reason);
  };
  // mysql2 tells the connection that it is gone, and a stream on it nothing.
  const gone = (error?: Error) => stop(error ?? Object.assign(new Error("Connection lost: The server closed the connection."), { code: "PROTOCOL_CONNECTION_LOST" }));
  core.on("error", gone).on("end", gone);
  signal?.addEventListener("abort", abort, { once: true });
  try {
    if (signal) await halt?.ready?.(on);
    if (signal?.aborted) abort();
    if (core["_closing"] || core["_fatalError"]) gone(core["_fatalError"] ?? undefined);
    for (;;) {
      if (stopped) throw stopped;
      const texts = server.texts;
      // Read here, where it is decided: another statement may have found it out since.
      if (texts) unformatted(on);
      if (texts && !options) outside(text, marks ?? []);
      const how = { sql: text, ...options, ...(rowsAsArray && { rowsAsArray }) };
      const command = texts ? core["query"]({ ...how, typeCast: cast, ...PLAIN, sql: await textWith(on, text, sqlMode, { values, marks, ...typed }), [WRITTEN]: { sql: text, values } }) : plain ? core["query"](how) : core["execute"](asPrepared(how, values), values);
      // Told of a stop after the rows have ended, it has nobody else to tell.
      command.on("error", () => {});
      stream = command.stream().on("fields", (f: unknown) => (fields ??= f));
      if (stopped) stream.destroy(stopped);
      try {
        for await (const row of stream) yield read(row, fields);
        break;
      } catch (error) {
        if (texts || !refusesPrepares(error)) throw error;
        // Refused before anything ran.
        server.texts = true;
      }
    }
    done = true;
  } catch (error) {
    done = !signal?.aborted;
    // As it was before its values went into it.
    if ((error as { sql?: string })?.sql) (error as { sql?: string }).sql = text;
    throw (failed = signal?.aborted ? signal.reason : error);
  } finally {
    await finish();
  }
}

export const streamMysql = (lend: Lend, write: (piece: Pieces) => Written, server: { texts: boolean }) => (query: unknown, params?: unknown, options: { signal?: unknown } = {}): AsyncGenerator<any, void, undefined> =>
  cuttable(async function* (end) {
    const piece = pieceOf(query);
    if (piece) {
      const { text, values, marks } = write(piece), how = query instanceof Pending ? Pending.how(query) : {};
      return yield* rows(lend, end, server, { text, values, marks, cast: castDouble, plain: !values.length, rowsAsArray: how.values }, (row) => row, either((params as { signal?: AbortSignal } | undefined)?.signal, how.signal));
    }
    const q = statementOf(query, driver) as Statement<"mysql">;
    streams(q);
    try {
      const { text, values, marks, ...typed } = encode(q, params);
      yield* rows(lend, end, server, { text: sent(q, text), values, marks, typed, sqlMode: q.sqlMode, options: { ...MYSQL2, decimalNumbers: false, jsonStrings: true, typeCast: castMysql2 }, cast: castText }, (row, fields) => mysql2Rows(q, [row], fields, true)[0], options.signal);
    } catch (error) {
      throw named(q, error);
    }
  });
