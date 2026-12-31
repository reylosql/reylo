// Each wrong use of a query's own `query!`, `filter!` and `order_by!` fails the build where it is written, with one
// error that says why: a clause its database refuses, a value of another type, a query no clause can go around.
//
//   DATABASE_URL=<a demo's database> node .github/scripts/rust-filter-errors.ts <demo-reylo | demo-mysql | …>
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";

/** A function's body, what its one error says, and the text the error stands at or names the start of. */
type Case = [body: string, says: string, at: string];

const root = path.resolve(import.meta.dirname, "../..");
const demo = process.argv[2]!;
// The lists of each demo's src/filters.rs.
const people = (term: string, id: string): Case[] => [
  // SQLite alone says where its error is.
  ['let people = people::query!(least = 1); let _ = people::filter!("id > 1 and nme = 1");', "nme", demo === "demo-sqlite" ? "nme" : '"id > 1 and nme = 1"'],
  ['let people = people::query!(least = 1); let _ = people::order_by!("id desc, nme");', "nme", demo === "demo-sqlite" ? "nme" : '"id desc, nme"'],
  [`let people = people::query!(least = 1); let _ = people::filter!("name = ${term}", term = 3);`, "this value goes to a text parameter, and it is `{integer}`", "3"],
  [`let people = people::query!(least = 1); let _ = people::filter!("id = ${id}", id = "3");`, "mismatched types", '"3"'],
];
const cases: Record<string, Case[]> = {
  "demo-reylo": [
    ['let posts = posts::query!(author = 1); let _ = posts::filter!("id > 1 and titel = 1");', 'column "titel" does not exist (42703)', "titel"],
    ['let posts = posts::query!(author = 1); let _ = posts::filter!("tags is null");', 'a clause of posts reads the columns it returns: id, title, status, mood', '"tags is null"'],
    ['let posts = posts::query!(author = 1); let _ = posts::filter!("title ilike");', 'syntax error at or near ")"', '"title ilike"'],
    ['let posts = posts::query!(author = 1); let _ = posts::filter!("true) or (true");', "a clause closes each parenthesis it opens, and ends no statement", ") or"],
    ['let posts = posts::query!(author = 1); let _ = posts::filter!("true; drop table posts");', "a clause closes each parenthesis it opens, and ends no statement", "; drop"],
    ['let posts = posts::query!(author = 1); let _ = posts::filter!("id = $1", 1);', "name each value the clause takes, as `:title`", "$1"],
    ['let posts = posts::query!(author = 1); let _ = posts::order_by!("id limit 1");', "is not supported (42601)", "limit 1"],
    ['let posts = posts::query!(author = 1); let _ = posts::order_by!("count(*)");', "must appear in the GROUP BY clause", '"count(*)"'],
    ['let posts = posts::query!(author = 1); let _ = posts::filter!("title = :title", title = 3);', "this value goes to a text parameter, and it is `{integer}`", "3"],
    ['let posts = posts::query!(author = 1); let _ = posts::filter!("id = :id", id = "3");', "mismatched types", '"3"'],
    ['let posts = posts::query!(author = 1); let _ = posts::filter!("id = 1", id = 1);', "SQL argument count: expected 0, got 1", '"id = 1"'],
    ['let posts = posts::query!(author = 1); let _ = posts::filter!(posts);', 'write the clause\'s SQL in quotes, as posts::filter!("title = :title")', "posts"],
    ['let posts = own_posts::query!(); let _ = posts::filter!("id = 1");', "this clause was checked against another query", 'posts::filter!("id = 1")'],
    ['let posts = posts::Query { author: 1 }; let _ = posts::filter!("id = 1");', "mismatched types", 'posts::filter!("id = 1")'],
    ["let _ = posts::query!();", "posts::query! needs author: write posts::query!(author = …)", "posts::query!()"],
    ["let _ = posts::query!(author = 1, user_id = 1);", "posts::query! takes author: its statement has no :user_id", "user_id"],
    ['let _ = posts::query!(author = "1");', "mismatched types", '"1"'],
    ['let _ = posts::query!("id = 1");', "name each value, as posts::query!(author = …)", '"id = 1"'],
    ["let _ = one::query!(id = 1);", "one can't be filtered: it returns one row at most, so run it as one::Query", "one::query!(id = 1)"],
    ['let gone = 1; let _ = gone::filter!("id = 1");', "gone can't be filtered: it returns no rows, so run it as gone::Query", '"id = 1"'],
    ['let posts = posts::query!(author = 1); let title = "x"; let _ = posts::filter!("title = :title", title);', "pass `title = value` for `:title`", "title"],
    ["let _ = sorted::query!();", "its statement ends with an order by, which a query around it need not keep, so leave that out and sort with sorted::order_by!", "sorted::query!()"],
    ["let _ = latest::query!();", "put the statement in a `from` of its own, since its `distinct on` keeps rows by that order", "latest::query!()"],
    ["let _ = paged::query!();", "its statement ends with a page of its own, so leave that out and page with .limit() and .offset()", "paged::query!()"],
    ["let _ = locked::query!();", "its statement locks the rows it reads", "locked::query!()"],
    ["let _ = wrote::query!();", "its statement writes in its `with`", "wrote::query!()"],
  ],
  "demo-tokio-postgres": [
    ['let things = things::query!(least = 1); let _ = things::filter!("id > 1 and mod = 1");', 'column "mod" does not exist (42703)', "mod = 1"],
    ['let things = things::query!(least = 1); let _ = things::filter!("id = :id", id = "3");', "mismatched types", '"3"'],
  ],
  "demo-mysql": [...people(":term", ":id"), ['let people = people::query!(least = 1); let _ = people::order_by!("count(*)");', "", '"count(*)"'], ["let _ = twice::query!();", 'it returns two columns named "ID": name one with `as`', "twice::query!()"], ["let _ = found::query!();", "its database refuses a query around it: Incorrect usage/placement of 'SQL_CALC_FOUND_ROWS'", "found::query!()"]],
  "demo-sqlite": [...people(":term", ":id"), ['let people = people::query!(least = 1); let _ = people::order_by!("count(*)");', "misuse of aggregate", '"count(*)"'], ["let _ = cased::query!();", "a query around it names its column id ID: write `as id` after it", "cased::query!()"]],
  "demo-tiberius": [
    ['let orders = orders::query!(user = 1); let _ = orders::filter!("id > 1 and nme = 1");', "Invalid column name 'nme'", '"id > 1 and nme = 1"'],
    ['let orders = orders::query!(user = 1); let _ = orders::filter!("name = @term", term = 3);', "this value goes to a text parameter, and it is `{integer}`", "3"],
    ['let orders = orders::query!(user = 1); let _ = orders::filter!("id = @id", id = "3");', "mismatched types", '"3"'],
    ["let _ = sorted::query!();", "so leave that out and sort with sorted::order_by!", "sorted::query!()"],
    ["let _ = paged::query!();", "its statement ends with a page of its own", "paged::query!()"],
    ["let _ = hinted::query!();", "Reylo adds to a statement it reads as one select, with no `option` or `for` at its end", "hinted::query!()"],
    ["let _ = took::query!();", "Reylo adds to a statement it reads as one select", "took::query!()"],
  ],
  "demo-clickhouse": [...people("{term:String}", "{id:UInt64}"), ["let _ = sorted::query!();", "so leave that out and sort with sorted::order_by!", "sorted::query!()"], ["let _ = paged::query!();", "its statement ends with a page of its own", "paged::query!()"], ["let _ = latest::query!();", "since its `distinct on` or `limit by` keeps rows by that order", "latest::query!()"], ["let _ = numbered::query!(reylo_2 = 1);", "it names a parameter reylo_2, as Reylo names a filter's", "numbered::query!(reylo_2 = 1)"], ["let _ = kept::query!();", "it doesn't read this one so", "kept::query!()"]],
};
/** The lists no clause can go around. */
const refused: Record<string, string> = {
  "demo-reylo": `
#[reylo::sql("select id, title from posts order by id")]
mod sorted {}
#[reylo::sql("select distinct on (author_id) author_id, id from posts order by author_id, id desc")]
mod latest {}
#[reylo::sql("select id, title from posts limit 5")]
mod paged {}
#[reylo::sql("select id, title from posts for update")]
mod locked {}
#[reylo::sql("select id, title from posts where id = :id")]
mod one {}
#[reylo::sql("delete from posts where id = :id")]
mod gone {}
#[reylo::sql("with gone as (delete from posts returning id) select id from gone")]
mod wrote {}`,
  "demo-mysql": `
#[reylo::sql("select id, name as ID from users")]
mod twice {}
#[reylo::sql("select sql_calc_found_rows id, name from users")]
mod found {}`,
  "demo-sqlite": `
#[reylo::sql("select ID, name from users")]
mod cased {}`,
  "demo-tiberius": `
#[reylo::sql("select id, total from orders order by id")]
mod sorted {}
#[reylo::sql("select top 5 id, total from orders")]
mod paged {}
#[reylo::sql("select id, total from orders option (recompile)")]
mod hinted {}
#[reylo::sql("with old as (select top 1 id from orders order by id) delete from old output deleted.id")]
mod took {}`,
  "demo-clickhouse": `
#[reylo::sql("select id, total from orders order by id")]
mod sorted {}
#[reylo::sql("select id, total from orders limit 5")]
mod paged {}
#[reylo::sql("select id, user_id from orders order by id desc limit 1 by user_id")]
mod latest {}
#[reylo::sql("select id, total from orders where id <> {reylo_2:UInt64}")]
mod numbered {}
#[reylo::sql("select id, total from orders settings additional_result_filter = 'id > 2'")]
mod kept {}`,
};
const own = cases[demo];
if (!own) throw new Error(`name a demo: ${Object.keys(cases).join(", ")}`);

