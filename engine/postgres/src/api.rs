//! The Postgres side of the request protocol ([`reylo_engine_core::api`]): what a describe is
//! answered with, and [`Postgres`].

use crate::host::Host;
use reylo_engine_core::database::Database;
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::errors::Errors;
use reylo_engine_core::host::Lazy;
use serde::Deserialize;

pub use reylo_engine_core::api::{Analysis, Asks, Column, DbError, Diagnostic, Need, Param, Response, Scope, Stored};

/// What the host learned for one need: a describe is a [`RawDescribe`].
pub type Answer = reylo_engine_core::api::Answer<RawDescribe>;
pub type Answers = reylo_engine_core::api::Answers<RawDescribe>;

/// A Parse/Describe result as the driver reports it: parameter type oids in order, and result
/// columns with their type and, for a plain column, the table oid and attribute number.
#[derive(Debug, Clone, Deserialize)]
pub struct RawDescribe {
    pub params: Vec<u32>,
    pub columns: Vec<RawColumn>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawColumn {
    pub name: String,
    pub oid: u32,
    #[serde(default)]
    pub table: u32,
    #[serde(default)]
    pub attnum: i32,
    /// The column's type modifier as RowDescription reports it (`varchar(20)`, `numeric(10,2)`);
    /// -1, none, where the host sends none.
    #[serde(default = "crate::pgtypes::no_typmod")]
    pub typmod: i32,
}

/// Postgres, for [`reylo_engine_core::api::call`].
pub struct Postgres;

impl Database for Postgres {
    const DIALECT: Dialect = Dialect::Postgres;
    const FINGERPRINT: &'static str = crate::FINGERPRINT;
    type Describe = RawDescribe;

    fn analyze(sql: &str, host: &Host) -> Lazy<Analysis> {
        crate::postgres::analyze(sql, host)
    }

    /// The constraint errors the statement may raise, where it runs only the server's own code.
    fn errors(analysis: &Analysis, host: &Host) -> Lazy<Option<Errors>> {
        crate::errors::errors(analysis, host)
    }

    /// Whether the engine finds nothing in the statement that could write.
    fn read_only(analysis: &Analysis, host: &Host) -> Lazy<bool> {
        crate::errors::read_only(analysis, host)
    }

