//! Where in a statement's text each of its scans is ([`reylo_engine::scans`]): the table the plan
//! reads whole, found among the statement's table references by the name the plan gives it.

use crate::lsp::reading::{for_grammar, scopes, tokens};
use reylo_engine::scans::Finding;
use reylo_engine_core::dialect::Dialect as Engine;
use syntax::Dialect;

/// The lines that report each scan of the statement `sql`, as a compiler reports a place in a file:
/// `file:line:column:`, then the message (after `warning:` where `warning`), then the statement's
/// line with the table's name marked.
pub fn reported(dialect: Engine, file: Option<&str>, sql: &str, scans: &[Finding], warning: bool) -> Vec<String> {
    use reylo_migrate::commands::paint;
    let grammar = grammar(dialect);
    let mut out = Vec::new();
    for finding in scans {
        let (start, end) = located(grammar, sql, finding);
        let message = finding.message(dialect.title());
        let mut lines = crate::analyze::placed(file, sql, start, end, &message, |marks| paint("yellow", &marks));
        // The place in bold, and the label, as a compiler paints them.
        let (place, rest) = lines[0].split_at(lines[0].len() - message.len() - 1);
        let label = if warning { format!("{} ", paint("bold", &paint("yellow", "warning:"))) } else { String::new() };
        lines[0] = format!("{} {label}{}", paint("bold", place), rest.trim_start());
        out.extend(lines);
    }
    out
}

/// The grammar a dialect's statements are read with.
pub fn grammar(dialect: Engine) -> Dialect {
    match dialect {
        Engine::Postgres => Dialect::Postgres,
        Engine::Mysql => Dialect::Mysql,
        Engine::Sqlite => Dialect::Sqlite,
        Engine::Clickhouse => Dialect::ClickHouse,
        Engine::Sqlserver => Dialect::SqlServer,
    }
}

/// The byte range in `sql` of the table a scan reads: the first reference the plan's name for it
/// answers to (its alias, where the plan gives one), else the first that names the table. A
/// foreign key's check reads a table the statement doesn't name, for the rows it writes of the
/// table the key references, so it is placed on that table. A scan no reference answers to, as in
/// a view's body or a cascade's, is placed at the statement's first word.
pub fn located(dialect: Dialect, sql: &str, finding: &Finding) -> (usize, usize) {
    let scan = &finding.scan;
    let text = for_grammar(dialect, sql);
    let tree = syntax::parse(dialect, &text);
    let toks = tokens(dialect, &tree, sql);
    let read = scopes(dialect, &toks);
    let sources = read.queries.iter().flat_map(|q| &q.sources);
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let by_alias = scan.alias.as_deref().and_then(|alias| sources.clone().find(|s| s.alias.as_deref().is_some_and(|a| same(a, alias))));
    let by_name = || sources.clone().find(|s| same(&s.name, &scan.table) && s.alias.as_deref().is_none_or(|a| scan.alias.is_none() || same(a, scan.named())));
    let by_table = || sources.clone().find(|s| same(&s.name, &scan.table));
    let found = match &finding.foreign_key {
        Some(references) => sources.clone().find(|s| same(&s.name, references)),
        None => by_alias.or_else(by_name).or_else(by_table),
    };
    match found {
        Some(source) => (source.at.0 as usize, source.at.1 as usize),
        None => toks.first().map_or((0, sql.len()), |t| (t.start as usize, t.end as usize)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reylo_engine::scans::Scan;

    fn scan(table: &str, alias: Option<&str>) -> Finding {
        Scan { table: table.into(), alias: alias.map(String::from), join: false, condition: None, columns: vec![] }.into()
    }

    fn at<'s>(dialect: Dialect, sql: &'s str, s: &Finding) -> &'s str {
        let (start, end) = located(dialect, sql, s);
        &sql[start..end]
    }

    #[test]
    fn a_scan_is_placed_on_the_table_its_alias_names() {
        let sql = "select m.provider, count(*) as calls\nfrom models m\njoin calls c on c.model = m.name\nwhere m.provider = :provider";
        let (start, _) = located(Dialect::Postgres, sql, &scan("calls", Some("c")));
        assert_eq!(&sql[start..start + 7], "calls c");
        assert_eq!(at(Dialect::Postgres, sql, &scan("models", Some("m"))), "models");
    }

    #[test]
    fn a_scan_with_no_alias_is_placed_on_its_tables_name_in_every_statement_kind() {
        for (dialect, sql) in [(Dialect::Postgres, "select id from calls where status = :status"), (Dialect::Sqlite, "delete from calls where at < :before"), (Dialect::Mysql, "update calls set status = 'closed' where status = :status"), (Dialect::Postgres, "select id from \"Calls\" where status = $1")] {
            let table = if sql.contains("\"Calls\"") { "Calls" } else { "calls" };
            assert!(at(dialect, sql, &scan(table, None)).trim_matches('"') == table, "{sql}");
        }
    }

    #[test]
    fn a_foreign_keys_check_is_placed_on_the_table_the_key_references() {
        let key = |references: &str| {
            let mut finding = scan("children", None);
            finding.foreign_key = Some(references.into());
            finding
        };
        for (dialect, sql) in [(Dialect::Postgres, "delete from users where id = :id"), (Dialect::Sqlite, "update users u set id = :new where id = :id"), (Dialect::Postgres, "merge into users u using (select :id::int8 as id) s on u.id = s.id when matched then delete")] {
            assert_eq!(at(dialect, sql, &key("users")), "users", "{sql}");
        }
        // A cascade's check, of a table the statement doesn't name, is placed at its first word.
        assert_eq!(at(Dialect::Postgres, "delete from users where id = :id", &key("posts")), "delete");
    }
}
