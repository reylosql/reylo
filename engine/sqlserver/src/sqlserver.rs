//! The SQL Server analysis. The server describes the statement itself, in two catalog queries a
//! round apart: `sp_describe_undeclared_parameters` types each parameter from where it stands, and
//! `sys.dm_exec_describe_first_result_set`, given those types, describes each result column with
//! its type and whether it may be NULL. That nullability is the server's own analysis: it nulls
//! the columns an outer join null-extends and an aggregate over no rows, and calls most computed
//! columns nullable, `count(*)` among them. The engine takes it as it is and narrows it where a
//! rule of its own holds ([`crate::nulls`]); it reads a `sqlparser` tree of the statement for how
//! many rows it returns ([`crate::cardinality`]) and which parameters may be null
//! ([`crate::params`]), and asks the server whose an aggregate in a subquery is where the tree
//! cannot tell ([`crate::levels`]).
//!
//! A file is a batch: one `SELECT`, `INSERT`, `UPDATE`, `DELETE` or `MERGE`, its rows the
//! `SELECT`'s or the `OUTPUT` clause's, or several statements with variables, `IF`, `WHILE` and
//! `EXEC`, whose result is the one statement that makes rows ([`crate::batch`]). The server
//! describes a batch's first result set across every path through it, and the engine's rules read
//! the statement that makes it as they read a statement alone.

use crate::api::{Analysis, Column, Diagnostic, Param, Scope};
use crate::dialect::Dialect;
use crate::host::{as_str, Host, Lazy};
use crate::lex::{self, Lexed, Style, Target};
use crate::types::Described;
use reylo_engine_core::analysis::ResultTarget;
use reylo_engine_core::api::Outer;
use reylo_engine_core::host::as_bool;
use reylo_engine_core::literal::Held;
use reylo_engine_core::types::{Cardinality, StatementKind, Type};
use serde_json::{json, Value};
use sqlparser::ast::{Expr, OutputClause, Query, SelectItem, SetExpr, Statement};

/// The parameters' types, deduced from where each stands: one row per parameter, its name in
/// column 1 and its type in columns 3 to 6 (`suggested_system_type_name`, `suggested_max_length`,
/// `suggested_precision`, `suggested_scale`). An error where a parameter's type cannot be deduced.
pub const UNDECLARED: &str = "exec sys.sp_describe_undeclared_parameters @tsql = @P1";

/// The code page of the database's default collation, which a character parameter takes.
pub const DATABASE_CODE_PAGE: &str = "select convert(int, collationproperty(convert(nvarchar(128), databasepropertyex(db_name(), 'Collation')), 'CodePage'))";

/// The first result set's columns, given the parameters' declarations (`@P2`, NULL for none), in
/// browse mode, which names each column's source and adds the source's hidden key columns. A
/// statement the server refuses is one row with its error in columns 13 and 14, not an error.
/// A CLR type's `system_type_name` may be NULL, where its own name stands in (`geography`).
pub const FIRST_RESULT_SET: &str = "select is_hidden, column_ordinal, name, is_nullable, coalesce(system_type_name, user_type_name) as type_name, max_length, precision, scale, convert(int, collationproperty(collation_name, 'CodePage')) as code_page, \
    source_schema, source_table, source_column, is_part_of_unique_key, error_number, error_message, source_server, source_database, is_computed_column \
    from sys.dm_exec_describe_first_result_set(@P1, @P2, 1) order by column_ordinal";

/// How many columns [`FIRST_RESULT_SET`] gives of each.
pub const DESCRIBED: usize = 18;

/// One column of the first result set, as [`FIRST_RESULT_SET`] reads it.
#[derive(Debug, Clone)]
pub struct Described1 {
    pub name: String,
    pub nullable: bool,
    pub ty: Described,
    /// Whether the server traces it to a table's column that holds what was written to it, through any
    /// view or derived table, and to no computed one.
    pub stored: bool,
}

/// The parameters each of a statement's are deduced as, in binding order; `None` where the server
/// named none, which the deduction does for a parameter it has no context for.
type Deduced = Vec<Option<Described>>;

/// The analysis of a statement, its structured parameters refused first ([`crate::structured`]).
pub fn analyze_text(sql: &str, host: &Host) -> Lazy<Analysis> {
    // The server deduces each use of a parameter on its own ([`UNDECLARED`]).
    crate::uses::analyze(sql, Dialect::Sqlserver, host, crate::uses::Typing::Apart, &|sql| {
        reylo_engine_core::structured::analyze(sql, Dialect::Sqlserver, host, &|sql, marked, _| analyze(sql, host, marked), &|_, _| None, &|diagnostics| crate::analysis::bare_of(sql, Dialect::Sqlserver, diagnostics))
    })
}

fn whole(sql: &str, message: String, code: u32, server_code: Option<String>) -> Diagnostic {
    Diagnostic { message, start: 0, length: sql.trim_end().len().max(1), code, server_code }
}

fn no_lexed() -> Lexed {
    Lexed { params: vec![], placeholders: vec![], style: Style::None, opaque: vec![] }
}