    /// What running the statement may do: the tables it reaches, and what it does beyond their rows.
    fn capabilities(analysis: &Analysis, host: &Host) -> Lazy<Option<reylo_engine_core::types::Capabilities>> {
        crate::capabilities::capabilities(analysis, host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reylo_engine_core::replay::AnswerCache;
    use serde_json::Value;

    /// A server that answers every describe with one integer column of `users` and every catalog
    /// query with no rows, and writes down the text of every catalog query it is asked.
    #[derive(Default)]
    struct Recording {
        asked: std::sync::Mutex<Vec<String>>,
    }

    impl reylo_engine_core::replay::ConcurrentAnswerer<RawDescribe> for Recording {
        type Error = String;
        fn describe(&self, _sql: &str) -> impl std::future::Future<Output = Result<Result<RawDescribe, DbError>, String>> + Send {
            async { Ok(Ok(RawDescribe { params: vec![], columns: vec![RawColumn { name: "id".into(), oid: 23, table: 16384, attnum: 1, typmod: -1 }] })) }
        }
        fn query(&self, sql: &str, _params: &[Value]) -> impl std::future::Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, String>> + Send {
            self.asked.lock().unwrap().push(sql.to_string());
            async { Ok(Ok(Vec::new())) }
        }
    }

    /// A server whose `tokens` holds a CHECK the analysis reads (or none, without `checked`),
    /// which writes down each catalog query it is asked with its parameters.
    #[derive(Default)]
    struct Checked {
        checked: bool,
        asked: std::sync::Mutex<Vec<(String, Vec<Value>)>>,
    }

    impl reylo_engine_core::replay::ConcurrentAnswerer<RawDescribe> for Checked {
        type Error = String;
        fn describe(&self, _sql: &str) -> impl std::future::Future<Output = Result<Result<RawDescribe, DbError>, String>> + Send {
            async { Ok(Ok(RawDescribe { params: vec![], columns: vec![RawColumn { name: "name".into(), oid: 25, table: 16384, attnum: 2, typmod: -1 }] })) }
        }
        fn query(&self, sql: &str, params: &[Value]) -> impl std::future::Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, String>> + Send {
            self.asked.lock().unwrap().push((sql.to_string(), params.to_vec()));
            let rows = if sql == crate::cardinality::COLUMNS_QUERY.sql() {
                vec![vec![
                    serde_json::json!("tokens"),
                    serde_json::json!(["kind", "name"]),
                    serde_json::json!([25, 25]),
                    serde_json::json!([true, true]),
                    serde_json::json!(false),
                    serde_json::json!([25, 25]),
                    serde_json::json!(if self.checked { vec!["kind <> 'service'::text OR name IS NOT NULL"] } else { Vec::new() }),
                    serde_json::json!(["b", "b"]),
                ]]
            } else {
                Vec::new()
            };
            async { Ok(Ok(rows)) }
        }
    }

    #[test]
    fn a_relations_checks_cost_no_question_the_analysis_did_not_ask() {
        use reylo_engine_core::replay::run_concurrent;
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        // A plain column and one an expression reads through the leaf probe: the relation's columns,
        // CHECKs among them, are the question the row-count proof asks anyway, so a table with a
        // CHECK is asked what one without is, and only the CHECK narrows the plain column.
        for (sql, narrows) in [("select name from tokens where kind = 'service'", true), ("select length(name) as name from tokens where kind = 'service'", false)] {
            let run = |checked: bool| {
                let host = Checked { checked, ..Checked::default() };
                let analysis = runtime.block_on(run_concurrent::<Postgres, _>(sql, &host, &mut AnswerCache::until_cleared())).unwrap();
                let mut asked: Vec<String> = host.asked.into_inner().unwrap().into_iter().map(|(q, p)| format!("{q} {p:?}")).collect();
                asked.sort();
                (asked, analysis.columns[0].nullable)
            };
            let ((with, narrowed), (without, nullable)) = (run(true), run(false));
            assert_eq!(with, without, "{sql}");
            assert_eq!(with.iter().filter(|q| q.starts_with(crate::cardinality::COLUMNS_QUERY.sql())).count(), 1, "{sql}");
            if narrows {
                assert!(!narrowed && nullable, "{sql}");
            }
        }
    }

    #[test]
    fn a_request_for_the_columns_alone_reads_no_key_and_no_effect() {
        use crate::cardinality::{COLUMNS_QUERY, TRIGGERS_QUERY, UNIQUE_KEYS_QUERY};
        use crate::capabilities::TABLES_QUERY;
        use reylo_engine_core::replay::{columns_concurrent, run_concurrent};
        fn read(value: impl serde::Serialize) -> Value {
            serde_json::to_value(value).unwrap()
        }
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        for (sql, writes) in [("select * from users", false), ("update users set id = id returning id", true)] {
            let (whole, alone) = (Recording::default(), Recording::default());
            let analysis = runtime.block_on(run_concurrent::<Postgres, _>(sql, &whole, &mut AnswerCache::until_cleared())).unwrap();
            let columns = runtime.block_on(columns_concurrent::<Postgres, _>(sql, &alone, &mut AnswerCache::until_cleared())).unwrap();
            assert_eq!((read(&columns.columns), read(&columns.diagnostics)), (read(&analysis.columns), read(&analysis.diagnostics)), "{sql}");
            let (whole, alone) = (whole.asked.into_inner().unwrap(), alone.asked.into_inner().unwrap());
            let (whole_asks, alone_asks) = (|text: &str| whole.iter().any(|sql| sql == text), |text: &str| alone.iter().any(|sql| sql == text));
            // What the capabilities read, only for the whole analysis.
            assert!(whole_asks(TABLES_QUERY) && !alone_asks(TABLES_QUERY), "{sql}: {whole:?} {alone:?}");
            // The relation's columns, which type the result, are read either way; its keys only
            // for the whole analysis, and its triggers and rules too where the statement writes,
            // since they say what its rows hold.
            assert!(whole_asks(COLUMNS_QUERY.sql()) && alone_asks(COLUMNS_QUERY.sql()), "{sql}");
            assert!(whole_asks(UNIQUE_KEYS_QUERY.sql()) && !alone_asks(UNIQUE_KEYS_QUERY.sql()), "{sql}: {alone:?}");
            assert!(whole_asks(TRIGGERS_QUERY.sql()), "{sql}");
            assert_eq!(alone_asks(TRIGGERS_QUERY.sql()), writes, "{sql}: {alone:?}");
        }
    }
}

#[cfg(test)]
mod protocol {
    use super::*;
    use reylo_engine_core::api::call;
    use serde_json::Value;

    fn ask(request: &str) -> Value {
        serde_json::from_str(&call::<Postgres>(request)).unwrap()
    }

    #[test]
    fn the_artifact_names_its_database_and_refuses_another_s_statement() {
        let ping = ask(r#"{"op":"ping"}"#);
        assert_eq!((ping["status"].as_str(), ping["database"].as_str(), ping["fingerprint"].as_str()), (Some("ok"), Some("postgres"), Some(crate::FINGERPRINT)));
        // Lexing and the project file are core's, for any dialect.
        assert_eq!(ask(r#"{"op":"lex","sql":"select :a","dialect":"mysql"}"#)["lexed"]["params"], serde_json::json!(["a"]));
        assert_eq!(ask(r#"{"op":"config","text":"url: postgres://localhost/app"}"#)["status"], "config");
        let refused = ask(r#"{"op":"analyze","sql":"select 1","dialect":"mysql","answers":{"describe:select 1":{"describe":{"params":[],"columns":[]}}}}"#);
        assert_eq!((refused["status"].as_str(), refused["message"].as_str()), (Some("error"), Some("this engine reads postgres statements, not mysql ones")));
    }
}
