# Contributing to Reylo

Reylo is the thinnest layer over SQL that lets a project import a `.sql` file and run it with complete type safety. This guide is the one statement of what Reylo is meant to be, which changes it takes, what a change must cover, and how a contribution is decided. Every review, by a person or an agent, judges by it. [AGENTS.md](./AGENTS.md) has the rest: where everything lives, setup, recipes for the usual changes, and the checks CI runs.

## What Reylo is

Each of these principles decides some proposals before any code is read.

- **SQL first.** Every type comes from the database: its declared types, its constraints, its catalog and the statement itself. The project file, `.reylo.yaml`, holds no schema information, so it never maps a table or a column to a type, overrides one, or annotates one. Where the schema can't say something, the answer is a declared type, a constraint or a cast in the statement.
- **Only what the database enforces.** A constraint the database doesn't enforce never reaches the types. A column's meaning by convention, such as Unix time in an integer or an enum kept in application code, is not typed. SQLite enforces a declared type only in a STRICT table, so Reylo doesn't model the other kinds of value a table without STRICT lets in.
- **The database's word stands.** When the database states a fact (a declared type, NOT NULL, a key, the DISTINCT it applied, the type a server reports for a column), Reylo reports it as stated. It doesn't second-guess that fact through how a driver, JSON or JavaScript later reads the values. In JSON a query builds, a value has the type its plain column has, read from the text the database wrote there. An expression with no declared type, such as SQLite's `id > 1`, stays the number the database writes.
- **Never a guessed type.** Every type Reylo infers is the database's own answer. Where the database has none, a parameter is refused with an error naming the cast to write, since its author can always annotate it. Anything else it can't type, such as a column or a value inside a document, is `unknown`. Reylo never fills that gap with a driver's type, a server's fallback for an unplaced parameter, or a covering union. A sound but loose type isn't a guess: a column from a scalar subquery is nullable because the subquery can return no row.
- **The URL alone names the connection.** Reylo reads a connection only from `DATABASE_URL` or the project file's `direct_url`. It never reads a driver's own environment variables (such as libpq's `PGHOST` and `PGPASSWORD`), a password file, or other driver-only settings. Build a connection from those variables in `direct_url` with `${VAR}`. Reylo checks those variables only to refuse a URL missing a part they would supply, and to name them when a connection fails.
- **Reylo adds only its own syntax.** Named placeholders, `::type` casts on dialects without `::`, and `::rows(…)` and `::row(…)` are the whole of it, and each expands within its own text. Every dialect takes `:name`, plus the database's own named placeholder where it has one, such as `@name` on SQL Server. Plain SQL goes to the database as written. Reylo never recognizes a pattern in plain SQL and rewrites it, never lets its syntax reach into the SQL around it, and never rewrites SQL to suit a driver. A construct affecting a stretch of SQL wraps that stretch, so its bounds are written in the file.
- **Its syntax means what it says, on every database.** A `::type` cast keeps the exact type written (including length, precision and scale) in each dialect's spelling, so `::float(24)` is single precision everywhere. No dialect substitutes a nearby type because the faithful one changes which rows its database matches or writes. What the database does with that type is its own semantics, and Reylo types it honestly.
- **One name, whatever the count.** A field, a key or an export keeps one name whether it holds one thing or several. Only the shape of its value changes.
- **Nothing written twice.** Syntax is judged first by whether anyone has to write a name or type twice and whether types flow from SQL to the caller, not by how pleasant it is to type. Where a standard vocabulary exists, such as JSON Schema for a JSON parameter, Reylo uses its spelling over a terser one of its own.
- **Opt-in, never default.** A typing preference only some projects want, such as `Temporal` values in place of the default representation of a date or an instant, is opt-in under `js.codecs`, never the default.
- **Nothing depends on git.** Migrations, the lock and the type check never require git or read repository history, refs or branches, so a project on jj or with no version control gets the same answer. Git is only an optional convenience when present, such as skipping files `git check-ignore` reports. Any message naming a git command names jj's beside it.

## Which changes Reylo takes

A change earns its place by what it does for queries real projects write, weighed against what users pay for it in size, speed and precision.

- **Real queries first.** A fix for SQL people write is welcome, and so is one for a pattern a common extension's catalog holds. A case that needs a schema built to trip a rule, extreme scale, or values nobody stores is declined, however correct and well tested the fix is.
- **Cheap edge cases are fine.** An edge case handled in a few lines, with no new concept, is worth taking.
- **Loose and right beats precise and complex.** Where the exact rule is complex, Reylo types what is always true: nullable, or any number of rows.
- **Inference reads, it doesn't simulate.** Reylo reads SQL the database holds (the statement, views, SQL function bodies, enforced CHECKs) with one rule per construct. It doesn't evaluate expressions in an interpreter of its own, work out what a trigger or a rule does to values, follow a written value into other columns, or let a word found by scanning the SQL text change what it does. To learn a value's type, it may prepare that value over the statement's own `FROM`, but it never runs it.
- **Unreasonable SQL gets an error.** Reylo refuses some shapes outright rather than carry the complexity of supporting them, such as a parameter as a whole `ORDER BY` key or a repeated parameter whose uses no single type fits. The error says how to rewrite the statement.
- **Refusing is enough.** Where Reylo can't tell what's right, it refuses and says why. A case whose worst outcome is that refusal, or harm the next step undoes, doesn't call for a new mechanism, least of all new state stored in users' databases.
- **A database's own bug or limit is the database's.** Reylo reports what the server states, lets its error stand, and documents the limit on the dialect's page on [reylo.dev](https://reylo.dev/docs). It doesn't split a statement to fit a row limit or emulate a feature the database lacks. Supporting a platform natively, such as its login or DDL form, is fine. A workaround is taken only when it's small and rewrites no SQL.
- **Unusual values pass through.** A value only a row holds, such as -0 or a year past 9999, comes back from `.run()` as the driver returned it. The types describe ordinary rows, and Reylo adds no check for such values to every app's bundle. A type a project picked that can't hold one refuses it.
- **A crash is always a bug.** A crash, a stack overflow, running out of memory or an analysis that runs away is a bug however unlikely the input, and the fix is an error, never a crash.
- **Cost counts.** A new concept in the engine, package size, whether code tree-shakes, speed, and precision lost on ordinary queries all weigh against a change. Run-time code imports statically, since a lazily imported chunk is still part of the bundle. The test suite and the soundness oracle may be as thorough as they need to be.
- **An elegant form, or not yet.** A feature or a fix should follow from something Reylo already knows or does, in a form one sentence explains. When the only way to build it is a growing set of special cases (a form list that grows on each review, a guess from SQL text at what the database or engine already knows, or a check on one path and not its siblings), the framing is wrong or the change isn't worth making: find the right framing, or leave it out. If review keeps adding flags or special cases, stop after the second round and reframe instead of patching the next finding.

Open an issue and wait for a maintainer before writing a pull request that:

- adds a new concept to the engine, such as a module, an evaluator or a new kind of type
- makes Reylo ask the database anything more for a statement
- changes the public API
- changes the type descriptor format in [`spec/`](./spec)
- adds a key to the project file, or changes what one means
- adds a dependency
- widens what Reylo covers

## What a change covers

A pull request carries one change, with its tests, and updates the docs and the agent skill in [`skills/`](./skills) where users would notice it.

- **A fix ends its category, not just the bug.** It covers the rule the bug broke: the same construct in other dialects, sibling functions and code paths, and related bugs found by searching the code and open issues. Name what let the bug exist (a rule kept in two places, a hand-kept list, a check on one path and not its siblings, an unconstrained type, or a missing class test), and prefer a sound, bounded structural fix: one source of truth, a type that refuses the wrong value, one shared code path, or a class test. A pull request that fixes only one instance says which category it belongs to and why the structural change wasn't taken.
- **A feature reaches every dialect it applies to.** A capability added for one database, such as an inference, a type, a check, a run-time behavior or a generator's output, goes in the same pull request to every other database with the same construct, along with its tests, oracle cases and docs page. Where a database can't have it, the pull request names the database and the reason, and that database's docs page states the limit. Review holds a pull request that adds a capability to one database and leaves the others for later.
- **A feature is in every language, or in none.** [AGENTS.md](./AGENTS.md#adding-a-language) says what supporting a language takes. A capability added to one of the languages Reylo generates for, such as a type a project can choose for a kind of value, comes to every other in the same pull request or in one opened beside it. One that can't work in all of them is left out of all of them, or taken out. The only exception is what a language's own driver or build decides, such as a batch call its driver lacks. A setting has one name in all of them: a kind of value is called what the [type descriptor format](./spec) calls it, whatever the language. A pull request that reaches only some of them names the others, and says what stands in the way in each.
- **An inference rule rests on the database's own semantics.** Before writing a rule, write down the database behavior it rests on, from the database's source or docs. Make it hold everywhere the engine infers that construct: on Postgres, both a result column and a field of built JSON. Then attack it before review with adversarial statements judged by the oracle, since a clean suite tests only what its authors thought of. [AGENTS.md](./AGENTS.md#an-inference-fix-in-the-engine) has the recipe.

## Reporting a bug

A report is judged by whether real projects hit it. Include:

- the statement, and the smallest schema it needs
- what Reylo infers or returns, and what the database returns
- the database and its version, and Reylo's version
- where the statement comes from: an application, a test, or a generator

A statement found by a generator is welcome when it's one people write.

## Opening a pull request

[AGENTS.md](./AGENTS.md) has the setup, the recipe for each kind of change and the commit format, and [What a change covers](#what-a-change-covers) says what the pull request holds.

## How a contribution is decided

A maintainer decides each outside contribution. An outside pull request merges only once a maintainer has said yes to it, and a maintainer says whether a fix is wanted before a pull request is opened for an outside issue.

The first question is whether Reylo is better for carrying the change for good. Correct, tested and green isn't enough. A pull request is closed when:

- the problem isn't real on `main`, or no real query or project would hit it
- what it adds is out of proportion to what it buys, in size, speed or precision
- it makes a call that's a maintainer's: a new feature, a public API, a dependency, a project file key, the type descriptor format, behavior users would notice
- the bug is real but the approach is wrong, in which case a maintainer fixes it another way
- its claims don't hold when reproduced
- it changes CI, the workflows, the release or the build scripts beyond what the fix needs

Maintainers push changes to a contributor's branch rather than ask for them, and closing a pull request is as ordinary an outcome as merging one. The reason is given in a sentence. A change that landed and later turns out not to fit the principles above is reverted or simplified the same way, with its reason on its pull request or issue.
