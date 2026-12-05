// What /play puts in front of a reader who has never seen Reylo: the examples in the strip over the panes, and under the query, the edits each example offers, one click each, that change what Reylo infers. The build (lib/live/play-data.ts) types every edit against the main page's Postgres schema and fails when one no longer applies, when its query errors, or when it leaves the types as they were: a chip that changes nothing would show the reader nothing.

/** The examples in the strip, by slug, in order; every other example is in its menu. An example the page's engine leaves out is left out here too. */
export const FEATURED = ['nested-fetching', 'left-joins', 'json-operators', 'unions', 'old-and-new-values', 'writable-ctes', 'recursive-queries'];

/**
 * One click that changes an example: `from`, which its query (or, for `schema`, the sample schema)
 * holds exactly once, replaced by `to` (a schema's comment that names a type changed with it), never empty, so that the edit can be undone: a line dropped
 * is commented out. A chip is on while the text holds `to` in its place, and a second click puts
 * `from` back.
 */
export type Edit = {
  /** The slug of the example it belongs to. */
  example: string;
  label: string;
  target: 'query' | 'schema';
  from: string;
  to: string;
};

export const EDITS: Edit[] = [
  { example: 'nested-fetching', label: 'Look up by name', target: 'query', from: '\nwhere u.id = :id::int', to: '\nwhere u.name = :name' },
  { example: 'nested-fetching', label: 'Comment out the where', target: 'query', from: '\nwhere u.id = :id::int', to: '\n-- where u.id = :id::int' },
  { example: 'nested-fetching', label: 'Make posts.title nullable', target: 'schema', from: '  title text not null,', to: '  title text,' },
  { example: 'left-joins', label: 'left join → join', target: 'query', from: '\nleft join (', to: '\njoin (' },
  { example: 'left-joins', label: 'Make users.name nullable', target: 'schema', from: '  name text not null,  -- name: string', to: '  name text,  -- name: string | null' },
  { example: 'json-operators', label: 'Require "code"', target: 'schema', from: '"code": { "type": "string" }\n      }\n    }', to: '"code": { "type": "string" }\n      },\n      "required": ["code"]\n    }' },
  { example: 'unions', label: 'limit 1', target: 'query', from: 'limit :limit::int', to: 'limit 1' },
  { example: 'unions', label: "Add 'scroll' to the check", target: 'schema', from: `check (kind in ('click', 'key')),  -- kind: "click" | "key"`, to: `check (kind in ('click', 'key', 'scroll')),  -- kind: "click" | "key" | "scroll"` },
  { example: 'old-and-new-values', label: 'Comment out the where', target: 'query', from: '\nwhere id = :id', to: '\n-- where id = :id' },
  { example: 'writable-ctes', label: 'Comment out the returning', target: 'query', from: '\nreturning id, title', to: '\n-- returning id, title' },
  { example: 'recursive-queries', label: 'Aggregate into an array', target: 'query', from: 'select i from n', to: 'select array_agg(i) as numbers from n' },
];

/** Every place `find` is in `text` as a whole: a fragment that starts or ends in a word starts or ends a token there, so `limit 1` is never found in `limit 10` or `limit 1.5`. */
function places(text: string, find: string): number[] {
  const word = /\w/;
  // What carries a token on past a word: more of it, a decimal point, a `$`.
  const more = /[\w.$]/;
  const out: number[] = [];
  for (let at = text.indexOf(find); at >= 0; at = text.indexOf(find, at + 1)) {
    const before = word.test(find[0]!) && more.test(text[at - 1] ?? '');
    const after = word.test(find.at(-1)!) && more.test(text[at + find.length] ?? '');
    if (!before && !after) out.push(at);
  }
  return out;
}

/** Where `find` is in `text`, where it is there exactly once. */
function once(text: string, find: string): number | undefined {
  const at = places(text, find);
  return at.length === 1 ? at[0] : undefined;
}

/** Whether the edit is made in `text`: `to` there once, and `from` nowhere outside it (`join` → `left join` holds its `from` inside its `to`). */
export function isOn(edit: Edit, text: string): boolean {
  const at = once(text, edit.to);
  if (at === undefined) return false;
  for (const i of places(text, edit.from)) if (i < at || i + edit.from.length > at + edit.to.length) return false;
  return true;
}

/** `text` with the edit made, or undone where it is made; undefined where the text no longer holds the side to replace exactly once. */
export function toggle(edit: Edit, text: string): string | undefined {
  const on = isOn(edit, text);
  const [find, put] = on ? [edit.to, edit.from] : [edit.from, edit.to];
  const at = once(text, find);
  return at === undefined ? undefined : text.slice(0, at) + put + text.slice(at + find.length);
}