/// The analysis of a statement; `marked` names the parameters cast to `nullable(…)`.
pub fn analyze(sql: &str, host: &Host, marked: &[String]) -> Lazy<Analysis> {
    let lexed = match lex::lex(sql, Dialect::Sqlserver) {
        Ok(lexed) => lexed,
        Err(e) => return Some(crate::analysis::bare(sql, &no_lexed(), Dialect::Sqlserver, vec![Diagnostic { message: e.message, start: e.offset, length: 1, code: 1, server_code: None }])),
    };
    let refuse = |d: Vec<Diagnostic>| Some(crate::analysis::bare(sql, &lexed, Dialect::Sqlserver, d));
    if let Some(at) = go_line(sql, &lexed) {
        return refuse(vec![Diagnostic { message: GO.into(), start: at, length: 2, code: 10, server_code: None }]);
    }
    let rewritten = lex::rewrite(sql, &lexed, Target::AtNumbered);
    let (apart, uses) = each_use_apart(&rewritten, &lexed);
    // The author's text for each `@p_n` the server's messages name.
    let authored = |message: &str| -> String {
        let mut out = message.to_string();
        for (i, p) in uses.iter().enumerate().rev() {
            out = out.replace(&format!("@p_{}", i + 1), &sql[p.start..p.end]);
        }
        out
    };
    // The batch's statements, and the one whose rows are the result ([`crate::batch`]).
    let statements = crate::batch::parse(&rewritten.sql);
    let read = statements.as_deref().map(crate::batch::read);
    if let Some(r) = read.as_ref().filter(|r| r.per_run > 1) {
        return refuse(vec![whole(sql, format!("{SEVERAL_RESULTS} This one may return {}.", if r.per_run > 2 { r.per_run.to_string() } else { "two or more".into() }), 10, None)]);
    }
    // The statement that makes the result set, where one alone does: where each branch of an `if`
    // makes one, the server's describe types them together, and the rules read neither.
    let found = read.as_ref().filter(|r| r.results.len() == 1).and_then(|r| r.results.first());
    // The statement the rules read: the result's, where they may.
    let parsed: Option<&Statement> = found.filter(|f| f.narrows).map(|f| f.statement);
    if let Some(message) = found.and_then(|f| refused(f.statement)) {
        return refuse(vec![whole(sql, message, 10, None)]);
    }
    let all: Vec<&Statement> = statements.as_deref().map(crate::batch::flatten).unwrap_or_default();
    // The first round: each parameter's type, and the collation one of a character type takes.
    let deduced: Deduced = if rewritten.order.is_empty() {
        Vec::new()
    } else {
        let code_page = host.query(DATABASE_CODE_PAGE, Vec::new(), Scope::Session);
        let undeclared = host.query(UNDECLARED, vec![json!(apart)], Scope::Statement);
        let code_page = code_page?.ok().and_then(|rows| rows.first().map(|row| int(row.first()))).unwrap_or(0);
        match undeclared? {
            Ok(rows) => deduced(&rows, rewritten.order.len(), code_page),
            Err(e) => {
                let message = authored(&e.message);
                // A parameter the server cannot type takes a cast, at the parameter.
                let at = cannot_deduce(&e.code).then(|| uses.iter().enumerate().find(|(i, _)| e.message.contains(&format!("'@p_{}'", i + 1)))).flatten();
                return match at {
                    Some((i, p)) => {
                        let written = &sql[p.start..p.end];
                        // Error 11506 can name sql_variant and xml, neither of which OPENJSON takes.
                        let message = if e.code.as_deref() == Some("11506") && crate::params::openjson(&apart, i) {
                            format!("SQL Server cannot tell the type of {written} in openjson: cast it to nvarchar(max), as in openjson(cast({written} as nvarchar(max))).")
                        } else {
                            format!("SQL Server cannot tell the type of {written} here ({}): give it one, as in cast({written} as int).", message.trim_end_matches('.'))
                        };
                        refuse(vec![Diagnostic { message, start: p.start, length: p.end - p.start, code: 6, server_code: e.code.clone() }])
                    }
                    None => refuse(vec![whole(sql, message, 6, e.code.clone())]),
                };
            }
        }
    };
    // The server calls a decimal it can't tell the digits of a numeric(38,19), or a decimal, whatever is
    // sent, or a money beside one, which leave a product 6 decimals or 4. So one that goes into a product
    // is a decimal of no fixed digits, sent with its value's. What is computed from one has 38 digits here,
    // whatever is added to it, and others when it runs.
    let digits = crate::params::digits(statements.as_deref(), &rewritten);
    let mut deduced = deduced;
    for (d, name) in deduced.iter_mut().zip(&rewritten.order) {
        if let Some(d) = d.as_mut().filter(|d| digits.multiplied.contains(name) && matches!(crate::types::base_name(&d.name).as_str(), "money" | "smallmoney")) {
            *d = Described { name: "numeric(38, 19)".into(), precision: 38, scale: 19, ..d.clone() };
        }
    }
    let deduced = deduced;
    let free = |i: usize, d: &Described| (d.precision, d.scale) == (38, 19) && digits.multiplied.contains(&rewritten.order[i]);
    let both = deduced.iter().enumerate().find(|(i, d)| d.as_ref().is_some_and(|d| free(*i, d)) && digits.kept.contains(&rewritten.order[*i]));
    if let Some(p) = both.and_then(|(i, _)| lexed.placeholders.iter().find(|p| p.name == rewritten.order[i])) {
        let written = &sql[p.start..p.end];
        let message = format!("SQL Server can't tell how many digits {written} has, and the result depends on it: {written} goes into a product or divides, and its type is also another value's, in isnull or lag, or its text is taken. Cast each use to the digits it has, as in {written}::decimal(12, 4).");
        return refuse(vec![Diagnostic { message, start: p.start, length: p.end - p.start, code: 6, server_code: None }]);
    }
    let whole_number = |d: &Described| matches!(crate::types::base_name(&d.name).as_str(), "tinyint" | "smallint" | "int" | "bigint");
    let guessed = rewritten.order.iter().zip(&deduced).find(|(name, d)| digits.guessed.contains(*name) && d.as_ref().is_some_and(whole_number));
    if let Some(p) = guessed.and_then(|(name, _)| lexed.placeholders.iter().find(|p| p.name == *name)) {
        let written = &sql[p.start..p.end];
        let message = format!("SQL Server takes {written} for a whole number, from the arithmetic it is in, and isnull or lag gives its type to another value too, which would lose its decimals. Cast each use to the type it has, as in {written}::decimal(12, 4) or {written}::int.");
        return refuse(vec![Diagnostic { message, start: p.start, length: p.end - p.start, code: 6, server_code: None }]);
    }
    let declared = declarations(&deduced).map_or(Value::Null, Value::from);
    // The second round, asked at once: the statement's result, the probe of the columns its
    // computed columns read ([`crate::nulls`]), whose its subqueries' aggregates are
    // ([`crate::levels`]), the unique keys of the tables its row count turns on
    // ([`crate::cardinality`]), and the columns of the table it writes ([`crate::params`]).
    let widenable = std::cell::LazyCell::new(|| crate::params::widenable(statements.as_deref().unwrap_or_default(), &rewritten));
    let alone = std::cell::LazyCell::new(|| crate::params::standing_alone(statements.as_deref().unwrap_or_default(), &rewritten));
    let wider = wider_declarations(&deduced, |i| !widenable.contains(&rewritten.order[i]));
    let mut unchanged = !wider.is_empty();
    // A date and time that isn't plainly free to be declared with every digit, and its statement's
    // declarations with that one so: it is free where the server describes the same result.
    let kept = |i: usize| digits.shared.contains(&rewritten.order[i]) && deduced[i].as_ref().is_some_and(|d| crate::types::base_name(&d.name) == "datetime");
    let mut finer: Vec<(usize, String, bool)> = finer_declarations(&deduced, |i| !alone.contains(&rewritten.order[i]) && !kept(i));
    // Compare every describe the result depends on, including the values inside a JSON
    // document: its outer column stays nvarchar(max) even when a field's type changes.
    let mut ids = crate::ids::keys(statements.as_deref(), !rewritten.order.is_empty());
    let mut describe = |sql: &str, typed: bool| {
        let ask = |params: Value| host.query(FIRST_RESULT_SET, vec![json!(sql), params], Scope::Statement);
        let result = match ids.as_mut().filter(|_| sql == rewritten.sql) {
            Some(keys) => keys.describe(host, sql, declared.clone()),
            None => ask(declared.clone()),
        };
        let others: Vec<_> = wider.iter().map(|d| ask(json!(d))).collect();
        let times: Vec<_> = finer.iter().map(|(_, d, _)| ask(json!(d))).collect();
        let result = result?;
        let same = |other: &Result<Vec<Vec<Value>>, crate::api::DbError>| matches!((&result, other), (Ok(a), Ok(b)) if a == b && a.iter().all(|r| r.get(13).is_none_or(Value::is_null)));
        for other in others {
            unchanged &= same(&other?);
        }
        // The probe of the columns tells which are never NULL alone, whatever type a time's is there.
        let as_null = |other: &Result<Vec<Vec<Value>>, crate::api::DbError>| matches!((&result, other), (Ok(a), Ok(b)) if a.len() == b.len() && a.iter().zip(b).all(|(a, b)| [0, 3, 13].iter().all(|&i| a.get(i) == b.get(i))));
        for ((_, _, free), other) in finer.iter_mut().zip(times) {
            let other = other?;
            *free &= if typed { same(&other) } else { as_null(&other) };
        }
        Some(result)
    };
    let described = describe(&rewritten.sql, true);
    let prelude = found.map(|f| f.prelude.as_str()).unwrap_or_default();
    // Whose a subquery's aggregates are, where its text cannot tell: whether the server refuses
    // them in the subquery's WHERE as no outer reference's, with error 147.
    let levels = crate::levels::Levels::new(parsed, |asked| {
        let rows = host.query(FIRST_RESULT_SET, vec![json!(format!("{prelude}{asked}")), declared.clone()], Scope::Statement)?;
        Some(rows.is_ok_and(|rows| rows.iter().any(|r| int(r.get(13)) == 147)))
    });
    let mut plan = parsed.map(|s| crate::nulls::plan(s, &levels)).unwrap_or_default();
    if let (Some(probe), Some(f)) = (plan.probe.as_mut(), found) {
        probe.insert_str(0, &f.prelude);
    }
    // The probe is asked where its answer can narrow a column, and wherever every describe is
    // compared under a wider declaration, which its answer takes part in.
    let probe = plan.probe.as_deref().filter(|_| plan.decides || !wider.is_empty()).map(|probe| describe(probe, false));
    // The JSON its columns build, and the probes that type its values ([`crate::json`]).
    let json_plan = parsed.map(|s| crate::json::plan(s, &levels)).unwrap_or_default();
    let json_probes: Vec<_> = json_plan.probes.iter().map(|p| describe(&format!("{prelude}{p}"), true)).collect();
    let keys = parsed.map(|s| crate::cardinality::keys(s, host));
    // A written table's columns are read where the engine follows every statement: one it does not,
    // as a `use`, may move the batch to another database's tables. They tell which parameters take NULL.
    let followed = read.as_ref().is_some_and(|r| r.understood);
    let written: Vec<_> = if followed && !rewritten.order.is_empty() { all.iter().map(|s| crate::params::columns(s, host)).collect() } else { Vec::new() };
    let described = described?;
    let probe = match probe {
        Some(p) => Some(p?),
        None => None,
    };
    let computes = deduced.iter().enumerate().any(|(i, d)| d.as_ref().is_some_and(|d| free(i, d)));
    let described_column = |row: &Vec<Value>| {
        let mut c = described_column(row);
        if computes && !c.stored && c.ty.precision == 38 && matches!(crate::types::base_name(&c.ty.name).as_str(), "decimal" | "numeric") {
            c.ty.precision = 0;
        }
        c
    };
    // A probe the server refused types its values as nothing.
    let mut json_described: Vec<crate::json::Probe> = Vec::new();
    for (p, sql) in json_probes.into_iter().zip(&json_plan.probes) {
        json_described.push(crate::json::Probe::of(sql, p?.ok().filter(|rows| rows.iter().all(|r| r.get(13).is_none_or(Value::is_null))).map(|rows| rows.iter().filter(|r| !r.first().and_then(as_bool).unwrap_or(false)).map(&described_column).collect())));
    }
    let keys = match keys {
        Some(k) => Some(k?),
        None => None,
    };
    let mut columns_written = Vec::new();
    for w in written {
        columns_written.push(w?);
    }
    let rows = match described {
        Ok(rows) => rows,
        Err(e) => return refuse(vec![whole(sql, authored(&e.message), 6, e.code.clone())]),
    };
    if let Some(row) = rows.iter().find(|r| !r.get(13).is_none_or(Value::is_null)) {
        let code = row.get(13).map(|c| c.to_string().trim_matches('"').to_string());
        let message = authored(row.get(14).and_then(as_str).unwrap_or("the server could not describe the statement"));
        let message = match code.as_deref().and_then(undescribed) {
            Some(how) => format!("{} {how}", message.trim_end()),
            None => message,
        };
        return refuse(vec![whole(sql, message, 6, code)]);
    }
    let described: Vec<Described1> = rows.iter().filter(|r| !r.first().and_then(as_bool).unwrap_or(false)).map(described_column).collect();
    // A probe the server refused narrows nothing.
    let probed: Option<Vec<bool>> = probe.and_then(|p| p.ok()).filter(|rows| rows.iter().all(|r| r.get(13).is_none_or(Value::is_null))).map(|rows| rows.iter().filter(|r| !r.first().and_then(as_bool).unwrap_or(false)).map(|r| r.get(3).and_then(as_bool).unwrap_or(true)).collect());
    // The CHECKs that come with a table's keys are read where the engine follows every statement, as a
    // written table's columns are, and none has the batch read what is not committed.
    let checked = followed && !all.iter().any(|s| crate::reads::sets_uncommitted(s));
    if let (Some(s), Some(keys)) = (parsed.filter(|_| checked), &keys) {
        plan.checked = crate::implied::Checked::of(s, &plan.refs, keys).held(&[]);
    }
    let never_null = crate::nulls::never_null(parsed, &plan, probed.as_deref(), keys.as_ref().filter(|_| checked), described.len(), &levels);
    let written = crate::nulls::written(parsed, keys.as_ref(), described.len(), &levels);
    // The CHECKs a value rests on are read as those a column's null does.
    let held = Held::read(described.len(), |tested| crate::literals::columns(parsed?, keys.as_ref().filter(|_| checked), tested));
    // Every aggregate a rule asked the server to place, placed: until then each read as the outer
    // query's, and a rule bounded nothing by it.
    levels.settled()?;
    // Each item's shape, in the column the item is: a `*` is the columns the others leave.
    let shapes = crate::analysis::by_column(json_plan.columns.clone(), &crate::analysis::places(&json_plan.widths, described.len()), described.len(), None);
    let columns: Vec<Column> = described
        .iter()
        .enumerate()
        .map(|(i, c)| {
            // An XML column may be a column set, which holds what the sparse columns do, whatever was
            // written to it.
            let nullable = c.nullable && !never_null[i] && !(written[i] && c.ty.name != "xml");
            match shapes[i].clone() {
                // A document the statement builds: what it holds, and NULL only where the shape may be.
                Some(shape) => {
                    let (content, _) = crate::json::resolve(&shape, &json_described, &levels);
                    Column::new(c.name.clone(), reylo_engine_core::shape::document(content), nullable && shape.nullable())
                }
                None => {
                    let ty = crate::types::of(&c.ty);
                    let (ty, whole) = held.narrow(i, &ty).unwrap_or((ty, None));
                    Column { whole, ..Column::new(c.name.clone(), ty, nullable) }
                }
            }
        })
        .collect();
    let nullable: std::collections::HashSet<String> = crate::params::nullable(&all, &rewritten.order, &columns_written).into_iter().chain(marked.iter().cloned()).collect();
    // `@p_n` binds the parameters in their order, so the `i`th is declared `i`th.
    let params: Vec<Param> = lexed
        .params
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let declared = deduced.get(i).and_then(Option::as_ref);
            let ty = declared.map_or_else(Type::unknown, |d| crate::types::of(&if free(i, d) { Described { precision: 0, ..d.clone() } } else { d.clone() }));
            let bind_length = match declared.and_then(crate::types::digits) {
                Some(digits) => Some(digits).filter(|_| !alone.contains(name) && !finer.iter().any(|(at, _, free)| *at == i && *free)),
                None => declared.and_then(crate::types::binding).map(|(length, _)| length).filter(|_| !columns.is_empty() && !unchanged && !widenable.contains(name)),
            };
            Param { nullable: nullable.contains(name), bind_length, ..Param::new(name.clone(), ty) }
        })
        .collect();
    // A batch of one statement is that statement's kind; a batch of several is of none of them.
    let kind = match statements.as_deref() {
        Some([one]) => kind(one),
        Some(_) => Some(StatementKind::Other),
        None => None,
    };
    let (cardinality, reason) = match (parsed, found, &read) {
        (Some(statement), Some(f), _) => {
            let (cardinality, reason) = crate::cardinality::of(statement, keys.as_ref(), columns.len(), crate::cardinality::Names { params: &rewritten.order, variables: &f.variables });
            match cardinality {
                // A result that may not come is at most one row where its statement returns one.
                Cardinality::One if !f.sure => (Cardinality::AtMostOne, Some("the statement that returns the row may not run, as in a branch of an if".into())),
                _ => (cardinality, reason),
            }
        }
        _ if columns.is_empty() => (Cardinality::None, None),
        (None, Some(_), _) => (Cardinality::Many, Some("the rows come from a procedure, from a statement after a set that turns off ansi_warnings, or from one after a statement the engine does not follow, as a use, which nothing bounds".into())),
        (_, None, Some(r)) if r.understood => (Cardinality::Many, Some("each branch of an if returns rows of its own, which nothing bounds together".into())),
        (_, None, Some(_)) => (Cardinality::Many, Some("the batch holds a statement the engine does not follow, so nothing bounds its rows".into())),
        _ => (Cardinality::Many, Some("the engine could not parse the batch, so nothing bounds its rows".into())),
    };
    let targets = found.and_then(|f| result_targets(f.statement));
    let mut analysis = Analysis {
        foreign_key_writes: false,
        kind,
        comment: None,
        params,
        columns,
        cardinality,
        cardinality_reason: reason,
        key: None,
        unique: Vec::new(),
        order: Vec::new(),
        ordered: false,
        outer: match statements.as_deref() {
            Some([Statement::Query(q)]) if !crate::batch::hinted(&rewritten.sql) => outer(q),
            _ => None,
        },
        value: false,
        rewritten,
        sql_mode: None,
        style: lexed.style,
        diagnostics: Vec::new(),
        unresolved: Vec::new(),
        structured: Vec::new(),
        errors: None,
        capabilities: None,
        read_only: statements.as_deref().is_some_and(crate::reads::only_reads),
        notes: Vec::new(),
        tables: None,
        does: None,
        places: Default::default(),
        update_reads: Vec::new(),
    };
    if let Some(ids) = ids {
        ids.apply(&mut analysis, &rows);
    }
    crate::analysis::names(sql, Dialect::Sqlserver, &mut analysis, targets.as_deref(), &|_| None);
    Some(analysis)
}

