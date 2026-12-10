// A table's `create table` statement, read out of a schema's DDL by the table's name: what the playground's editor shows when the reader hovers a table's name in the query (lib/live/editor.ts).

const escape = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** The `create table` statement of `name` in `ddl`, through its closing parenthesis and semicolon; undefined where `ddl` creates no table of that name. */
export function tableDefinition(ddl: string, name: string): string | undefined {
  const head = new RegExp(`create\\s+(?:unlogged\\s+)?table\\s+(?:if\\s+not\\s+exists\\s+)?(?:"?public"?\\.)?"?${escape(name)}"?\\s*\\(`, 'i').exec(ddl);
  if (!head) return undefined;
  // The statement ends at the parenthesis that closes the one it opens, quotes and comments skipped.
  let depth = 0;
  for (let i = head.index + head[0].length - 1; i < ddl.length; i++) {
    const c = ddl[i];
    if (c === "'") i = ddl.indexOf("'", i + 1) < 0 ? ddl.length : ddl.indexOf("'", i + 1);
    else if (c === '-' && ddl[i + 1] === '-') i = ddl.indexOf('\n', i) < 0 ? ddl.length : ddl.indexOf('\n', i);
    else if (c === '(') depth++;
    else if (c === ')' && --depth === 0) {
      const semicolon = /^\s*;/.exec(ddl.slice(i + 1));
      return ddl.slice(head.index, i + 1 + (semicolon ? semicolon[0].length : 0));
    }
  }
  return undefined;
}
