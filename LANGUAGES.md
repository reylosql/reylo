# Supporting a language

Code that compiles is the start. Reylo supports a language on a database when:

- a project gets every row of the table below, in the language's own idiom
- every value comes back exactly as the database stored it, or is refused with an error saying why
- the [checklist](#checklist) passes

Until then the language is a preview. A preview can lack a type or a feature, but it never stores or returns a wrong value. Its docs page says so at the top and lists what's missing, and nothing announces it as supported.

## What a project gets

| | What it takes |
| --- | --- |
| **Databases** | Every one Reylo analyzes that the language has a maintained driver for. One not done yet is listed as missing. On the drivers most of the language's projects use, both sync and async where they use both |
| **Statements** | Every statement the engine types. A refused one shows the database's error at its file, line, and column |
| **Parameters** | Named and typed. One that can't be null refuses a null before the statement runs |
| **`::row(…)` and `::rows(…)`** | On each database that takes them. Each member has the type a column of its kind has, and can be left out where the column has a default |
| **Results** | One row, a row or nothing, or a list, as the statement's cardinality says. A row the cardinality rules out is an error, never dropped. Columns are matched by name, never by position |
| **JSON** | Nested types for JSON a query builds, and for a column or a parameter with a JSON Schema. A missing key and a null stay distinct |
| **Arrays, enums, composites, and ranges** | The language's own types, null elements included |
| **Shared types** | A value one query returns goes into another, with at most the language's own cast |
| **Streams, batches, transactions, and cancellation** | Wherever the driver has them, on the driver's own objects |
| **Errors** | A value that can't be bound or read names its parameter or column. The database's own errors arrive as the driver gives them |
| **Types and editors** | Every parameter and column is exact in the type checkers projects use, in strict mode, and never the language's `any` where Reylo knows the type. Comments on a query or a column become the language's doc comments |
| **Settings** | The same `.reylo.yaml`, `DATABASE_URL`, and `.env` files, meaning the same things. A key the language can't follow is on its docs page, with why. One it doesn't follow yet is missing |
| **Builds** | A build with no database, and a CI check that fails on stale code. A changed query, schema, or setting is picked up, or the docs page says what to run. A deleted query's code goes with it |
| **The command line** | Every `reylo` command, migrations included, from the language's package manager, at the version the project locks, on every platform in [`npm/platforms.json`](./npm/platforms.json). The binary is checked by the package manager or against the release's checksums |
| **Releases** | Published by the release workflow, at Reylo's version |
| **Docs** | A page of its own, its types on every dialect's page, its `codecs` on the configuration page, the agent skill, and an example CI runs |

## Kinds of value

A project picks the type of each kind of value under `<language>.codecs` in `.reylo.yaml`. The names are the same in every language:

| Key | Covers |
| --- | --- |
| `decimal` | Postgres `numeric` and `money`; MySQL `DECIMAL`; ClickHouse `Decimal`; SQL Server `decimal`, `numeric`, `money`, and `smallmoney` |
| `uuid` | Postgres `uuid`; ClickHouse `UUID`; SQL Server `uniqueidentifier` |
| `date` | `date` on Postgres, MySQL, and SQL Server; ClickHouse `Date` and `Date32` |
| `time` | `time` on Postgres and SQL Server |
| `datetime` | Postgres `timestamp`; MySQL `DATETIME`, and `TIMESTAMP` unless the driver fixes the session's time zone; SQL Server `datetime2`, `datetime`, and `smalldatetime` |
| `instant` | Postgres `timestamptz`; MySQL `TIMESTAMP` where the driver fixes the session's time zone; ClickHouse `DateTime` and `DateTime64` |
| `zoned_datetime` | SQL Server `datetimeoffset` |
| `duration` | Postgres `interval`; MySQL `TIME` |
| `bytes` | Postgres `bytea`; MySQL `BINARY`, `VARBINARY`, and `BLOB`, and in TypeScript a `BIT` wider than 1; SQLite `BLOB`; SQL Server `binary`, `varbinary`, `image`, and `rowversion` |
| `set` | MySQL `SET` |
| `vector` | pgvector's `vector` and `halfvec`; MySQL `VECTOR` |
| `geometry` | PostGIS `geometry` and `geography`; MySQL `GEOMETRY` |
| `inet` | Postgres `inet` and `cidr`; ClickHouse `IPv4` and `IPv6` |

How a language follows it:

- **One table in the code.** [`engine/core/src/codecs.rs`](./engine/core/src/codecs.rs) holds every language's types for every kind. Once a language is in it, leaving a kind out doesn't compile.
- **A difference is the driver's.** A language departs from this table only where its driver does, as sqlx does with a type of its own for `money`. Its docs page says so. A type the generator doesn't handle yet is missing.
- **SQLite columns by declared type.** A driver that reads a column declared `uuid` or `timestamp` as one uses that kind's key.
- **A key of its own is rare.** A language adds one only where its libraries call for it. Rust has `dates`, since a Rust project picks one library for its dates and times.

## Rules for values

1. **The default is the type the language's projects already use.** It refuses the rare value it can't hold. Where it can't hold ordinary ones, such as an interval's months, the default is a type that can, or exact text.
2. **Every kind is a choice or a sentence.** Where a language has two sensible types for a kind, a project can pick. Where it has one, the key is refused by name, and the error says which type it always is. A kind with no type yet is missing, whatever its sentence says.
3. **An option is named as the language names the type or package.** Examples are `Temporal.PlainDate`, `decimal.js`, and `jiff`. The default has a name too, and writing it changes nothing.
4. **Exact, or refused.** Reylo never rounds, clips, or swaps a value. The one exception is a time finer than its parameter's type, such as a clock's nanoseconds: it's cut, never rounded up. A column that keeps less still rounds by the database's own rule.
5. **Text is an option wherever the usual type refuses a stored value.** Postgres holds `infinity`, `NaN`, `24:00:00`, and years past 9999, which few date and decimal types can.
6. **The rules hold in every place a value can be.** That's a column, a parameter, an array's element, a composite's field, a range's bound, a `::row(…)` or `::rows(…)` member, and inside JSON, where a value has the type its plain column has.
7. **A changed setting changes the code.** Nothing generated or cached under the old one is used again.

## What went wrong before

Each of these stored or returned a wrong value, or broke a build, in a language whose tests all passed.

| Cause | What happened | Test it with |
| --- | --- | --- |
| **The driver converted the value** | Bytes past a column's length were cut. A label a `SET` doesn't have was dropped. Digits past a decimal library's limit were rounded | One unit past each type's limit, on read and on write |
| **Fields matched by position** | A first and a last name swapped on a database that declares them in another order | A second database with every table's and type's fields reversed |
| **A null in a `::rows(…)` member** | The whole row was dropped, with no error | A null, a JSON null, and the language's own empty value, in every member |
| **Time zones** | A timestamp was stored four hours off | The process, the session, and the driver's setting each in a different zone, and a day the clocks change |
| **Rounding** | `23:59:59.9999995` was stored as `24:00:00`. A float was read as its neighbor | The last moment of a day at each precision, and floats compared bit by bit |
| **One connection mode tested** | Lists of UUIDs failed through PgBouncer | Every way the driver can send a statement |
| **Names** | Code didn't compile for an enum named like a keyword, an empty label, or a file named like a helper. A column comment with a line break could put code in the module | Each of those, and names that aren't ASCII |
| **Code compiled together** | A helper one statement needed was missing when that statement was alone | Each sample statement built in a package of its own |
| **Shared memory** | A caller changed its buffer while the query waited for a connection, and the changed bytes were stored | Two calls at once, one value used twice, and a buffer changed mid-call where the language allows it |
| **Refusals counted as passes** | More than half the types tried produced no code, in a run with no failures | The three numbers below |

## Proving it

1. **Run the whole matrix.** Take every type on the database's docs page, and every kind above with its default and each option, in every place of rule 6. Write each value and read it back through the generated code, on a live server.
2. **Compare with the database.** Ask the database for the text of what it stored. Never compare only with what was sent.
3. **Use values that break types:**
   - the smallest and the largest, and one past each
   - `NaN`, the infinities, and negative zero
   - BC years and years past 9999, `24:00:00`, and an interval that mixes signs
   - empty and full-width bytes, an empty vector, and one too long
   - an address with a network prefix
   - a null in every place that takes one, and in every place that doesn't
4. **Try every setting.** Each option and default parses, a wrong name lists what's allowed, a missing library says what to install, and a change reaches the output.
5. **Report three numbers that add up to the matrix:** exact, refused, and wrong. One that didn't run is wrong, and wrong is zero. A refusal is final only where the language, its driver, or its libraries can't hold the value, and the docs page says which. Any other is still missing.
6. **Have it attacked.** A reviewer who didn't write the code gets one job, which is to make a value come back wrong. They repeat it after each round of fixes, until a round finds nothing.
7. **Keep it.** The matrix and every bug found run in CI on each pull request that can change them. They run on every database the language supports, with the oldest and the newest driver. A skipped test or a missing server fails the job.

## Adding one

1. Read how [`go/`](./go) and [`rust/`](./rust) do it, with their pages at [reylo.dev/docs](https://reylo.dev/docs).
2. Copy [What a project gets](#what-a-project-gets) into the tracking issue, with every row marked missing. A row changes only when a test in CI shows it.
3. Agree the public API with a maintainer before opening a pull request. That covers how a query is written and called, the driver, the package's name, and every option under `<language>.codecs`.
4. Finish one database before starting the next.

A bug found in one language is a question for the others. Run its statement in each of them before closing it. [CONTRIBUTING.md](./CONTRIBUTING.md#what-a-change-covers) has the rule for a feature.

## Checklist

A pull request that calls a language supported on a database shows:

- [ ] every row of [What a project gets](#what-a-project-gets), each with the test that proves it
- [ ] every kind of value in `codecs.rs`, each with its types or the one type it always is
- [ ] the matrix's three numbers, with none wrong and each refusal on the docs page
- [ ] a test for every row of [What went wrong before](#what-went-wrong-before)
- [ ] the last attack's report, which found nothing
- [ ] the language's CI, green, with no test skipped
