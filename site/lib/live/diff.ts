// What changed between the types a reader saw and the types an edit gave them, so the types pane (lib/live/app.tsx) can flash it: each new line's new words, or the whole line where something was only taken out of it (a `| null` gone). Lines are matched by their longest common subsequence, then the words of each changed line against the line it replaced.

/** For a line of the new text, by its index, the character ranges that are new in it, or `line` where it changed with nothing added. */
export type Marks = Map<number, [number, number][] | 'line'>;

/** The pairs of indexes, in order, of a longest common subsequence of `a` and `b`. */
function common<T>(a: T[], b: T[]): [number, number][] {
  const n = a.length;
  const m = b.length;
  const table = Array.from({ length: n + 1 }, () => new Uint16Array(m + 1));
  for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) table[i]![j] = a[i] === b[j] ? table[i + 1]![j + 1]! + 1 : Math.max(table[i + 1]![j]!, table[i]![j + 1]!);
  const pairs: [number, number][] = [];
  for (let i = 0, j = 0; i < n && j < m; ) {
    if (a[i] === b[j]) pairs.push([i++, j++]);
    else if (table[i + 1]![j]! >= table[i]![j + 1]!) i++;
    else j++;
  }
  return pairs;
}

const WORD = /\s+|[A-Za-z_$][\w$]*|\d+(?:\.\d+)?|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|./g;

/** The ranges of `line`'s words that `before` does not have where they stand; where words were only taken out, the word before the first gap (`number` where `| null` was). */
function newWords(before: string, line: string): [number, number][] {
  const a = before.match(WORD) ?? [];
  const b = [...line.matchAll(WORD)];
  const pairs = common(a, b.map((m) => m[0]));
  const kept = new Set(pairs.map(([, j]) => j));
  const ranges: [number, number][] = [];
  if (kept.size === b.length) {
    // Nothing added: the last kept word that isn't space before the first word of `before` that went.
    const gone = a.findIndex((_, i) => !pairs.some(([k]) => k === i));
    const prior = pairs.filter(([i, j]) => i < gone && /\S/.test(b[j]![0])).at(-1);
    if (prior) ranges.push([b[prior[1]]!.index!, b[prior[1]]!.index! + b[prior[1]]![0].length]);
    return ranges;
  }
  b.forEach((m, j) => {
    if (kept.has(j) || /^\s+$/.test(m[0])) return;
    const start = m.index!;
    const end = start + m[0].length;
    const last = ranges.at(-1);
    // Words new together, with only space between them, flash as one.
    if (last && /^\s*$/.test(line.slice(last[1], start))) last[1] = end;
    else ranges.push([start, end]);
  });
  return ranges;
}

/** What is new in `next` against `prev`, by line. */
export function changes(prev: string, next: string): Marks {
  const a = prev.split('\n');
  const b = next.split('\n');
  const marks: Marks = new Map();
  const pairs = [...common(a, b), [a.length, b.length] as [number, number]];
  let i = 0;
  let j = 0;
  for (const [pi, pj] of pairs) {
    // The lines between two matched ones: each new one against the old one in its place, if any.
    for (let k = 0; j + k < pj; k++) {
      const line = b[j + k]!;
      const old = i + k < pi ? a[i + k] : undefined;
      if (old === undefined) {
        const indent = /^\s*/.exec(line)![0].length;
        if (line.length > indent) marks.set(j + k, [[indent, line.length]]);
        continue;
      }
      const ranges = newWords(old, line);
      marks.set(j + k, ranges.length ? ranges : 'line');
    }
    // Lines only taken out: the line before where they were (or after, at the top) flashes whole.
    if (pj === j && pi > i) {
      const at = j > 0 ? j - 1 : pj;
      if (at < b.length && !marks.has(at)) marks.set(at, 'line');
    }
    i = pi + 1;
    j = pj + 1;
  }
  return marks;
}
