// The `log` option of Reylo's own drivers: each statement a client sends, once it has settled.

/** A statement a client sent, and what came of it. */
export type LogEntry = {
  /** The statement as it was sent. */
  readonly sql: string;
  /** The values bound to it. */
  readonly values: readonly unknown[];
  /** How long it took, in milliseconds, from the call until it settled. */
  readonly ms: number;
  /** How many rows it returned, or wrote, where the database says. */
  readonly rows?: number | undefined;
  /** What it failed with. */
  readonly error?: unknown;
};
/** `true` to print each statement, or a function to be given it. */
export type Log = boolean | ((entry: LogEntry) => void);
export type Logger = (entry: LogEntry) => void;

const shown = (value: unknown): string => {
  const text = typeof value === "bigint" ? String(value) : value instanceof Uint8Array ? `<${value.length} bytes>` : (JSON.stringify(value, (_, v) => (typeof v === "bigint" ? String(v) : v)) ?? String(value));
  return text.length > 100 ? `${text.slice(0, 99)}…` : text;
};
const print: Logger = ({ sql, values, ms, rows, error }) => {
  const came = error ? `failed: ${(error as Error)?.message ?? error}` : rows === undefined ? "" : `${rows} row${rows === 1 ? "" : "s"}`;
  // One line for each, and nothing a terminal would act on: an error's message may quote a value.
  console.log(`${sql.replace(/\s+/g, " ").trim()}${values.length ? ` [${values.map(shown).join(", ")}]` : ""} (${[came, `${ms.toFixed(1)} ms`].filter(Boolean).join(", ")})`.replace(/[\x00-\x1f\x7f-\x9f]+/g, " "));
};

/** What `log` asks for, or undefined for nothing. An error the app's own function throws is reported as one nobody caught, and never fails the statement. */
export function loggerOf(log: Log | undefined): Logger | undefined {
  if (!log) return undefined;
  const to = log === true ? print : log;
  return (entry) => {
    try {
      to(entry);
    } catch (error) {
      queueMicrotask(() => {
        throw error;
      });
    }
  };
}

/** `run()`, logged once it returns or throws. */
export function timed<T>(log: Logger | undefined, sql: string, values: readonly unknown[], run: () => T, rows: (result: T) => number | undefined): T {
  if (!log) return run();
  const from = performance.now();
  try {
    const result = run();
    log({ sql, values, ms: performance.now() - from, rows: rows(result) });
    return result;
  } catch (error) {
    log({ sql, values, ms: performance.now() - from, error });
    throw error;
  }
}
