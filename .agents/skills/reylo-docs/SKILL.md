---
name: reylo-docs
description: How Reylo's docs, homepage and landing pages are written and laid out. Load before any change under site/ (content/, components/, the homepage or the Migrate landing), before writing a docs sentence anywhere else in the repository (a README, the skill in skills/), and again after a context compaction. Covers the sentence shape the docs hold to, measured against zod.dev; how a page and a section open; the rhythm of sentence and example; what never goes in (walkthroughs, pointer sentences, filler, reassurance); examples that are real and show the product's power; code blocks, tabs and their heights; headings; interactive UI that never moves by itself; and the checks to run before a change lands.
---

# Writing Reylo's docs

The docs are for a reader who skims. They read a short sentence, look at the example, and move on. Every rule below serves that reader: each sentence carries one fact the page doesn't already show, each example shows the thing working, and nothing makes them stop and parse.

The model is [zod.dev](https://zod.dev): one short sentence, then the example.

## Before adding anything

A true sentence isn't reason enough to add it. Put every addition through these in order, and leave it out at the first one it fails:

1. **Is it already answered?** Search `site/content/` for the subject, and this skill for a rule on how to write it. If a reader could work it out from an example that's there, it's documented.
2. **Is it about Reylo?** SQL's own traps, how a `tsconfig.json` is laid out, and how a project starts its app are the reader's to know.
3. **Would most readers of that page meet it?** One project's trouble isn't enough. A clearer error message, or a line in that setup's example README, usually fixes it better.
4. **Is the example code to copy?** The first example on a subject shows people what Reylo looks like, so it's the form to recommend, never a workaround.

## Sentences

**Short, with one idea each.** Zod's docs have a median sentence of 11 words, and nine in ten under 20. Reylo's are held to the same. A sentence with two clauses, a parenthetical and a trailing qualifier is three sentences that haven't been split yet: split it at its joints.

| Instead of | Write |
| --- | --- |
| Name a parameter with a colon, and Reylo infers its type from where it's used, and compiles it to your database's own placeholder. | Name a parameter with a colon. Reylo infers its type from where it's used, and compiles it to your database's own placeholder. |
| Hyperdrive refuses prepared statements, so Reylo runs `mysql2` there through `query()`, with each value written into the statement. | Hyperdrive refuses prepared statements. So Reylo runs `mysql2` there through `query()`, with each value written into the statement. |
| These are typed `boolean`: comparisons, `IN`, `BETWEEN`, `LIKE`, … and a `CASE` whose every value is one of them. | A sentence, then the list as a code block or table. |

- **One fact at a time, each with its own example.** A feature with several behaviors gets a sentence and an example for each, in turn, never one sentence that joins them. Not "To override `DATABASE_URL`, set `direct_url` in `.reylo.yaml`. It reads other variables, with a fallback after `:-` as in a shell:" over one example, but "To override `DATABASE_URL`, set `direct_url` in `.reylo.yaml`:", its example; "You can interpolate other environment variables:", its example; "You can define fallbacks with `:-`, as in a shell:", its example.
- **A link is part of a sentence that says something.** A parenthetical link after a fact is fine: "Prints what Reylo infers for each statement ([Inference](/inference))". A sentence whose only job is to point elsewhere is not (below).
- **An enumeration leaves the sentence, and inline code stays light.** Three or more code tokens in a row become a list, a table or a code block, and a single prose paragraph never packs five or more backticked filenames, flags, or identifiers. Break discovery rules and path lists into short bullets or a `<Details>` disclosure.
- **Imperative and direct.** "Hover over a query to see its types." Not "When you hover over a query, its types are shown."
- **Never open a sentence with inline code**, or with a lowercase word. Lead with a plain verb phrase, the way a person would say it: "Calling `.run()` on such a row throws.", "The `--watch` flag pushes again on each save." Not a contortion that only moves the code: "Reading such a row, `.run()` throws."
- **Name a thing by what it is**, not by what a library's examples call its variable. What `drizzle(client)` returns is a Drizzle connection: "a Drizzle database" makes Drizzle sound like a database. A variable's name goes in inline code, as `db`, never as a plain word.
- **Plain words.** Reylo *infers* a type, never proves one. How many rows a query returns is its *cardinality*. A method is written `.run()`, never a bare `run`.

## What never goes in

Cut each of these on sight. None carries a fact.

- **A walkthrough of an example.** No "In this example:", no "Here, …", no "Notice that…", no sentence after a block that says what the block shows. The reader looks at an example for three seconds and sees what it does.
- **A pointer sentence** that only sends the reader elsewhere: "[Usage](/typescript) covers the setup." Link the words inline, or drop it.
- **An opener that restates the heading or the title**: "This page covers…", "This section explains…".
- **A filler clause**: "edit `schema.sql`, which holds all of it", "To change your schema, …".
- **Reassurance and defence**: "X keeps working", "this is safe", "rather than silently misread". The absence of a warning is the claim. Name a behaviour only when the reader must act differently because of it.
- **A distinction the reader can't know yet**: "Install Reylo, or the `reylo` command alone" asks them to understand two products before they've used one. Show the install, each way as a tab.
- **The exceptions inventory.** A reader needs the rule, not every place it bends. Keep an exception only where the reader will hit it, in the section about that thing.
- **A made-up category noun** the reader can't define, and a connector (*instead*, *rather*, *the same*) with no second term.

## A page, and a section

- **A page opens with one short sentence**, alone. Never go from the title straight into an h2: something of the page's own goes between.
- **A section opens with one short sentence.** The first paragraph is two sentences at most; what more it needs follows the example.
- **Never one h3 under an h2**, or one h4 under an h3. Two subsections or none: promote the one, or fold it into the parent.
- **Sibling headings share one form.** At one level of one section, all gerunds ("Trying a change", "Dropping and renaming", "Keeping a change made by hand") or all noun phrases, never a mix. Guide titles always start with a gerund ("Migrating from Drizzle", "Running a database per tenant", "Writing custom lint rules").
- **A command, flag or file is its own heading** where a section is its reference: `### reylo migrate new`. A file a prose heading is about sits at the heading's right as an aside chip: `## Schema <code className="dk-aside">schema.sql</code>`.
- **A preview is marked by its chip, never a callout.** A section on a feature that may still change ends its heading with `[preview]`, before any `[#id]`: `## Batches [preview]`. That draws a Preview chip on the heading and its entry in the table of contents, and writes "(preview)" in the page's Markdown. A whole page in preview takes `badge: 'Preview'` on its entry in `site/lib/layout.shared.tsx`, which puts the chip in the sidebar and on its title.
- **Order by the reader's task.** What they need first (get it working), then each capability with its example, then the alternatives, then internals. On a landing page, follow the workflow: model the schema, iterate, generate a migration, ship it.

## Rhythm

- **Sentence, then example.** The default beat is one or two sentences and then a block. A passage that runs past two sentences without reaching a block is the smell.
- **Never two blocks in a row.** A code block, table, list, callout, card or disclosure is never followed directly by another: a short sentence goes between, even one that only names what comes next ("Push it:", "Analyze it:"). Consecutive tabs are one block. Several `schema.sql` parts in one disclosure are one block.
- **Never three paragraphs in a row**, and at most one dense one between blocks. Break a run with a list, a table, a code block or a callout; never by shortening the paragraphs.
- **A callout is for one real heads-up**, a sentence or two.

## Examples

- **Real output only.** Every type, error and terminal line on a page is captured from the binary, never typed by hand: `nub run capture` for types and errors, `nub run capture-typedefs` for a `reylo analyze` sample (written as `{{$ reylo analyze …}}`), a real run for other terminal output. A command or flag that doesn't exist is never shown.
- **A command's section shows it run.** The input it reads, the command, and what it prints, captured from a real run: the normal case first, then each flag that changes the output, then a failure. A list of invocations with no output is not an example.
- **Realistic and calm.** Pick the case a reader actually has: switching from `feature-a` to `feature-b`, not back to `main`. Name things so they can't be mistaken for syntax: `rename_bio` and `tidy_columns`, never `about` or `tidy`.
- **Show the power where the point is power.** An example under "the most advanced diff engine" must be one a lesser engine gets wrong: a view over a retyped column, a constraint added without blocking writes, a SQLite rebuild that keeps the rows of the tables that reference it. A one-line `alter table` sells nothing.
- **Start simple, then build.** The first example of a page or a landing is the plainest one that works. The sophisticated ones come after the reader has the shape.
- **The minimum that makes its point.** A config example shows the key it's about. Every extra key is a question the reader has to answer.
- **Alternatives are tabs**, never stacked blocks: install methods, package managers, drivers, dialects. Write them with `tab="…"` on each fence.
- **The plain command, then the flag**, in one block: `reylo db push`, then `reylo db push --watch`.
- **A query that reads a JSON parameter takes it in a `with`:** `with input as (select :users::jsonb('{…}') as users)`, so the schema stands apart from the statement. On MySQL the `with` goes after `insert into … (…)`.
- **Many rows are one array of objects**, never an array for each column. Every row has the same keys, so the same call works on every database.
- **Postgres first.** A dialect switch starts on Postgres and changes only when the reader picks another.
- **Node runs a script.** An example that runs a TypeScript file runs it with Node (`node scripts/gen-zod.ts`), which runs TypeScript itself; never with Bun or another runtime, except on the page or tab about that runtime.

## Code blocks and cards

- **A long block scrolls, and `maxLines` is opt-in.** Code blocks scroll past 600px (about 26 lines); add `full` on the fence to show every line past that. For long outputs a reader skims rather than reads — a generated schema or file, a lockfile, or a terminal dump — cap height with `maxLines` (13 lines before scrolling) or `maxLines=20` (N lines). Never put `maxLines` on the example a section teaches, a quick start, or a block with a pinned `^?` hover card. A first example is small enough that it never scrolls.
- **Hover, don't link away.** Where a reader may want the definition behind a name, give it a dotted underline and show it on hover, as Twoslash does: a table's `create table` behind its name in a query. A page-level schema sits behind one "View schema" hover, or in a collapsed disclosure.
- **One card height.** Cards a reader flips between, such as the homepage's examples, are as tall as what sits beside them, and never taller: no card pads to its tallest sibling while the list beside it ends far above.

## Interactive UI

- **What the reader picks never changes by itself.** No tab, dialect or example turns on a timer: it shows Postgres, or the first, until the reader picks another. No script reads the scroll position to move, hide or restyle anything; an element that should travel with the page and stay is `position: sticky`.
- **Every new or changed UI gets an optical pass** before anyone sees it: icons against their labels, labels against their buttons, measured from the ink, not the boxes. A chip, a code token or a badge looks the same wherever it appears: the table of contents, the page list, the pager and the prose.
- **Show screenshots in every UI review, not just a live link.** Capture clean 2× screenshots (dark and light, desktop and phone, with any prototype chrome hidden) and include them directly when handing off a visual change or variant set — paired with a self-contained HTML gallery (all images inlined as `data:` URIs) when comparing multiple variants or states. Live dev servers stop across restarts and cannot be opened away from the machine.
- **Light and dark both**, and a phone.

## Copy someone hands you

Copy written by hand for a page goes in as written. Fix only a wrong fact or a plain typo, each the smallest swap, and say which. Never "improve" it, and never offer its sentences up for cutting.

## What ships when

reylo.dev serves the `release` branch, which each release moves to its tag, so the live docs describe what npm serves. A docs change for a released feature goes live before the next release by being made on `release` itself: commit it in a worktree on `origin/release`, build the site there, push, then merge `release` into `main` at once. A commit on `release` that `main` doesn't have is dropped at the next release, which moves `release` to a commit of `main`. A change about anything unreleased stays on `main` until its release. A feature that has shipped but not been announced is treated the same way: its docs, skill text and mentions wait, on a draft pull request, for the release that announces it. Some ship this way on purpose, such as the Rust support behind `SHOW_RUST`; check before documenting a feature no page mentions yet.

## Before a change lands

- `nub run build` in `site/`. It type-checks, fails on a stale capture, and ends with `check-links` (no dead link, in a link or in text) and `check-headings` (no lone subsection, no title straight into an h2).
- Measure the sentences you touched against the bar above with `scripts/sentences.py`, beside this file:

  ```sh
  python3 .agents/skills/reylo-docs/scripts/sentences.py flag site/content/docs/<page>.mdx
  ```

  It prints every sentence over 20 words or with three or more joints (commas, colons, semicolons, a parenthesis), with its line.
- Read the rendered page, not the source: a component or a tab group can put two blocks side by side that the source doesn't show.
- Screenshot every section you changed, desktop and phone, dark and light, look at it, and include the decisive screenshots in the handoff.