const GO: &str = "A typed .sql file is one batch, and a GO line separates two, which a driver does not send: leave it out, and the statements run as one batch.";
const SEVERAL_RESULTS: &str = "Reylo types a batch's first result set, and a typed .sql file returns one: a select that returns rows, or a write with an output, in each path through the batch.";

/// Why a statement is not one the analysis reads, by what its tree is.
fn refused(statement: &Statement) -> Option<String> {
    match statement {
        Statement::Query(q) if q.for_clause.as_ref().is_some_and(|f| !matches!(f, sqlparser::ast::ForClause::Browse)) => {
            Some("SQL Server sends a top-level FOR JSON's or FOR XML's text in pieces, which drivers join differently: select it as a column instead, as in select (select … for json path) as doc.".into())
        }
        _ => None,
    }
}

/// What to write instead of a batch the server's describe refused, by its error: a temporary table
/// (11525, 11526), branches whose result sets differ (11509 to 11512), SQL built at run time (11513,
/// 11514), a cursor (11527).
fn undescribed(code: &str) -> Option<&'static str> {
    Some(match code {
        "11525" | "11526" => "SQL Server describes no batch that fills a temporary table: use a table variable, as in declare @t table (id int).",
        "11509" | "11510" | "11511" | "11512" => "Return the same columns from every branch, or put each in a file of its own.",
        "11513" | "11514" => "Name what the SQL built at run time returns, as in exec (@sql) with result sets ((id int, name nvarchar(100))).",
        "11527" => "Read the rows with a select, into a table variable where the batch needs them in steps.",
        _ => return None,
    })
}

