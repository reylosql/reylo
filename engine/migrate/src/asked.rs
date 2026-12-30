//! A session whose statements another future answers. A run holds its session, where an app's own client is
//! borrowed for the run alone: so each statement comes through a channel to the code that has the client, which the
//! same task polls beside the run.

use crate::db::{Answer, Db, Row, Session};
use crate::{Dialect, Error};
use tokio::sync::{mpsc, oneshot};

/// A statement of a run's.
pub struct Ask {
    pub sql: String,
    /// The values of its parameters as text, where it has any.
    pub params: Option<Vec<String>>,
    answer: oneshot::Sender<Result<Vec<Row>, Error>>,
}

impl Ask {
    pub fn answer(self, answer: Result<Vec<Row>, Error>) {
        // A run that no longer waits was dropped.
        let _ = self.answer.send(answer);
    }
}

/// The statements a run asks, which end once its session is dropped.
pub struct Asked(mpsc::Receiver<Ask>);

impl Asked {
    pub async fn next(&mut self) -> Option<Ask> {
        self.0.recv().await
    }
}

/// A session of `dialect`, and the statements it asks.
pub fn session(dialect: Dialect) -> (Db, Asked) {
    let (asks, asked) = mpsc::channel(1);
    (Db::Host(Box::new(Asks { dialect, asks })), Asked(asked))
}

struct Asks {
    dialect: Dialect,
    asks: mpsc::Sender<Ask>,
}

impl Asks {
    fn ask(&self, sql: &str, params: Option<&[&str]>) -> Answer<'_, Vec<Row>> {
        let (answer, answered) = oneshot::channel();
        let ask = Ask { sql: sql.into(), params: params.map(|params| params.iter().map(|param| param.to_string()).collect()), answer };
        Box::pin(async move {
            let _ = self.asks.send(ask).await;
            answered.await.unwrap_or_else(|_| Err(Error { message: "the run's connection is gone".into(), code: None, fields: None }))
        })
    }
}

impl Session for Asks {
    fn dialect(&self) -> Dialect {
        self.dialect
    }
    fn rows<'a>(&'a mut self, sql: &'a str) -> Answer<'a, Vec<Row>> {
        self.ask(sql, None)
    }
    fn exec<'a>(&'a mut self, sql: &'a str) -> Answer<'a, ()> {
        Box::pin(async move { self.ask(sql, None).await.map(drop) })
    }
    fn exec_with<'a>(&'a mut self, sql: &'a str, params: &'a [&'a str]) -> Answer<'a, ()> {
        Box::pin(async move { self.ask(sql, Some(params)).await.map(drop) })
    }
}
