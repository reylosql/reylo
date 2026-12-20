import { useState, type CSSProperties, type ReactNode } from 'react';
import data from 'virtual:home-examples';
import { Foot, Install, Nav } from '@/components/home-chrome';
import type { HomeVariant, Line } from '@/lib/home-examples';
import { githubUrl } from '@/lib/layout.shared';
import '@/components/home-landing.css';
import '@/components/rust-landing.css';

/*
 * Reylo for Rust's landing page, at /rust (app/routes/rust.tsx), in the Migrate landing's and the
 * homepage's language (the `.ml` and `.rh` styles): a hero split in half, the words and `cargo add
 * reylo` on the left and on the right the intro's main.rs with the members the editor offers on the
 * row it returns; then one row per feature, its words beside real code or output, the sides
 * alternating; then the install again. Every statement, type and error is the docs' own: the hero's
 * and the dialects' from `virtual:home-examples` (lib/home-examples.ts, captured), the rest from
 * content/docs/rust.mdx and migrate-usage.mdx, highlighted below as the docs highlight Rust.
 * Nothing reads the scroll position, and nothing plays by itself.
 */

const DOCS = '/docs/rust';
const INSTALL = 'cargo add reylo';

export function RustLanding({ stars }: { stars?: number }) {
  return (
    <div className="ml rh rl">
      <Nav
        stars={stars}
        links={[
          ['Docs', DOCS],
          ['Migrate', '/migrate'],
          ['Blog', '/blog'],
        ]}
      />
      <Hero />
      <Rows />
      <div className="rh-cta-sep" aria-hidden="true" />
      <section className="ml-end rl-end">
        <h2>Ship faster with Reylo</h2>
        <Install centered docs={DOCS} command={INSTALL} />
      </section>
      <Foot
        links={[
          ['Docs', DOCS],
          ['TypeScript', '/typescript'],
          ['CLI', '/docs/reylo/cli'],
          ['Migrate', '/migrate'],
          ['Reylo', '/'],
          ['GitHub', githubUrl],
          ['crates.io', 'https://crates.io/crates/reylo'],
        ]}
      />
    </div>
  );
}

/* ── The hero ───────────────────────────────────────────────────────────── */

function Hero() {
  return (
    <header className="ml-hero rh-hero-split rl-hero">
      <div className="ml-hero-words">
        <h1 className="ml-h1 rh-h1 rl-h1">
          <span>Reylo</span> <em>for Rust</em>
        </h1>
        <p className="ml-lede">Type SQL in Rust from your live database as your crate compiles, and run it on sqlx.</p>
        <Install docs={DOCS} command={INSTALL} />
      </div>
      <div className="ml-hero-visual">
        <HeroMain />
      </div>
    </header>
  );
}

/**
 * The intro's main.rs (content/docs/index.mdx), and under `author.` on its last line the members the
 * editor offers, with their types, as the docs draw a completion over Rust (components/completion.tsx).
 */
