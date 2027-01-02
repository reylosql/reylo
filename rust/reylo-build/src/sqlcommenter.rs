//! The sqlcommenter comment (<https://google.github.io/sqlcommenter/spec/>) each statement is sent with, as the
//! TypeScript loader writes it (`src/sqlcommenter.ts`), unless the project file says `sqlcommenter: false`:
//! `/*file='src%2Fqueries.rs'*/`, the file the statement is in, from the project's root.

use crate::Dialect;
use std::fmt::Write as _;

/// The comment that names `source`.
pub(crate) fn comment(source: &str) -> String {
    let mut tag = String::from("/*file='");
    // As JavaScript's encodeURIComponent has it, and a quote escaped.
    for byte in source.bytes() {
        match byte {
            b'\'' => tag.push_str("\\'"),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'(' | b')' => tag.push(byte as char),
            _ => write!(tag, "%{byte:02X}").expect("a String takes any text"),
        }
    }
    tag.push_str("'*/");
    tag
}

/// `sql` with a comment naming `source`: at its end, before a closing semicolon, and on SQLite and ClickHouse at its
/// start. SQLite names a column with no alias after its text, a comment that follows it included, and ClickHouse reads
/// what follows an insert's `values` as its rows.
pub(crate) fn tagged(sql: &str, source: &str, dialect: Dialect) -> String {
    let tag = comment(source);
    if matches!(dialect, Dialect::Sqlite | Dialect::Clickhouse) {
        return format!("{tag} {sql}");
    }
    let body = sql.trim_end_matches([' ', '\t', '\n', '\r', '\x0c', '\x0b', ';']);
    let semicolon = if sql[body.len()..].contains(';') { ";" } else { "" };
    // A line comment on the last line would take the tag in, so after one the tag goes on a line of its own.
    let last = body.rsplit('\n').next().unwrap_or(body);
    let space = if last.contains("--") || last.contains('#') { "\n" } else { " " };
    format!("{body}{space}{tag}{semicolon}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_statement_names_its_file() {
        for (sql, dialect, sent) in [
            ("select 1", Dialect::Postgres, "select 1 /*file='src%2Fit\\'s%20é.sql'*/"),
            ("select 1 ;\n", Dialect::Mysql, "select 1 /*file='src%2Fit\\'s%20é.sql'*/;"),
            ("select 1 -- one", Dialect::Postgres, "select 1 -- one\n/*file='src%2Fit\\'s%20é.sql'*/"),
            ("select 1 + 1", Dialect::Sqlite, "/*file='src%2Fit\\'s%20é.sql'*/ select 1 + 1"),
            ("insert into t values (1)", Dialect::Clickhouse, "/*file='src%2Fit\\'s%20é.sql'*/ insert into t values (1)"),
        ] {
            assert_eq!(tagged(sql, "src/it's é.sql", dialect), sent.replace('é', "%C3%A9"));
        }
    }
}