/// Whether the server's error says it could not deduce a parameter's type: in this context
/// (11502), from two untyped parameters in one expression (11503), or among several possible
/// types (11506).
fn cannot_deduce(code: &Option<String>) -> bool {
    matches!(code.as_deref(), Some("11502" | "11503" | "11506"))
}

/// The statement as the server deduces its parameters' types: it refuses a name written twice
/// (11508), so each use of a parameter after its first is a parameter of its own there, numbered
/// past the statement's. The first use's type is the parameter's, and the analysis holds the
/// others to it ([`crate::uses`]).
/// Keep the use behind each number for the position and cast in a diagnostic.
fn each_use_apart<'a>(rewritten: &lex::Rewritten, lexed: &'a Lexed) -> (String, Vec<&'a lex::Placeholder>) {
    if lexed.placeholders.is_empty() {
        return Default::default();
    }
    let (mut out, mut last) = (String::with_capacity(rewritten.sql.len()), 0);
    let mut seen = std::collections::HashSet::new();
    let mut uses = Vec::new();
    let mut repeated = Vec::new();
    for (k, &(_, _, start, end)) in rewritten.spans.iter().enumerate() {
        let p = &lexed.placeholders[k];
        if seen.insert(&p.name) {
            uses.push(p);
            continue;
        }
        repeated.push(p);
        out.push_str(&rewritten.sql[last..start]);
        out.push_str(&format!("@p_{}", rewritten.order.len() + repeated.len()));
        last = end;
    }
    out.push_str(&rewritten.sql[last..]);
    uses.extend(repeated);
    (out, uses)
}

/// Each parameter's deduced type, in binding order, by the name the rewrite gave it (`@p_1`).
/// A parameter of a character type takes the database's default collation, whose code page its
/// length in bytes is counted in.
fn deduced(rows: &[Vec<Value>], count: usize, code_page: i64) -> Deduced {
    let mut out: Deduced = vec![None; count];
    for row in rows {
        let Some(name) = row.get(1).and_then(as_str) else { continue };
        let Some(n) = name.strip_prefix("@p_").and_then(|n| n.parse::<usize>().ok()) else { continue };
        let Some(ty) = row.get(3).and_then(as_str) else { continue };
        if n == 0 || n > count {
            continue;
        }
        out[n - 1] = Some(Described { name: ty.to_string(), max_length: int(row.get(4)), precision: int(row.get(5)) as u32, scale: int(row.get(6)) as u32, code_page });
    }
    out
}

/// The parameters' declarations, as the describe of the result takes them: `@p_1 int, …`. A
/// parameter the server named no type for is declared as `sql_variant`, which takes any value.
fn declarations(deduced: &Deduced) -> Option<String> {
    (!deduced.is_empty()).then(|| deduced.iter().enumerate().map(|(i, d)| format!("@p_{} {}", i + 1, d.as_ref().map_or("sql_variant", |d| d.name.as_str()))).collect::<Vec<_>>().join(", "))
}

/// Only compare a single varying declaration. Two widened together can yield the original
/// metadata even if widening either alone changes a decimal expression's precision or scale.
fn wider_declarations(deduced: &Deduced, may_affect_result: impl Fn(usize) -> bool) -> Vec<String> {
    let mut varying = deduced.iter().enumerate().filter_map(|(i, d)| Some((i, crate::types::binding(d.as_ref()?)?.1))).filter(|(i, _)| may_affect_result(*i));
    let Some((i, ty)) = varying.next() else { return Vec::new() };
    if varying.next().is_some() {
        return Vec::new();
    }
    let mut wide = deduced.clone();
    let mut with = |name: &str| {
        wide[i].as_mut()?.name = name.into();
        declarations(&wide)
    };
    let mut out = Vec::from_iter(with(ty));
    // A raw string can also bind as Unicode.
    if ty == "varchar(max)" {
        out.extend(with("nvarchar(max)"));
    }
    out
}

