// What a SQLite-backed Durable Object's storage runs. Its `sql.exec` refuses an empty statement ("SQL
// code did not contain a statement"): a `;` with only spacing and comments before it, or comments
// after the last statement, which SQLite itself, and every other SQLite client, runs as nothing. A
// migration (src/migrate.ts) or a query (src/drivers-sqlite.ts) whose text ends in a comment would
// stop the object where it runs everywhere else, so both send their text through here. It runs
// inside a Durable Object, so it imports nothing.

// SQLite's spacing, as `tokenize.c` starts a run of it (`engine/core/src/lexical.rs`): a vertical tab
// or a byte-order mark is kept as text, which keeps the statement around it.
const SPACING = /[ \t\n\f\r]/;

/**
 * `sql` without its empty statements, read as SQLite reads it: each `;` with nothing but spacing and
 * comments before it, back to the `;` before, goes with that spacing and those comments, and so do
 * comments after the last statement. Everything else is kept as written, comments in a statement
 * included. A quote that never closes, which SQLite refuses, leaves the text as written.
 */
export function withoutEmptyStatements(sql: string, migration?: string): string {
  if (migration !== undefined && sql.includes("\0")) throw new Error(`reylo: migration ${migration}: SQL can't contain a NUL character`);
  let out = "";
  // Where the statement being read starts, and whether it holds anything but spacing and comments.
  let from = 0;
  let empty = true;
  const head: string[] = [];
  let moduleDepth = 0;
  let k = 0;
  while (k < sql.length) {
    const c = sql[k]!;
    if (c === "-" && sql[k + 1] === "-") {
      const end = sql.indexOf("\n", k);
      k = end < 0 ? sql.length : end;
    } else if (c === "/" && sql[k + 1] === "*") {
      // A block comment ends at its first `*/`, and one that never ends runs to the end of the text.
      const end = sql.indexOf("*/", k + 2);
      k = end < 0 ? sql.length : end + 2;
    } else if (SPACING.test(c)) {
      k++;
    } else if (c === ";" && moduleDepth === 0) {
      if (!empty) out += sql.slice(from, k + 1);
      from = k + 1;
      empty = true;
      head.length = 0;
      k++;
    } else {
      empty = false;
      if (c === "'" || c === '"' || c === "`" || c === "[") {
        // A string or a name: a doubled quote is one quote of its text, and `[…]` ends at its first `]`.
        const close = c === "[" ? "]" : c;
        let end = sql.indexOf(close, k + 1);
        while (close !== "]" && end >= 0 && sql[end + 1] === close) end = sql.indexOf(close, end + 2);
        if (end < 0) return sql;
        k = end + 1;
      } else if (migration !== undefined && /[A-Za-z_\x80-\uFFFF]/.test(c) && c !== "\uFEFF") {
        // A `$` within a SQLite identifier belongs to that name.
        const start = k;
        k++;
        while (k < sql.length && /[A-Za-z0-9_$\x80-\uFFFF]/.test(sql[k]!)) k++;
        if (head.length < 6) head.push(sql.slice(start, k).toUpperCase());
      } else if (migration !== undefined && c === "(" && (moduleDepth || /^(?:EXPLAIN (?:QUERY PLAN )?)?CREATE VIRTUAL TABLE(?: |$)/.test(head.join(" ")))) {
        // SQLite gives the module raw arguments, which can include semicolons and variables.
        moduleDepth++;
        k++;
      } else if (c === ")" && moduleDepth) {
        moduleDepth--;
        k++;
      } else if (migration !== undefined && /[?:@$#]/.test(c)) {
        // The synchronous Durable Object deploy has no WebAssembly. As in check_script in
        // engine/migrate/src/sql.rs, only migrations run without bindings, not app queries.
        const param = /^(?:\?\d*|[:@$#](?:::)*[A-Za-z0-9_$\x80-\uFFFF](?:[A-Za-z0-9_$\x80-\uFFFF]|::)*(?:\([^)\x09-\x0d ]*\))?)/.exec(sql.slice(k));
        if (param && !moduleDepth) throw new Error(`reylo: migration ${migration} has an unbound SQLite parameter '${param[0]}': write a literal value or explicit NULL instead`);
        k += param?.[0].length ?? 1;
      } else {
        k++;
      }
    }
  }
  if (!empty) out += sql.slice(from);
  return out;
}