const file = path.join("rust", demo, "src/filters.rs"), source = path.join(root, file);
const before = readFileSync(source, "utf8");
const head = `${before.trimEnd()}\n${refused[demo] ?? ""}\n`;
const first = head.split("\n").length;
const lines = own.map(([body], i) => `#[allow(dead_code)] fn refused_${i}() { ${body} }`);
let ran;
try {
  writeFileSync(source, `${head}${lines.join("\n")}\n`);
  ran = spawnSync("cargo", ["check", "-q", "-p", demo, "--features", "live", "--message-format=json"], { cwd: root, encoding: "utf8", maxBuffer: 1 << 28 });
} finally {
  writeFileSync(source, before);
}

type Span = { file_name: string; line_start: number; column_start: number; is_primary: boolean; expansion: { span: Span } | null };
type Said = { message: string; level: string; rendered: string; spans: Span[] };
const errors = ran.stdout.split("\n").filter(Boolean).map((line) => JSON.parse(line) as { reason: string; message: Said }).filter((m) => m.reason === "compiler-message" && m.message.level === "error").map((m) => m.message);
/** Where the crate's own code has it: a macro's own place is in what expands it. */
const written = (span: Span): Span => (span.expansion ? written(span.expansion.span) : span);
const at = (e: Said) => e.spans.filter((s) => s.is_primary).map(written).filter((s) => s.file_name === file);
let failed = 0;
const fail = (why: string, said: Said[]) => {
  failed++;
  console.error(`::error::${why}\n${said.map((e) => e.rendered).join("\n")}`);
};
for (const [i, [body, says, text]] of own.entries()) {
  const line = first + i, mine = errors.filter((e) => at(e).some((s) => s.line_start === line));
  if (mine.length !== 1) fail(`${body} has ${mine.length} errors, and should have one`, mine);
  else if (!mine[0]!.message.includes(says)) fail(`${body} says another thing than: ${says}`, mine);
  else {
    // The column the message names inside the text, else where the error stands.
    const column = lines[i]!.lastIndexOf(text) + 1, named = new RegExp(`at ${file}:${line}:(\\d+)$`, "m").exec(mine[0]!.message);
    const found = named ? Number(named[1]) : at(mine[0]!)[0]!.column_start;
    if (found !== column) fail(`${body} has its error at column ${found}, and should have it at ${column}, ${text}`, mine);
  }
}
const others = errors.filter((e) => e.spans.length && !at(e).some((s) => s.line_start >= first));
if (others.length) fail("errors stand outside the wrong uses", others);
if (failed) process.exit(1);
console.log(`${demo}: ${own.length} wrong uses, each with one error where it is written`);