/// Each date and time that may be sent with more digits than its type holds and that `asks`, by its
/// place, with the parameters' declarations where it alone is of the type that holds every digit.
fn finer_declarations(deduced: &Deduced, asks: impl Fn(usize) -> bool) -> Vec<(usize, String, bool)> {
    let finest = |d: &Described| match crate::types::base_name(&d.name).as_str() {
        "datetime" | "smalldatetime" | "datetime2" => Some("datetime2(7)"),
        "time" => Some("time(7)"),
        "datetimeoffset" => Some("datetimeoffset(7)"),
        _ => None,
    };
    let times = deduced.iter().enumerate().filter_map(|(i, d)| Some((i, d.as_ref()?, finest(d.as_ref()?)?)));
    times
        .filter(|(i, d, finest)| d.name != *finest && asks(*i))
        .filter_map(|(i, _, finest)| {
            let mut fine = deduced.clone();
            fine[i].as_mut()?.name = finest.into();
            Some((i, declarations(&fine)?, true))
        })
        .collect()
}

fn int(v: Option<&Value>) -> i64 {
    v.and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(0)
}

fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(as_str).map(String::from)
}

fn described_column(row: &Vec<Value>) -> Described1 {
    Described1 {
        name: text(row.get(2)).unwrap_or_default(),
        nullable: row.get(3).and_then(as_bool).unwrap_or(true),
        ty: Described { name: text(row.get(4)).unwrap_or_default(), max_length: int(row.get(5)), precision: int(row.get(6)) as u32, scale: int(row.get(7)) as u32, code_page: int(row.get(8)) },
        stored: row.get(11).and_then(as_str).is_some_and(|column| !column.is_empty()) && !row.get(17).and_then(as_bool).unwrap_or(false),
    }
}

/// The offset of a line that holds `GO` alone, outside text, as tools that run scripts read one.
fn go_line(sql: &str, lexed: &Lexed) -> Option<usize> {
    let mut at = 0;
    for line in sql.split_inclusive('\n') {
        let word = line.trim();
        let start = at + (line.len() - line.trim_start().len());
        at += line.len();
        let in_text = lexed.opaque.iter().any(|&(s, e)| s <= start && start < e);
        if !in_text && word.split_whitespace().next().is_some_and(|w| w.eq_ignore_ascii_case("go")) && word.split_whitespace().nth(1).is_none_or(|w| w.bytes().all(|c| c.is_ascii_digit())) {
            return Some(start);
        }
    }
    None
}

/// What about a query a query written around it would undo or could not take: its outermost ORDER BY, and its TOP,
/// OFFSET or FETCH. None for one no query around it takes: one that ends with FOR JSON or FOR XML, or a write a WITH leads.
fn outer(q: &Query) -> Option<Outer> {
    let own = Outer { order: q.order_by.is_some(), limit: q.limit_clause.is_some() || q.fetch.is_some(), ..Outer::default() };
    match q.body.as_ref() {
        _ if q.for_clause.is_some() => None,
        SetExpr::Select(select) => Some(Outer { limit: own.limit || select.top.is_some(), ..own }),
        SetExpr::Query(inner) => outer(inner).map(|inner| Outer { order: own.order || inner.order, limit: own.limit || inner.limit, ..own }),
        SetExpr::Insert(_) | SetExpr::Update(_) | SetExpr::Delete(_) | SetExpr::Merge(_) => None,
        SetExpr::SetOperation { .. } | SetExpr::Values(_) | SetExpr::Table(_) => Some(own),
    }
}

/// The kind of statement the tree is: a write's, WITH-led or not ([`write`]).
fn kind(statement: &Statement) -> Option<StatementKind> {
    Some(match write(statement).unwrap_or(statement) {
        Statement::Query(_) => StatementKind::Select,
        Statement::Insert(_) => StatementKind::Insert,
        Statement::Update(_) => StatementKind::Update,
        Statement::Delete(_) => StatementKind::Delete,
        Statement::Merge(_) => StatementKind::Merge,
        _ => return None,
    })
}

