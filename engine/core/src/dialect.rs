//! The dialects the engine reads: the name a request carries, and the placeholder rules the lexer
//! applies, which are settled before any database's parser runs. Each dialect is read by its own
//! database's engine: Postgres with its own grammar (`engine/syntax`), SQLite through SQLite's own resolved tree, MySQL
//! from the server's prepare metadata and a tree of TiDB's grammar (`engine/syntax`), ClickHouse from the server's own
//! `DESCRIBE` of the statement and its plan, SQL Server from the server's
//! `sp_describe_first_result_set` and a `sqlparser` tree.

use crate::lex::Target;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dialect {
    Postgres,
    Sqlite,
    Mysql,
    Sqlserver,
    Clickhouse,
}

impl Dialect {
    pub fn name(self) -> &'static str {
        match self {
            Dialect::Postgres => "postgres",
            Dialect::Sqlite => "sqlite",
            Dialect::Mysql => "mysql",
            Dialect::Sqlserver => "sqlserver",
            Dialect::Clickhouse => "clickhouse",
        }
    }

    /// The database's name in a message.
    pub fn title(self) -> &'static str {
        match self {
            Dialect::Postgres => "Postgres",
            Dialect::Sqlite => "SQLite",
            Dialect::Mysql => "MySQL",
            Dialect::Sqlserver => "SQL Server",
            Dialect::Clickhouse => "ClickHouse",
        }
    }

    /// The database a URL's scheme names, compared without regard to case: the one table every
    /// reader of a database URL takes its answer from (`dialectOf` in src/project.ts is its port).
    /// ClickHouse is named by the URL of its HTTP interface after `clickhouse+`, as an app gives it
    /// to @clickhouse/client: a bare `http://` or `https://` names no one database.
    pub fn of_scheme(scheme: &str) -> Option<Dialect> {
        match scheme.to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" => Some(Dialect::Postgres),
            "mysql" | "mariadb" => Some(Dialect::Mysql),
            "sqlite" | "file" => Some(Dialect::Sqlite),
            "sqlserver" | "mssql" => Some(Dialect::Sqlserver),
            "clickhouse+http" | "clickhouse+https" => Some(Dialect::Clickhouse),
            _ => None,
        }
    }

    /// The placeholder form an analysis hands the statement back in, the one the driver binds.
    pub fn binds(self) -> Target {
        match self {
            Dialect::Postgres => Target::Dollar,
            Dialect::Sqlite | Dialect::Mysql => Target::Question,
            Dialect::Sqlserver => Target::AtNumbered,
            Dialect::Clickhouse => Target::Braced,
        }
    }
}
