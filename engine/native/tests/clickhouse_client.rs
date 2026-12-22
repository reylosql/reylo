//! The ClickHouse client as another crate calls it: its public methods answer with the types a
//! release published, each assigned here with no `?` or conversion that a change of one would pass.
#![cfg(feature = "clickhouse")]

use reylo_engine::clients::clickhouse::{Outcome, Server};

#[test]
fn a_query_that_gets_no_answer_is_an_error_of_text() {
    let of: fn(&str) -> Result<Server, String> = Server::of;
    let ask: fn(&Server, &str) -> Result<Outcome, String> = Server::ask;
    let ask_typed: fn(&Server, &str, &[(String, String)]) -> Result<Outcome, String> = Server::ask_typed;
    // A port nothing listens on any more.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", taken.local_addr().unwrap());
    drop(taken);
    let server = of(&url).unwrap();
    for answered in [ask(&server, "SELECT 1"), ask_typed(&server, "SELECT 1", &[])] {
        let Err(message) = answered else { panic!("nothing listens at {url}") };
        assert!(!message.is_empty());
    }
}