/// The write a statement is: an INSERT, an UPDATE, a DELETE or a MERGE, or the one a WITH clause
/// leads, which the tree holds as a query whose body is the write. Everything that turns on whether
/// a statement writes reads it here, never off the tree's top.
pub(crate) fn write(statement: &Statement) -> Option<&Statement> {
    match statement {
        Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_) | Statement::Merge(_) => Some(statement),
        Statement::Query(q) => match q.body.as_ref() {
            SetExpr::Insert(s) | SetExpr::Update(s) | SetExpr::Delete(s) | SetExpr::Merge(s) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

/// The select list, or the `OUTPUT` list, the result's columns are written by.
pub(crate) fn result_items(statement: &Statement) -> Option<&[SelectItem]> {
    match write(statement).unwrap_or(statement) {
        Statement::Query(q) => first_select(q).map(|s| s.projection.as_slice()),
        w => match output(w) {
            Some(OutputClause::Output { select_items, into_table: None, .. }) => Some(select_items.as_slice()),
            _ => None,
        },
    }
}

/// A write's `OUTPUT` clause, which sends its rows or fills a table with them.
pub(crate) fn output(write: &Statement) -> Option<&OutputClause> {
    match write {
        Statement::Insert(i) => i.output.as_ref(),
        Statement::Update(u) => u.output.as_ref(),
        Statement::Delete(d) => d.output.as_ref(),
        Statement::Merge(m) => m.output.as_ref(),
        _ => None,
    }
}

/// The SELECT whose list names a query's columns: the query's own, or its first arm's.
pub(crate) fn first_select(q: &Query) -> Option<&sqlparser::ast::Select> {
    let mut body = q.body.as_ref();
    loop {
        match body {
            SetExpr::Select(s) => return Some(s),
            SetExpr::Query(q) => body = q.body.as_ref(),
            SetExpr::SetOperation { left, .. } => body = left.as_ref(),
            _ => return None,
        }
    }
}

/// How each item of the result list writes its column, for the rules on names
/// ([`crate::analysis::names`]): an alias (`as n`, or T-SQL's `n = …`) or a column read as it is
/// names it; any other expression does not.
fn result_targets(statement: &Statement) -> Option<Vec<ResultTarget>> {
    let items = result_items(statement)?;
    Some(
        items
            .iter()
            .map(|item| match item {
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => ResultTarget::Star,
                SelectItem::ExprWithAlias { .. } | SelectItem::ExprWithAliases { .. } => ResultTarget::Named,
                SelectItem::UnnamedExpr(Expr::Identifier(_) | Expr::CompoundIdentifier(_)) => ResultTarget::Named,
                _ => ResultTarget::Unnamed(None),
            })
            .collect(),
    )
}

/// The table a `select … into` or an `output … into` fills, as the statement names it; none where
/// that is a table variable. The parser reads `output … into t (a)` as a call of `t`.
pub(crate) fn filled(target: &Expr) -> Option<String> {
    let name = match target {
        Expr::Function(f) => f.name.to_string(),
        e => e.to_string(),
    };
    (!name.starts_with('@')).then_some(name)
}

/// Whether a table's name, as the statement writes it, is one of the WITH queries `ctes` names: a
/// name of one part ([`one_part`]), compared without case.
pub(crate) fn names_cte(ctes: &[String], name: &str) -> bool {
    one_part(name).is_some_and(|one| ctes.iter().any(|c| c.eq_ignore_ascii_case(&one)))
}

/// A name of one part, which a statement writes bare, in brackets or in double quotes.
pub(crate) fn one_part(name: &str) -> Option<String> {
    match name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
        Some(inner) if !inner.contains("].[") => Some(inner.replace("]]", "]")),
        _ => match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
            Some(inner) => Some(inner.replace("\"\"", "\"")),
            None => (!name.contains('.')).then(|| name.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlparser::dialect::MsSqlDialect;
    use sqlparser::parser::Parser;
    use reylo_engine_core::api::Answers;
    use reylo_engine_core::host::Host as CoreHost;

    /// The analysis of `sql` with the answers `answer` gives each need, by its query and params.
    fn analyzed(sql: &str, answer: &dyn Fn(&str, &[Value]) -> Result<Vec<Vec<Value>>, crate::api::DbError>) -> Analysis {
        let mut answers: Answers<crate::api::NoDescribe> = Answers::new();
        for _ in 0..4 {
            let host = CoreHost::new(&answers);
            if let Some(a) = analyze(sql, &host, &[]) {
                return a;
            }
            for need in host.needs() {
                if let crate::api::Need::Query { id, sql, params, .. } = need {
                    let a = match answer(&sql, &params) {
                        Ok(rows) => crate::api::Answer::Rows { rows: rows.into() },
                        Err(error) => crate::api::Answer::Error { error },
                    };
                    answers.insert(id, a);
                }
            }
        }
        panic!("no analysis after four rounds");
    }

    fn column(name: &str, nullable: bool, ty: &str, max_length: i64, precision: u32, scale: u32) -> Vec<Value> {
        vec![json!(false), json!(1), json!(name), json!(nullable), json!(ty), json!(max_length), json!(precision), json!(scale), Value::Null, Value::Null, Value::Null, Value::Null, json!(false), Value::Null, Value::Null]
    }

    #[test]
    fn a_browse_origin_needs_the_same_database_table_and_primary_key() {
        let local = "select x.id as person from dbo.people x where x.id = :p";
        for (sql, server, database, table, identity) in [
            (local, None, Some("app"), "people", Some("dbo.people.id")),
            (local, None, Some("other"), "people", None),
            (local, Some("remote"), Some("app"), "people", None),
            (local, None, None, "people", None),
            (local, None, Some("app"), "People", None),
            ("select X.ID as person from dbo.people x where x.Id = :p", None, Some("app"), "people", Some("dbo.people.id")),
            ("select cast(id as int) as person from people", None, Some("app"), "people", None),
            ("select id from other.dbo.people", None, Some("other"), "people", None),
            ("select id from remote.app.dbo.people", Some("remote"), Some("app"), "people", None),
        ] {
            let a = analyzed(sql, &|q, args| {
                if q.contains(FIRST_RESULT_SET) {
                    let mut c = column("person", false, "int", 4, 10, 0);
                    c[9..13].clone_from_slice(&[json!("dbo"), json!(table), json!("id"), json!(true)]);
                    c.extend([json!(server), json!(database), json!(false)]);
                    if args.len() == 2 {
                        return Ok(vec![c]);
                    }
                    assert!(!sql.contains("other.") && !sql.contains("remote."));
                    assert_eq!(args[2..], [json!("[dbo].[people]")]);
                    let mut key = vec![Value::Null; DESCRIBED];
                    key.extend([json!(0), json!("app"), json!("dbo"), json!("people"), json!("id"), json!("int"), json!("dbo"), json!("people"), json!("id"), json!(1)]);
                    return Ok(vec![c, key]);
                }
                if q == UNDECLARED {
                    return Ok(vec![vec![json!(1), json!("@p_1"), json!(56), json!("int"), json!(4), json!(10), json!(0)]]);
                }
                Ok(vec![])
            });
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            assert_eq!(a.columns[0].identity.as_deref(), identity, "{sql}");
        }
    }

    #[test]
    fn a_refused_key_lookup_costs_the_keys_alone() {
        let asked = std::cell::Cell::new(0);
        let a = analyzed("select id from people", &|q, args| {
            assert!(q.contains(FIRST_RESULT_SET), "{q}");
            asked.set(asked.get() + 1);
            if args.len() > 2 {
                return Err(crate::api::DbError { message: "The SELECT permission was denied on the object 'foreign_keys', database 'mssqlsystemresource', schema 'sys'.".into(), code: Some("229".into()), position: None });
            }
            Ok(vec![column("id", false, "int", 4, 10, 0)])
        });
        assert_eq!(asked.get(), 2);
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!((a.columns[0].name.as_str(), a.columns[0].identity.as_deref()), ("id", None));
    }

    #[test]
    fn all_id_sources_come_with_the_one_describe() {
        for (sql, names) in [
            ("select 1 from a cross join b", vec![]),
            ("select x.id from people x", vec!["[people]"]),
            ("select a.id from a join dbo.b b on b.id = a.owner", vec!["[a]", "[dbo].[b]"]),
            ("select id from people for system_time as of '2025-01-01'", vec![]),
            ("delete from people output deleted.id", vec!["[people]"]),
            ("update a set owner = null output inserted.id from dbo.a a join b on b.id = a.owner", vec!["[dbo].[a]", "[b]"]),
        ] {
            let asked = std::cell::Cell::new(0);
            analyzed(sql, &|q, args| {
                assert!(q.contains(FIRST_RESULT_SET), "{q}");
                assert_eq!(args[2..], names, "{sql}");
                asked.set(asked.get() + 1);
                Ok(vec![column("id", false, "int", 4, 10, 0)])
            });
            assert_eq!(asked.get(), 1, "{sql}");
        }
    }

    #[test]
    fn comparing_all_max_cannot_clear_two_independent_bindings() {
        let text = Some(Described { name: "varchar(30)".into(), max_length: 30, precision: 0, scale: 0, code_page: 1252 });
        let id = Some(Described { name: "int".into(), max_length: 4, precision: 10, scale: 0, code_page: 0 });
        assert_eq!(wider_declarations(&vec![id, text.clone()], |_| true), ["@p_1 int, @p_2 varchar(max)", "@p_1 int, @p_2 nvarchar(max)"]);
        assert!(wider_declarations(&vec![text.clone(), text], |_| true).is_empty());
    }

    #[test]
    fn types_a_select_from_the_server_s_describe() {
        let a = analyzed("select id, name from users where id = :id", &|sql, params| {
            if sql == UNDECLARED {
                assert_eq!(params, [json!("select id, name from users where id = @p_1")]);
                return Ok(vec![vec![json!(1), json!("@p_1"), json!(56), json!("int"), json!(4), json!(10), json!(0)]]);
            }
            if sql.contains(FIRST_RESULT_SET) {
                assert_eq!(params[1], json!("@p_1 int"));
                return Ok(vec![column("id", false, "int", 4, 10, 0), column("name", true, "nvarchar(50)", 100, 0, 0)]);
            }
            Ok(vec![])
        });
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(a.rewritten.sql, "select id, name from users where id = @p_1");
        assert_eq!(a.params[0].ty.label.as_deref(), Some("int"));
        assert_eq!((a.columns[0].nullable, a.columns[1].nullable), (false, true));
        assert_eq!(a.kind, Some(StatementKind::Select));
        assert!(a.read_only);
    }

    #[test]
    fn a_rollup_over_a_key_returns_its_row_and_the_total() {
        let customers = |sql: &str| {
            analyzed(sql, &|query, _| {
                if query == crate::cardinality::unique_keys(1) {
                    return Ok(vec![vec![json!(0), json!(1), json!("id"), json!("int"), Value::Null, json!(0), Value::Null]]);
                }
                if query.contains(FIRST_RESULT_SET) {
                    return Ok(vec![column("id", true, "int", 4, 10, 0), column("n", true, "int", 4, 10, 0)]);
                }
                Ok(vec![])
            })
        };
        for sql in ["select id, count(*) as n from dbo.customers where id = 1 group by rollup(id)", "select id, count(*) as n from dbo.customers where id = 1 group by cube(id)"] {
            let a = customers(sql);
            assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
            assert_eq!(a.cardinality, Cardinality::Many, "{sql}");
        }
        assert_eq!(customers("select id, count(*) as n from dbo.customers where id = 1 group by id").cardinality, Cardinality::AtMostOne);
    }

    #[test]
    fn a_write_a_with_clause_leads_is_the_write() {
        // The tree holds a WITH-led write as a query whose body is the write: it writes all the
        // same. What it writes is [`crate::reads`]'s.
        let nothing = |_: &str, _: &[Value]| -> Result<Vec<Vec<Value>>, crate::api::DbError> { Ok(vec![]) };
        for (sql, kind) in [
            ("with x as (select 1 as id) update users set name = 'a' where id in (select id from x)", StatementKind::Update),
            ("with x as (select 1 as id) delete from users where id in (select id from x)", StatementKind::Delete),
            ("with x as (select id from users where id = 1) delete from x", StatementKind::Delete),
            ("with x as (select id from users), y as (select id from x where id = 1) delete from y", StatementKind::Delete),
            ("with x as (select id from users where id = 1) delete from [x]", StatementKind::Delete),
            ("with x as (select 1 as a) insert into users (id) select a from x", StatementKind::Insert),
            ("with x as (select 1 as id) merge into users using x on users.id = x.id when matched then delete;", StatementKind::Merge),
        ] {
            let a = analyzed(sql, &nothing);
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            assert_eq!(a.kind, Some(kind), "{sql}");
            assert!(!a.read_only, "{sql}");
        }
        // A WITH query's name, bare, in brackets or in quotes, in any case; never a name of two parts.
        let ctes = ["x".to_string()];
        assert!(["x", "X", "[x]", "\"X\""].iter().all(|n| names_cte(&ctes, n)));
        assert!(["dbo.x", "[dbo].[x]", "y"].iter().all(|n| !names_cte(&ctes, n)));
    }

    #[test]
    fn a_batch_is_read_only_where_its_every_statement_only_reads() {
        // The rule is the tree's ([`crate::reads`]); here, that the analysis takes it.
        let nothing = |_: &str, _: &[Value]| -> Result<Vec<Vec<Value>>, crate::api::DbError> { Ok(vec![]) };
        for (sql, read_only) in [
            ("select id from users with (nolock)", true),
            ("declare @n int = 1; select id from users where id = @n", true),
            ("select a into t2 from t union all select a from u union all select a from v", false),
            ("select top 1 id from q with (updlock, readpast, rowlock) order by id", false),
            ("set nocount on; select id from users", false),
            ("select * from openquery(lnk, 'select 1 as a')", false),
            ("select 1 as a\ncheckpoint", false),
            ("select next value for dbo.s as id", false),
        ] {
            assert_eq!(analyzed(sql, &nothing).read_only, read_only, "{sql}");
        }
    }

    #[test]
    fn a_parameter_the_server_cannot_type_asks_for_a_cast() {
        let a = analyzed("select :p as p", &|sql, _| {
            if sql == DATABASE_CODE_PAGE {
                return Ok(vec![vec![json!(1252)]]);
            }
            assert_eq!(sql, UNDECLARED);
            Err(crate::api::DbError { message: "The parameter type for '@p_1' cannot be uniquely deduced; two possibilities are 'sql_variant' and 'xml'.".into(), code: Some("11506".into()), position: None })
        });
        assert_eq!(a.diagnostics.len(), 1);
        assert_eq!((a.diagnostics[0].start, a.diagnostics[0].length), (7, 2));
        assert!(a.diagnostics[0].message.starts_with("SQL Server cannot tell the type of :p here (The parameter type for ':p' cannot be uniquely deduced"), "{}", a.diagnostics[0].message);
    }

    #[test]
    fn only_the_untyped_openjson_document_gets_the_json_cast() {
        let sql = "select :other from t cross apply openjson(:doc) with (id int) j";
        for n in [1, 2] {
            let a = analyzed(sql, &|query, _| {
                if query == DATABASE_CODE_PAGE {
                    return Ok(vec![]);
                }
                Err(crate::api::DbError { message: format!("Cannot deduce '@p_{n}'."), code: Some("11506".into()), position: None })
            });
            let d = &a.diagnostics[0];
            assert_eq!(d.server_code.as_deref(), Some("11506"));
            assert_eq!(&sql[d.start..d.start + d.length], if n == 2 { ":doc" } else { ":other" });
            assert_eq!(d.message.contains("openjson(cast(:doc as nvarchar(max)))"), n == 2, "{}", d.message);
        }
        let sql = "select cast(:doc as nvarchar(max)) as original from openjson(:doc)";
        let a = analyzed(sql, &|query, _| {
            if query == DATABASE_CODE_PAGE {
                return Ok(vec![]);
            }
            Err(crate::api::DbError { message: "Cannot deduce '@p_2'.".into(), code: Some("11506".into()), position: None })
        });
        assert_eq!(a.diagnostics[0].start, sql.rfind(":doc").unwrap());
        assert!(a.diagnostics[0].message.contains("openjson(cast(:doc as nvarchar(max)))"));
    }

    #[test]
    fn a_batch_returns_one_result_set_and_has_no_go_line() {
        let none = |_: &str, _: &[Value]| -> Result<Vec<Vec<Value>>, crate::api::DbError> { panic!("nothing is asked") };
        assert!(analyzed("select 1 as a select 2 as b", &none).diagnostics[0].message.starts_with("Reylo types a batch's first result set, and a typed .sql file returns one"));
        assert!(analyzed("select 1 as a; if @f = 1 select 2 as b", &none).diagnostics[0].message.ends_with("This one may return two or more."));
        let go = analyzed("create table t (a int)\ngo\nselect a from t", &none);
        assert_eq!((go.diagnostics[0].start, go.diagnostics[0].message.as_str()), (23, GO));
        assert_eq!(go_line("select 'a\ngo\n' as x", &lex::lex("select 'a\ngo\n' as x", Dialect::Sqlserver).unwrap()), None);
    }

    #[test]
    fn the_probe_of_the_columns_is_asked_only_where_its_answer_counts() {
        // A server whose `users` holds `id` and `code` NOT NULL and `name` and `alt` nullable, and
        // which, as SQL Server does, says a column of a table as the table holds it and calls every
        // computed column nullable.
        let not_null = |column: &str| matches!(column, "id" | "code");
        let run = |sql: &str, params: &[(&str, i64)]| {
            let asked = std::cell::RefCell::new(Vec::new());
            let a = analyzed(sql, &|query, args| {
                if query == UNDECLARED {
                    return Ok(params.iter().enumerate().map(|(i, (ty, length))| vec![json!(i + 1), json!(format!("@p_{}", i + 1)), json!(0), json!(ty), json!(length), json!(0), json!(0)]).collect());
                }
                if !query.contains(FIRST_RESULT_SET) {
                    return Ok(vec![]);
                }
                let text = args[0].as_str().unwrap();
                asked.borrow_mut().push((text.to_string(), args[1].clone()));
                let Some(Statement::Query(q)) = Parser::parse_sql(&MsSqlDialect {}, text).unwrap().pop() else { panic!("{text}") };
                let SetExpr::Select(s) = q.body.as_ref() else { panic!("{text}") };
                Ok(s.projection
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        let nullable = match item {
                            SelectItem::UnnamedExpr(Expr::Identifier(c)) | SelectItem::ExprWithAlias { expr: Expr::Identifier(c), .. } => !not_null(&c.value),
                            _ => true,
                        };
                        column(&format!("c{i}"), nullable, "int", 4, 10, 0)
                    })
                    .collect())
            });
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            (asked.into_inner(), a.columns.iter().map(|c| c.nullable).collect::<Vec<_>>())
        };
        // No probe where the result's describe and the WHERE say all the probe could.
        for (sql, nullable) in [
            ("select id, code, name as n from users where id = :id", vec![false, false, true]),
            ("select count(*) as n, coalesce(alt, N'_') as a, alt from users", vec![false, false, true]),
            ("select upper(name) as u, alt from users where name is not null", vec![false, true]),
            ("select alt, count(*) as n from users group by rollup(alt)", vec![true, false]),
        ] {
            let (asked, got) = run(sql, &[("int", 4)]);
            assert_eq!(asked.len(), 1, "{sql}: {asked:?}");
            assert_eq!(got, nullable, "{sql}");
        }
        // The whole probe, bare columns too, where it decides a computed one.
        let (asked, got) = run("select upper(code) as u, upper(name) as v, alt from users", &[]);
        assert_eq!(asked.iter().map(|(sql, _)| sql.as_str()).collect::<Vec<_>>(), ["select upper(code) as u, upper(name) as v, alt from users", "SELECT code, name, alt FROM users"]);
        assert_eq!(got, [false, true, true]);
        // And under every wider declaration of a parameter, which compares each describe.
        let (asked, got) = run("select id, :tag as tag from users", &[("varchar(10)", 10)]);
        assert_eq!(asked.iter().filter(|(sql, _)| sql.starts_with("SELECT id, @p_1 FROM")).count(), 3, "{asked:?}");
        assert_eq!(asked.len(), 6, "{asked:?}");
        assert_eq!(got, [false, true]);
    }

    #[test]
    fn a_lookup_s_keys_are_asked_once_with_the_checks_that_hold_a_column() {
        let asked = std::cell::RefCell::new(Vec::new());
        let answer = |sql: &str, params: &[Value]| {
            asked.borrow_mut().push((sql.to_string(), params.to_vec()));
            if sql.contains(FIRST_RESULT_SET) {
                return Ok(vec![column("name", true, "nvarchar(20)", 40, 0, 0)]);
            }
            // `tokens (id int primary key, kind varchar, name nvarchar)` and its CHECK, for each table.
            if [1, 2].iter().any(|n| sql == crate::cardinality::unique_keys(*n)) {
                let table = |i: usize| {
                    let column = |index: Value, name: &str, ty: &str, collation: Value| vec![json!(i), index, json!(name), json!(ty), collation, json!(0), Value::Null];
                    let string = json!("Latin1_General_CI_AS");
                    let check = vec![json!(i), Value::Null, Value::Null, Value::Null, Value::Null, Value::Null, json!("([kind]<>'service' OR [name] IS NOT NULL)")];
                    [column(json!(1), "id", "int", Value::Null), column(Value::Null, "kind", "varchar", string.clone()), column(Value::Null, "name", "nvarchar", string), check]
                };
                return Ok((0..params.len()).flat_map(table).collect());
            }
            Ok(vec![])
        };
        let a = analyzed("select name from tokens where kind = 'service' and id = 1", &answer);
        assert!(!a.columns[0].nullable, "{:?}", a.columns);
        // The keys bound the row count as they do with no CHECK beside them.
        assert_eq!(a.cardinality, Cardinality::AtMostOne);
        // Every request for keys, as the tables each names.
        let keys = || asked.borrow_mut().drain(..).filter(|(sql, _)| sql.contains("sys.index_columns") && !sql.contains(FIRST_RESULT_SET)).map(|(_, names)| names).collect::<Vec<_>>();
        assert_eq!(keys(), [[json!("tokens")]]);
        // A join's tables are asked of together, where their keys may bound it, and their CHECKs come
        // with the keys: of a table whose row is there, and none where nothing was asked.
        for (sql, names, cardinality, nullable) in [
            ("select t.name from tokens t join dbo.tokens u on u.id = t.id where t.kind = 'service' and t.id = 1", vec![vec![json!("tokens"), json!("dbo.tokens")]], Cardinality::AtMostOne, false),
            ("select t.name from tokens u left join tokens t on t.id = u.id and t.kind = 'service' where u.id = 1", vec![vec![json!("tokens"), json!("tokens")]], Cardinality::AtMostOne, true),
            ("select t.name from tokens t join tokens u on u.id = t.id where t.kind = 'service'", vec![vec![json!("tokens"), json!("tokens")]], Cardinality::Many, false),
            // Nothing equals a value, and a TOP 1 bounds the rest.
            ("select t.name from tokens t join tokens u on u.id = t.id where t.id > 1", vec![], Cardinality::Many, true),
            ("select top 1 t.name from tokens t join tokens u on u.id = t.id where t.id = 1", vec![], Cardinality::AtMostOne, true),
            ("select name from tokens", vec![], Cardinality::Many, true),
            ("update tokens set name = null output inserted.name where id = 1", vec![vec![json!("tokens")]], Cardinality::AtMostOne, true),
            ("update tokens set name = null where id = 1", vec![], Cardinality::Many, true),
        ] {
            let a = analyzed(sql, &answer);
            assert_eq!((a.columns[0].nullable, a.cardinality, keys()), (nullable, cardinality, names), "{sql}");
        }
        // Keys the server refuses to tell bound nothing.
        let refused = analyzed("select t.name from tokens t join tokens u on u.id = t.id where t.id = 1", &|sql, params| if sql == FIRST_RESULT_SET { answer(sql, params) } else { Err(crate::api::DbError { message: "permission denied".into(), code: Some("229".into()), position: None }) });
        assert_eq!(refused.cardinality, Cardinality::Many);
        // After a `use`, the table is another database's, and an isolation level may read rows a
        // CHECK is yet to refuse.
        assert!(analyzed("use otherdb; select name from tokens where kind = 'service'", &answer).columns[0].nullable);
        assert!(analyzed("set transaction isolation level read uncommitted; select name from tokens where kind = 'service'", &answer).columns[0].nullable);
        assert!(!analyzed("set transaction isolation level snapshot; select name from tokens where kind = 'service'", &answer).columns[0].nullable);
    }

    #[test]
    fn a_result_after_a_use_keeps_the_server_s_types() {
        // After a `use`, the batch reads another database's tables, so nothing is asked of the
        // connection's own: no probe of the columns, no key and no written table's columns.
        let asked = std::cell::RefCell::new(Vec::new());
        let a = analyzed("use otherdb; insert into dbo.log (id) values (@id); select n + 1 as n from dbo.t where id = @id2", &|sql, _| {
            asked.borrow_mut().push(sql.to_string());
            if sql == UNDECLARED {
                return Ok(vec![vec![json!(1), json!("@p_1"), json!(56), json!("int"), json!(4), json!(10), json!(0)], vec![json!(2), json!("@p_2"), json!(56), json!("int"), json!(4), json!(10), json!(0)]]);
            }
            if sql == FIRST_RESULT_SET {
                return Ok(vec![column("n", true, "int", 4, 10, 0)]);
            }
            Ok(vec![])
        });
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert!(a.columns[0].nullable);
        assert_eq!(a.cardinality, Cardinality::Many);
        let asked = asked.borrow();
        assert_eq!(asked.iter().filter(|q| *q == FIRST_RESULT_SET).count(), 1, "{asked:?}");
        assert!(!asked.iter().any(|q| *q == crate::cardinality::unique_keys(1) || q == crate::params::TABLE_COLUMNS), "{asked:?}");
    }
}
