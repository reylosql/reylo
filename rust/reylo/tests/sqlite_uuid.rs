//! What a SQLite column declared `UUID` is read as from every kind of value SQLite stores there: its 16
//! bytes and its text are the UUID, and anything else is an error that says how to read it.
#![cfg(all(feature = "uuid", feature = "sqlite"))]

use reylo::sqlx::{self, sqlite::SqliteConnection, types::Uuid, Connection};
use reylo::Exact;

#[tokio::test]
async fn bytes_and_text_are_read_and_anything_else_is_an_error() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    let id = "0123cdef-89ab-cdef-0123-456789abcdef";
    for (written, expected) in [
        ("x'0123cdef89abcdef0123456789abcdef'", Ok(id)),
        ("'0123cdef-89ab-cdef-0123-456789abcdef'", Ok(id)),
        ("'0123CDEF-89AB-CDEF-0123-456789ABCDEF'", Ok(id)),
        ("'0123cdef89abcdef0123456789abcdef'", Ok(id)),
        // SQLite keeps text of digits alone as a number, and has lost some of them.
        ("'12345678901234567890123456789012'", Err("holds a number here")),
        ("7", Err("holds a number here")),
        ("x'0123'", Err("holds 2 bytes, and a UUID is 16: read it as `cast(x as blob)`")),
        ("'job-1'", Err("holds \"job-1\", which is no UUID: read it as text")),
    ] {
        for sql in ["drop table if exists t".to_string(), "create table t (id uuid)".to_string(), format!("insert into t values ({written})")] {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&mut db).await.unwrap();
        }
        let got = sqlx::query_scalar::<_, Exact<Uuid>>("select id from t").fetch_one(&mut db).await.map(|id| id.0.to_string()).map_err(|e| e.to_string());
        match expected {
            Ok(id) => assert_eq!(got.as_deref(), Ok(id), "{written}"),
            Err(message) => assert!(got.clone().is_err_and(|e| e.contains(message)), "{written}: {got:?}"),
        }
    }
}
