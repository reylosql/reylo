//! Both drivers at once: a query's `.run()` picks its driver by what it is given, a sqlx executor or
//! a tokio-postgres client or transaction.

/// The query `Self` run on `D`, which each query's module implements once per driver. `Via` tells the
/// two impls apart, which Rust would otherwise take to overlap, since sqlx could implement its
/// `Executor` for the other driver's client: the one that holds for `D` is picked, so no caller names
/// it.
#[diagnostic::on_unimplemented(
    message = "this query doesn't run on `{D}`",
    note = "pass a sqlx pool, connection or transaction (`&pool`, `&mut *tx`), or a `&tokio_postgres::Client` or `&tokio_postgres::Transaction` (`&**client` for a deadpool-postgres client)",
    note = "a query that reads or binds a type Reylo has no tokio-postgres decoder for runs on sqlx alone"
)]
pub trait Run<D, Via> {
    /// What the statement's cardinality says it returns.
    type Output;
    /// The driver's error: `sqlx::Error`, or `reylo::Error`.
    type Error;
    fn run(self, db: D) -> impl std::future::Future<Output = Result<Self::Output, Self::Error>> + Send;
}

/// A query run on a sqlx executor.
pub struct OnSqlx<'c>(std::marker::PhantomData<&'c ()>);
/// A query run on a tokio-postgres client or transaction.
pub struct OnTokioPostgres;
