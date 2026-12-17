//! The Postgres side of the request protocol ([`reylo_engine_core::api`]): what a describe is
//! answered with, and [`Postgres`], whose round settles what a server-side extension
//! offers before the statement asks for anything ([`crate::extension`]).

use crate::extension::{self, Server};
use crate::host::Host;
use reylo_engine_core::database::{with_facts, Database};
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::errors::Errors;
use reylo_engine_core::host::Lazy;
use serde::Deserialize;

pub use reylo_engine_core::api::{Analysis, Asks, Column, DbError, Diagnostic, Need, Param, Response, Scope};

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

    /// Never probes for a server-side extension: the extension itself calls this, and an engine in the server
    /// that asked the server's engine would not end.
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

    /// One round of the replay, through the server's extension where there is one: the
    /// whole analysis from a server with this engine inside, a round's needs in one query from a
    /// server with another build, and the needs as they are otherwise.
    fn round(sql: &str, host: &Host) -> Response {
        round_of(sql, host)
    }

    fn unbundle(answers: &mut Answers) {
        extension::unbundle(answers)
    }
}

fn round_of(sql: &str, host: &Host) -> Response {
    // What the server offers is settled before the statement asks for anything: were the
    // statement's own needs asked in the same round, a statement that settles in one round would
    // be done before the answer came, and the extension would never be used.
    let Some(server) = extension::server(host) else { return Response::Need { needs: host.needs() } };
    // Where a round's needs travel as one bundle, which a host keeps by the needs it holds, a lookup
    // takes nothing the host holds beside its answers: what a round took would change which needs the
    // bundle holds, and the host would not find the bundle it keeps.
    let bundles = matches!(server, Server::Same | Server::Other { answers: true });
    let own;
    let host = if bundles {
        own = host.answers_alone();
        &own
    } else {
        host
    };
    // A structured parameter, a typed JSON one and a cast to `nullable(…)` are expanded before
    // the analysis, and the server's answer carries neither the expansion nor the lists the
    // run time writes again, so such a statement is analyzed here, with the server answering
    // its needs.
    if server == Server::Same && !reylo_engine_core::structured::present(sql, Dialect::Postgres) {
        match extension::analyze(sql, host) {
            Some(Some(analysis)) => return with_facts::<Postgres>(analysis, host),
            Some(None) => {}
            None => return Response::Need { needs: host.needs() },
        }
    }
    match Postgres::analyze(sql, host) {
        Some(analysis) => with_facts::<Postgres>(analysis, host),
        None => {
            let needs = host.needs();
            let bundled = bundles && !extension::bundle_failed(&needs, host.answers());
            Response::Need { needs: if bundled { extension::bundle(needs) } else { needs } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension::{ANALYZE_QUERY, ANSWER_QUERY, PROBE_QUERY, VERSION_QUERY};
    use reylo_engine_core::replay::{run, AnswerCache, Answerer};
    use serde_json::{json, Value};

    fn need_ids(response: &Response) -> Vec<String> {
        match response {
            Response::Need { needs } => needs.iter().map(|n| match n {
                Need::Describe { id, .. } | Need::Query { id, .. } => id.clone(),
            }).collect(),
            _ => panic!("a round of needs"),
        }
    }

    #[test]
    fn the_server_is_settled_before_the_statement_asks_for_anything() {
        let sql = "select 1";
        let analyze = |answers: &Answers| Postgres::round(sql, &Host::new(answers));
        let mut answers = Answers::new();
        // The first round of a session is the probe alone.
        assert_eq!(need_ids(&analyze(&answers)), vec![format!("query:{PROBE_QUERY}|[]")]);
        // Without the extension, the statement's own needs follow, unbundled.
        answers.insert(format!("query:{PROBE_QUERY}|[]"), Answer::Rows { rows: vec![].into() });
        let ids = need_ids(&analyze(&answers));
        assert!(ids.iter().any(|id| id == &format!("describe:{sql}")), "{ids:?}");
        assert!(ids.iter().all(|id| !id.contains("reylo.")), "{ids:?}");
        // With the same build inside the server, the statement is one query.
        answers.insert(format!("query:{PROBE_QUERY}|[]"), Answer::Rows { rows: vec![vec![json!("0.1.0")]].into() });
        assert_eq!(need_ids(&analyze(&answers)), vec![format!("query:{VERSION_QUERY}|[]")]);
        answers.insert(format!("query:{VERSION_QUERY}|[]"), Answer::Rows { rows: vec![vec![json!({ "fingerprint": crate::FINGERPRINT })]].into() });
        let ids = need_ids(&analyze(&answers));
        assert_eq!(ids.len(), 1);
        assert!(ids[0].starts_with(&format!("query:{ANALYZE_QUERY}|")), "{ids:?}");
    }

    #[test]
    fn a_statement_the_engine_rewrites_is_analyzed_here_and_never_by_the_server() {
        let mut answers = Answers::new();
        answers.insert(format!("query:{PROBE_QUERY}|[]"), Answer::Rows { rows: vec![vec![json!("0.1.0")]].into() });
        answers.insert(format!("query:{VERSION_QUERY}|[]"), Answer::Rows { rows: vec![vec![json!({ "fingerprint": crate::FINGERPRINT })]].into() });
        let asks_the_server = |sql: &str| need_ids(&Postgres::round(sql, &Host::new(&answers))).iter().any(|id| id.starts_with(&format!("query:{ANALYZE_QUERY}|")));
        // The server's answer carries the statement as the lexer writes it, so a cast the engine
        // writes otherwise is expanded here.
        assert!(!asks_the_server("select * from :ids::rows(id int8)"));
        assert!(!asks_the_server("select :doc::jsonb('{\"type\": \"object\"}') as doc"));
        assert!(!asks_the_server("select :n::nullable(int) as n"));
        assert!(!asks_the_server("select :n :: Nullable (int) as n"));
        // An ordinary cast, `json` and `jsonb` included, is the server's to analyze whole.
        assert!(asks_the_server("select :n::int as n"));
        assert!(asks_the_server("select :doc::jsonb as doc"));
    }

    /// A server with the extension, whose `reylo.version()` answers `version`: it answers every
    /// describe with one integer column, every catalog query with no rows, and a bundle where
    /// `bundles`, refusing it and `reylo.analyze` otherwise, and counts what it is asked and refuses.
    struct Extended {
        version: Value,
        bundles: bool,
        asked: usize,
        refused: usize,
    }

    impl Answerer<RawDescribe> for Extended {
        type Error = String;
        fn describe(&mut self, _sql: &str) -> Result<Result<RawDescribe, DbError>, String> {
            self.asked += 1;
            Ok(Ok(RawDescribe { params: vec![], columns: vec![RawColumn { name: "n".into(), oid: 23, table: 0, attnum: 0, typmod: -1 }] }))
        }
        fn query(&mut self, sql: &str, params: &[Value]) -> Result<Result<Vec<Vec<Value>>, DbError>, String> {
            self.asked += 1;
            Ok(match sql {
                PROBE_QUERY => Ok(vec![vec![json!("0.1.0")]]),
                VERSION_QUERY => Ok(vec![vec![self.version.clone()]]),
                ANSWER_QUERY if self.bundles => {
                    let needs: Vec<Value> = serde_json::from_str(params[0].as_str().unwrap()).unwrap();
                    let answered = needs.iter().map(|need| {
                        let answer = match need["kind"].as_str() {
                            Some("describe") => json!({ "describe": { "params": [], "columns": [{ "name": "n", "oid": 23 }] } }),
                            _ => json!({ "rows": [] }),
                        };
                        (need["id"].as_str().unwrap().to_string(), answer)
                    });
                    Ok(vec![vec![Value::Object(answered.collect())]])
                }
                ANSWER_QUERY | ANALYZE_QUERY => {
                    self.refused += 1;
                    Err(DbError { message: "function reylo.answer(jsonb) does not exist".into(), code: Some("42883".into()), position: None })
                }
                _ => Ok(Vec::new()),
            })
        }
    }

    #[test]
    fn a_statement_reads_the_same_through_the_extension_whatever_the_host_keeps() {
        // A set operation's arms are asked for once a round has read which of the session's
        // built-ins a statement may trust, an answer a host keeps on its own: taken inside the
        // round, it would change which needs the round's bundle holds.
        let sql = "select 1 as n union all select 2";
        let read = |analysis: Analysis| serde_json::to_value(analysis).unwrap();
        let builds = [(json!({ "fingerprint": "another" }), true), (json!({ "fingerprint": "another" }), false), (json!({ "fingerprint": crate::FINGERPRINT }), false), (json!({}), false)];
        for (version, bundles) in builds {
            let server = || Extended { version: version.clone(), bundles, asked: 0, refused: 0 };
            let alone = read(run::<Postgres, _>(sql, &mut server(), &mut AnswerCache::new(std::time::Duration::ZERO, std::time::Duration::ZERO)).unwrap());
            let (mut kept, mut cache) = (server(), AnswerCache::until_cleared());
            assert_eq!(read(run::<Postgres, _>(sql, &mut kept, &mut cache).unwrap()), alone, "{version} {bundles}");
            // Again with every answer kept: only what the server refused, which no host keeps, is
            // asked again, a failed bundle among it, which the needs it held follow on their own.
            let (asked, refused) = (kept.asked, kept.refused);
            assert_eq!(read(run::<Postgres, _>(sql, &mut kept, &mut cache).unwrap()), alone, "{version} {bundles}");
            assert_eq!(kept.asked - asked, refused, "{version} {bundles}");
        }
    }

    /// A server that answers every describe with one integer column of `users` and every catalog
    /// query with no rows, with the extension of `version` where it has one (bundling a round's needs
    /// where `bundles`, and analyzing a statement whole where it holds this build), and writes down
    /// the text of every catalog query it is asked, a bundle's own included.
    struct Recording {
        version: Option<Value>,
        bundles: bool,
        asked: std::sync::Mutex<Vec<String>>,
    }

    impl reylo_engine_core::replay::ConcurrentAnswerer<RawDescribe> for Recording {
        type Error = String;
        fn describe(&self, _sql: &str) -> impl std::future::Future<Output = Result<Result<RawDescribe, DbError>, String>> + Send {
            async { Ok(Ok(RawDescribe { params: vec![], columns: vec![RawColumn { name: "id".into(), oid: 23, table: 16384, attnum: 1, typmod: -1 }] })) }
        }
        fn query(&self, sql: &str, params: &[Value]) -> impl std::future::Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, String>> + Send {
            let mut asked = self.asked.lock().unwrap();
            asked.push(sql.to_string());
            let answered = match (sql, &self.version) {
                (PROBE_QUERY, Some(_)) => vec![vec![json!("0.1.0")]],
                (VERSION_QUERY, Some(version)) => vec![vec![version.clone()]],
                (ANALYZE_QUERY, Some(_)) => vec![vec![json!({ "params": [], "columns": [Column::new("id", reylo_engine_core::types::Type::integer(32), false)], "cardinality": "many" })]],
                (ANSWER_QUERY, Some(_)) if self.bundles => {
                    let needs: Vec<Value> = serde_json::from_str(params[0].as_str().unwrap()).unwrap();
                    asked.extend(needs.iter().filter(|need| need["kind"] == "query").filter_map(|need| need["sql"].as_str().map(String::from)));
                    let answered = needs.iter().map(|need| {
                        let answer = match need["kind"].as_str() {
                            Some("describe") => json!({ "describe": { "params": [], "columns": [{ "name": "id", "oid": 23, "table": 16384, "attnum": 1 }] } }),
                            _ => json!({ "rows": [] }),
                        };
                        (need["id"].as_str().unwrap().to_string(), answer)
                    });
                    vec![vec![Value::Object(answered.collect())]]
                }
                _ => Vec::new(),
            };
            async move { Ok(Ok(answered)) }
        }
    }

    #[test]
    fn a_request_for_the_columns_alone_reads_no_key_and_no_effect_through_the_extension_or_not() {
        use crate::cardinality::{COLUMNS_QUERY, TRIGGERS_QUERY, UNIQUE_KEYS_QUERY};
        use crate::capabilities::TABLES_QUERY;
        use reylo_engine_core::replay::{columns_concurrent, run_concurrent};
        fn read(value: impl serde::Serialize) -> Value {
            serde_json::to_value(value).unwrap()
        }
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let same = json!({ "fingerprint": crate::FINGERPRINT });
        for (version, bundles) in [(None, false), (Some(json!({ "fingerprint": "another" })), true), (Some(same.clone()), false)] {
            let server = || Recording { version: version.clone(), bundles, asked: Default::default() };
            for (sql, writes) in [("select * from users", false), ("update users set id = id returning id", true)] {
                let context = format!("{version:?} {bundles} {sql}");
                let (whole, alone) = (server(), server());
                let analysis = runtime.block_on(run_concurrent::<Postgres, _>(sql, &whole, &mut AnswerCache::until_cleared())).unwrap();
                let columns = runtime.block_on(columns_concurrent::<Postgres, _>(sql, &alone, &mut AnswerCache::until_cleared())).unwrap();
                assert_eq!((read(&columns.columns), read(&columns.diagnostics)), (read(&analysis.columns), read(&analysis.diagnostics)), "{context}");
                let (whole, alone) = (whole.asked.into_inner().unwrap(), alone.asked.into_inner().unwrap());
                let (whole_asks, alone_asks) = (|text: &str| whole.iter().any(|sql| sql == text), |text: &str| alone.iter().any(|sql| sql == text));
                // What the capabilities read, only for the whole analysis.
                assert!(whole_asks(TABLES_QUERY) && !alone_asks(TABLES_QUERY), "{context}: {whole:?} {alone:?}");
                // A server with this build inside analyzes the statement whole, its columns read
                // from that.
                if version.as_ref() == Some(&same) {
                    assert!(alone_asks(ANALYZE_QUERY), "{context}: {alone:?}");
                    continue;
                }
                // The relation's columns, which type the result, are read either way; its keys only
                // for the whole analysis, and its triggers and rules too where the statement writes,
                // since they say what its rows hold.
                assert!(whole_asks(COLUMNS_QUERY.sql()) && alone_asks(COLUMNS_QUERY.sql()), "{context}");
                assert!(whole_asks(UNIQUE_KEYS_QUERY.sql()) && !alone_asks(UNIQUE_KEYS_QUERY.sql()), "{context}: {alone:?}");
                assert!(whole_asks(TRIGGERS_QUERY.sql()), "{context}");
                assert_eq!(alone_asks(TRIGGERS_QUERY.sql()), writes, "{context}: {alone:?}");
            }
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