function HeroMain() {
  const { rs, completion } = data.intro;
  const style = { '--rl-line': rs.length, '--rl-col': completion.at, '--rl-rows': completion.items.length } as CSSProperties;
  return (
    <div className="ml-win rl-hero-win" style={style}>
      <Bar file="src/main.rs" />
      <pre className="rl-code rl-hero-code">
        <Code lines={rs} />
      </pre>
      <div className="rl-complete" aria-label="Completions">
        <ul>
          {completion.items.map(([name, type]) => (
            <li key={name}>
              <span>{name}</span>
              <span>{type}</span>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}

/* ── The rows ───────────────────────────────────────────────────────────── */

function Rows() {
  const rows: { title: ReactNode; visual: ReactNode; body: ReactNode }[] = [
    {
      title: 'Checked as your crate compiles',
      visual: <Errors />,
      body: <p>A statement your database refuses fails to compile, at its line and column, with the database's own error. So does a misspelled parameter.</p>,
    },
    {
      title: 'Your own sqlx pool',
      visual: <Running />,
      body: (
        <p>
          Queries run on your pool, a connection, or a transaction. <code>.run()</code> returns what the statement's cardinality says: one row, an <code>Option</code>, a <code>Vec</code>, or the rows a write changed.
        </p>
      ),
    },
    {
      title: 'Enums from your database',
      visual: <Enums />,
      body: (
        <p>
          A Postgres enum, a MySQL <code>ENUM</code>, or a <code>CHECK</code> that lists values is a Rust enum, its variants checked as the crate compiles.
        </p>
      ),
    },
    {
      title: 'Postgres, MySQL, and SQLite',
      visual: <Dialects />,
      body: <p>Each typed in its own dialect, down to the JSON it builds. ClickHouse and SQL Server work from TypeScript, since sqlx has no driver for either.</p>,
    },
    {
      title: 'Migrations from your app',
      visual: <Migrations />,
      body: (
        <p>
          The <code>reylo::migrate!()</code> macro compiles your <a href="/migrate">Reylo Migrate</a> migrations into the crate and runs them on your pool.
        </p>
      ),
    },
    {
      title: 'Codegen and build scripts',
      visual: <Codegen />,
      body: (
        <p>
          Write every query's module to one file with <code>reylo generate:rust-sqlx</code>: no proc macro, and no database at build time. Or write it from <code>build.rs</code>, and commit nothing generated.
        </p>
      ),
    },
  ];
  return rows.map((r, i) => (
    <section key={i} className={i % 2 ? 'ml-row ml-flip rl-row' : 'ml-row rl-row'}>
      <div className="ml-row-text">
        <span className="ml-num">{String(i + 1).padStart(2, '0')}</span>
        <h2>{r.title}</h2>
        {r.body}
      </div>
      <div className="ml-row-visual">{r.visual}</div>
    </section>
  ));
}

/* 01: the errors a compile gives, from rust.mdx's Errors and Build scripts, in rustc's colours. */

/** A line of a terminal: its runs, each with the class of its colour (`er` red, `b` bold, `bl` blue, `ps` the prompt, `c` the command typed at it). */
type Run = [text: string, cls?: 'er' | 'b' | 'bl' | 'ps' | 'c'];
const CARGO_BUILD: Run[] = [['$ ', 'ps'], ['cargo build', 'c']];

const ERRORS: { name: string; lines: Run[][] }[] = [
  {
    name: 'Column',
    lines: [
      CARGO_BUILD,
      [['error', 'er'], [': column "nme" does not exist (42703)', 'b']],
      [['       at src/main.rs:2:16', 'b']],
      [[' --> ', 'bl'], ['src/main.rs:1:14']],
      [['  |', 'bl']],
      [['1 |', 'bl'], ['   #[reylo::sql("']],
      [['  |', 'bl'], ['  ______________^', 'er']],
      [['2 |', 'bl'], [' |', 'er'], ['     select id, nme']],
      [['3 |', 'bl'], [' |', 'er'], ['     from users where id = :id::int']],
      [['4 |', 'bl'], [' |', 'er'], [' ")]']],
      [['  |', 'bl'], [' |_^', 'er']],
    ],
  },
  {
    name: 'Parameter',
    lines: [
      CARGO_BUILD,
      [['error[E0560]', 'er'], [': struct `Params` has no field named `user_id`', 'b']],
      [[' --> ', 'bl'], ['src/main.rs:4:34']],
      [['  |', 'bl']],
      [['4 |', 'bl'], ['     let user = get_user::Query { user_id: 1 }.run(&pool).await?;']],
      [['  |', 'bl'], ['                                  ^^^^^^^ `Params` does not have this field', 'er']],
      [['  |', 'bl']],
      [['  = ', 'bl'], ['note', 'b'], [': available fields are: `id`']],
    ],
  },
  {
    name: 'Build script',
    lines: [
      CARGO_BUILD,
      [['error', 'er'], [': app@0.1.0: src/queries/get_user.sql:1:12: column "nme" does not exist (42703)']],
      [['error', 'er'], [': build script logged errors']],
    ],
  },
];

function Errors() {
  const [at, setAt] = useState(0);
  return (
    <div className="ml-win ml-terminal rl-term">
      <Bar terminal />
      <Tabs names={ERRORS.map((e) => e.name)} at={at} onPick={setAt} />
      <Stack at={at}>
        {ERRORS.map((e) => (
          <pre key={e.name} className="rl-code">
            {e.lines.map((line, i) => (
              <span key={i} className="rl-line">
                {line.map(([text, cls], j) => (
                  <span key={j} className={cls ? `rl-${cls}` : undefined}>
                    {text}
                  </span>
                ))}
                {'\n'}
              </span>
            ))}
          </pre>
        ))}
      </Stack>
    </div>
  );
}

/* 02: `.run()` on the pool, in a transaction, and `.stream()`. */

function Running() {
  return <TabbedFile file="src/main.rs" panels={[['Pool', SAMPLES.pool], ['Transaction', SAMPLES.transaction], ['Stream', SAMPLES.stream]]} />;
}

/* 03: enums, from a Postgres enum type, a CHECK's list, one query's into another's, and the crate's own. */

function Enums() {
  return <TabbedFile file="src/main.rs" panels={[['Enum types', SAMPLES.enumType], ['CHECK lists', SAMPLES.enumCheck], ['Casts', SAMPLES.enumCast], ['Your own enum', SAMPLES.enumOwn]]} />;
}

/* 04: one statement in each dialect, JSON aggregation, which each writes its own way, over its Rust types. */

const DIALECTS = [
  ['postgres', 'Postgres'],
  ['mysql', 'MySQL'],
  ['sqlite', 'SQLite'],
] as const;

function Dialects() {
  const [at, setAt] = useState(0);
  const example = data.examples.find((e) => e.id === 'json');
  if (!example) return null;
  const shown = DIALECTS.filter(([d]) => example.variants[d]?.rust && !('error' in example.variants[d]!.rust!));
  const variant = (d: (typeof DIALECTS)[number][0]) => example.variants[d] as HomeVariant;
  return (
    <div className="ml-pair rl-pair rl-dialects">
      <div className="ml-win ml-editor rl-top">
        <Bar file={variant(shown[0]![0]).file} />
        <Tabs names={shown.map(([, name]) => name)} at={at} onPick={setAt} />
        <Stack at={at}>
          {shown.map(([d]) => (
            <pre key={d} className="rl-code">
              <Code lines={variant(d).sql} />
            </pre>
          ))}
        </Stack>
      </div>
      <div className="ml-win ml-under rl-bottom rl-types">
        <Bar label="Rust types" />
        <Stack at={at}>
          {shown.map(([d]) => {
            const rust = variant(d).rust as { params?: Line[]; returns: Line[] };
            return (
              <div key={d}>
                {rust.params && (
                  <>
                    <div className="rl-label">Params</div>
                    <pre className="rl-code">
                      <Code lines={rust.params} />
                    </pre>
                  </>
                )}
                <div className="rl-label">Returns</div>
                <pre className="rl-code">
                  <Code lines={rust.returns} />
                </pre>
              </div>
            );
          })}
        </Stack>
      </div>
    </div>
  );
}

/* 05: the demo's migration, over the app that runs it. */

function Migrations() {
  return (
    <div className="ml-pair rl-pair">
      <div className="ml-win ml-editor rl-top rl-migration">
        <Bar file="reylo/migrations/20260101000000_notes.sql" />
        <pre className="rl-code">
          <Code lines={unpack(SAMPLES.migration)} />
        </pre>
      </div>
      <div className="ml-win ml-under rl-bottom">
        <Bar file="src/main.rs" />
        <pre className="rl-code">
          <Code lines={[...unpack(SAMPLES.migrateRun), [], ...unpack(SAMPLES.migrateStatus)]} />
        </pre>
      </div>
    </div>
  );
}

/* 06: the files `reylo generate:rust-sqlx` reads and writes, or a build script, over the main.rs that uses each. */

/** The layout rust.mdx's Codegen draws: each file, and beside it what it is. */
const TREE: [path: string, note: string][] = [
  ['src/', ''],
  ['  main.rs', 'mod queries;'],
  ['  queries.rs', 'written by reylo generate'],
  ['  queries/', ''],
  ['    users/', ''],
  ['      get_user.sql', 'queries::get_user'],
  ['    posts/', ''],
  ['      list_posts.sql', 'queries::list_posts'],
];

function Codegen() {
  const [at, setAt] = useState(0);
  return (
    <div className="ml-pair rl-pair">
      <div className="ml-win ml-editor rl-top">
        {at === 0 ? <Bar label="Project" /> : <Bar file="build.rs" />}
        <Tabs names={['reylo generate', 'Build script']} at={at} onPick={setAt} />
        <Stack at={at}>
          <pre className="rl-code">
            {TREE.map(([path, note]) => (
              <span key={path} className="rl-line">
                {path.padEnd(22)}
                <span className="rl-mu">{note}</span>
                {'\n'}
              </span>
            ))}
          </pre>
          <pre className="rl-code">
            <Code lines={unpack(SAMPLES.buildRs)} />
          </pre>
        </Stack>
      </div>
      <div className="ml-win ml-under rl-bottom">
        <Bar file="src/main.rs" />
        <Stack at={at}>
          <pre className="rl-code">
            <Code lines={unpack(SAMPLES.generateUse)} />
          </pre>
          <pre className="rl-code">
            <Code lines={unpack(SAMPLES.buildInclude)} />
          </pre>
        </Stack>
      </div>
    </div>
  );
}

/* ── Windows and code ───────────────────────────────────────────────────── */

function FileIcon() {
  return (
    <svg viewBox="0 0 16 16" aria-hidden="true">
      <path d="M4.5 1.75h4.75l3.25 3.25v8.5a.75.75 0 0 1-.75.75h-7.25a.75.75 0 0 1-.75-.75v-11a.75.75 0 0 1 .75-.75z M9.25 1.75v3.25h3.25" />
    </svg>
  );
}

function TermIcon() {
  return (
    <svg className="ml-term-icon" viewBox="0 0 16 16" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="m3.5 4.75 3.5 3.25-3.5 3.25" />
      <path d="M8.5 11.25h4" />
    </svg>
  );
}

/** A window's title bar: a file's icon and name, a terminal's prompt icon and directory, or a plain label. */
function Bar({ file, terminal, label }: { file?: string; terminal?: boolean; label?: string }) {
  return (
    <div className="ml-bar">
      {terminal ? (
        <>
          <TermIcon />
          ~/app
        </>
      ) : file ? (
        <>
          <FileIcon />
          {file}
        </>
      ) : (
        label
      )}
    </div>
  );
}

/** Tabs across a window, under its bar; none turns by itself. */
function Tabs({ names, at, onPick }: { names: string[]; at: number; onPick: (i: number) => void }) {
  return (
    <div className="ml-tabs" role="tablist">
      {names.map((name, i) => (
        <button key={name} type="button" role="tab" aria-selected={i === at} className={i === at ? 'on' : undefined} onClick={() => onPick(i)}>
          {name}
        </button>
      ))}
    </div>
  );
}

/** The panels of a window's tabs, the chosen one shown and the window as tall as it. */
function Stack({ at, children }: { at: number; children: ReactNode[] }) {
  return (
    <div className="rl-stack">
      {children.map((child, i) => (
        <div key={i} className="rl-panel" data-on={i === at || undefined}>
          {child}
        </div>
      ))}
    </div>
  );
}

/** One file, its samples as tabs. */
function TabbedFile({ file, panels }: { file: string; panels: [name: string, sample: Packed][] }) {
  const [at, setAt] = useState(0);
  return (
    <div className="ml-win rl-file">
      <Bar file={file} />
      <Tabs names={panels.map(([name]) => name)} at={at} onPick={setAt} />
      <Stack at={at}>
        {panels.map(([name, sample]) => (
          <pre key={name} className="rl-code">
            <Code lines={unpack(sample)} />
          </pre>
        ))}
      </Stack>
    </div>
  );
}

/** Highlighted lines, each token in its colour by day and by night, following the active theme. */
function Code({ lines }: { lines: Line[] }) {
  return lines.map((line, i) => (
    <span key={i} className="rl-line">
      {line.map(([text, light, dark], j) => (
        <span key={j} className="rl-tok" style={{ '--l': light, '--d': dark } as CSSProperties}>
          {text}
        </span>
      ))}
      {'\n'}
    </span>
  ));
}

/** A sample's lines, as lib/home-examples.ts writes them: each token its text and its colour by day and by night. */
const unpack = (sample: Packed): Line[] => sample.map((line) => line.map(([text, c]) => [text, PALETTE[c]![0], PALETTE[c]![1]] as Line[number]));

/* ── The samples ────────────────────────────────────────────────────────── */

/**
 * The code samples, highlighted with the docs' themes (Shiki's github-light and github-dark):
 * lines of [text, colour] tokens, the colour an index into the palette's pairs. Each is the docs'
 * own (content/docs/rust.mdx, migrate-usage.mdx), a line wider than its window broken as the docs
 * break their longer ones.
 */
type Packed = [text: string, color: number][][];

const PALETTE: [light: string, dark: string][] = [["#6A737D","#6A737D"],["#D73A49","#F97583"],["#24292E","#E1E4E8"],["#6F42C1","#B392F0"],["#005CC5","#79B8FF"],["#032F62","#9ECBFF"]];
const SAMPLES = {
  pool: [[["// count: count_users::Row",0]],[["let",1],[" count ",2],["=",1],[" ",2],["count_users",3],["::",1],["Query",3],[".",1],["run",3],["(",2],["&",1],["pool)",2],[".await?",1],[";",2]],[],[["// user: Option<get_user::Row>",0]],[["let",1],[" user ",2],["=",1],[" ",2],["get_user",3],["::",1],["Query",3],[" { id",2],[":",1],[" ",2],["1",4],[" }",2],[".",1],["run",3],["(",2],["&",1],["pool)",2],[".await?",1],[";",2]],[],[["// posts: Vec<posts_by_user::Row>",0]],[["let",1],[" posts ",2],["=",1],[" ",2],["posts_by_user",3],["::",1],["Query",3],[" { user_id",2],[":",1],[" ",2],["1",4],[" }",2],[".",1],["run",3],["(",2],["&",1],["pool)",2],[".await?",1],[";",2]],[],[["// changed: u64",0]],[["let",1],[" changed ",2],["=",1],[" ",2],["rename_user",3],["::",1],["Query",3],[" { name",2],[":",1],[" ",2],["\"ada\"",5],[", id",2],[":",1],[" ",2],["1",4],[" }",2]],[["    ",2],[".",1],["run",3],["(",2],["&",1],["pool)",2],[".await?",1],[";",2]]],
  transaction: [[["let",1],[" ",2],["mut",1],[" tx ",2],["=",1],[" pool",2],[".",1],["begin",3],["()",2],[".await?",1],[";",2]],[["let",1],[" user ",2],["=",1],[" ",2],["get_user",3],["::",1],["Query",3],[" { id",2],[":",1],[" ",2],["1",4],[" }",2],[".",1],["run",3],["(",2],["&mut",1],[" ",2],["*",1],["tx)",2],[".await?",1],[";",2]],[["tx",2],[".",1],["commit",3],["()",2],[".await?",1],[";",2]]],
  stream: [[["use",1],[" ",2],["futures_util",3],["::",1],["TryStreamExt",3],[";",2]],[],[["#[reylo",2],["::",1],["sql(",2],["\"",5]],[["    select id, title from posts",5]],[["    where user_id = :user_id::int order by id",5]],[["\"",5],[")]",2]],[["pub",1],[" ",2],["mod",1],[" ",2],["posts_by_user",3],[" {}",2]],[],[["let",1],[" ",2],["mut",1],[" posts ",2],["=",1],[" ",2],["posts_by_user",3],["::",1],["Query",3],[" { user_id",2],[":",1],[" ",2],["1",4],[" }",2],[".",1],["stream",3],["(",2],["&",1],["pool);",2]],[["while",1],[" ",2],["let",1],[" ",2],["Some",3],["(post) ",2],["=",1],[" posts",2],[".",1],["try_next",3],["()",2],[".await?",1],[" {",2]],[["    ",2],["println!",3],["(",2],["\"{}\"",5],[", post",2],[".",1],["title);",2]],[["}",2]]],
  enumType: [[["#[reylo",2],["::",1],["sql(",2],["\"",5]],[["    select id, name from users where role = :role order by id",5]],[["\"",5],[")]",2]],[["pub",1],[" ",2],["mod",1],[" ",2],["users_by_role",3],[" {}",2]],[],[["let",1],[" role ",2],["=",1],[" ",2],["users_by_role",3],["::",1],["UserRole",3],["::",1],["Admin",3],[";",2]],[["let",1],[" admins ",2],["=",1],[" ",2],["users_by_role",3],["::",1],["Query",3],[" { role }",2],[".",1],["run",3],["(",2],["&",1],["pool)",2],[".await?",1],[";",2]],[["let",1],[" label ",2],["=",1],[" ",2],["users_by_role",3],["::",1],["UserRole",3],["::",1],["Admin",3],[".",1],["label",3],["(); ",2],["// \"admin\"",0]]],
  enumCheck: [[["// posts.status text not null check (status in ('draft', 'published'))",0]],[["#[reylo",2],["::",1],["sql(",2],["\"select id, status from posts order by id\"",5],[")]",2]],[["pub",1],[" ",2],["mod",1],[" ",2],["post_statuses",3],[" {}",2]],[],[["let",1],[" rows ",2],["=",1],[" ",2],["post_statuses",3],["::",1],["Query",3],[".",1],["run",3],["(",2],["&",1],["pool)",2],[".await?",1],[";",2]],[["let",1],[" status",2],[":",1],[" ",2],["post_statuses",3],["::",1],["Status",3],[" ",2],["=",1],[" rows[",2],["0",4],["]",2],[".",1],["status;",2]]],
  enumCast: [[["use",1],[" ",2],["reylo",3],["::",1],["Enum",3],[";",2]],[],[["#[reylo",2],["::",1],["sql(",2],["\"select id, role from users where id = :id::int\"",5],[")]",2]],[["pub",1],[" ",2],["mod",1],[" ",2],["get_role",3],[" {}",2]],[],[["let",1],[" ada ",2],["=",1],[" ",2],["get_role",3],["::",1],["Query",3],[" { id",2],[":",1],[" ",2],["1",4],[" }",2],[".",1],["run",3],["(",2],["&",1],["pool)",2],[".await?.",1],["expect",3],["(",2],["\"ada\"",5],[");",2]],[["let",1],[" admins ",2],["=",1],[" ",2],["users_by_role",3],["::",1],["Query",3],[" { role",2],[":",1],[" ada",2],[".",1],["role",2],[".",1],["cast",3],["() }",2]],[["    ",2],[".",1],["run",3],["(",2],["&",1],["pool)",2],[".await?",1],[";",2]]],
  enumOwn: [[["#[derive(",2],["Debug",3],[", ",2],["Clone",3],[", ",2],["Copy",3],[", ",2],["PartialEq",3],[")]",2]],[["pub",1],[" ",2],["enum",1],[" ",2],["Role",3],[" { ",2],["Admin",3],[", ",2],["Member",3],[" }",2]],[],[["#[reylo",2],["::",1],["sql(",2],["\"select id, name, role from users where id = :id::int\"",5],[")]",2]],[["pub",1],[" ",2],["mod",1],[" ",2],["get_member",3],[" {",2]],[["    ",2],["pub",1],[" ",2],["struct",1],[" ",2],["Row",3],[" {",2]],[["        ",2],["pub",1],[" role",2],[":",1],[" ",2],["crate::",1],["Role",3],[",",2]],[["    }",2]],[["}",2]]],
  migrateRun: [[["// reylo migrate deploy, on the pool's database",0]],[["let",1],[" ran ",2],["=",1],[" ",2],["reylo",3],["::",1],["migrate!",3],["()",2],[".",1],["run",3],["(",2],["&",1],["pool)",2],[".await?",1],[";",2]]],
  migrateStatus: [[["let",1],[" status ",2],["=",1],[" ",2],["reylo",3],["::",1],["migrate!",3],["()",2],[".",1],["status",3],["(",2],["&",1],["pool)",2],[".await?",1],[";",2]],[["if",1],[" ",2],["!",1],["status",2],[".",1],["is_current",3],["() {",2]],[["    ",2],["eprintln!",3],["(",2],["\"{status}\"",5],[");",2]],[["}",2]]],
  generateUse: [[["let",1],[" user ",2],["=",1],[" ",2],["queries",3],["::",1],["get_user",3],["::",1],["Query",3],[" { id",2],[":",1],[" ",2],["1",4],[" }",2],[".",1],["run",3],["(",2],["&",1],["pool)",2],[".await?",1],[";",2]]],
  buildRs: [[["fn",1],[" ",2],["main",3],["() {",2]],[["    ",2],["reylo_build",3],["::",1],["rust_sqlx",3],["()",2]],[["        ",2],[".",1],["input",3],["(",2],["\"src/queries\"",5],[")",2]],[["        ",2],[".",1],["out",3],["(",2],["\"queries.rs\"",5],[")",2]],[["        ",2],[".",1],["run",3],["();",2]],[["}",2]]],
  buildInclude: [[["mod",1],[" ",2],["queries",3],[" {",2]],[["    ",2],["include!",3],["(",2],["concat!",3],["(",2],["env!",3],["(",2],["\"OUT_DIR\"",5],["), ",2],["\"/queries.rs\"",5],["));",2]],[["}",2]]],
  migration: [[["create",1],[" ",2],["table",1],[" ",2],["notes",3],[" (id ",2],["int",1],[" ",2],["primary key",1],[", body ",2],["text",1],[" ",2],["not null",1],[");",2]]],
} satisfies Record<string, Packed>;
