//! The engine's view of the database: answers the host already gave, and the needs it records
//! for the ones it has not. A lookup that misses records the need and answers `None`, and the
//! caller goes on with whatever else it can do this round, so one round collects every need
//! that does not depend on another's answer.
//!
//! The host is generic over what a `describe` need is answered with, which is the database's own:
//! Postgres's Parse/Describe, MySQL's prepare metadata, nothing for SQLite, which prepares inside
//! the engine. Each database crate names its host once (`pub type Host<'a> = …`).
//!
//! A native host that keeps answers across statements ([`crate::replay::AnswerCache`]) also hands
//! the engine what it holds ([`Holding`]): a lookup the answers miss takes the held answer at once,
//! so a round goes on past it rather than ending to be replayed with it.

use crate::api::{Answer, Answers, Asks, DbError, Describe, Need, Reading, Rows, Scope};
use serde_json::Value;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

pub struct Host<'a, D> {
    answers: &'a Answers<D>,
    held: Option<Holding<'a, D>>,
    needs: RefCell<Vec<Need>>,
    /// How many lookups took an answer `held` gave for the first time, a `query_each` counting
    /// once, since it asks all of its parameters before any is read: what bounds the rounds the
    /// same answers would take with nothing held ([`crate::replay`]).
    taken: Cell<usize>,
    /// How many may, and none past the first need `held` doesn't hold: the round then ends to ask
    /// the database whatever else it takes, and what it reads after that it reads again in the
    /// next. A lookup past them takes only what the round took already.
    room: Cell<usize>,
    /// What the request asks of its statement ([`Asks`]).
    asks: Asks,
    /// What this round has worked out since it asked for something ([`Host::settled`]).
    round: RefCell<HashMap<(&'static str, String), Vec<Worked>>>,
}

/// What a round works out of one text, by what it turns on beside it: none where it waits on an answer.
type Worked = (Box<dyn Any>, Option<Arc<dyn Any + Send + Sync>>);

/// What a host holds beyond the answers it gave, read where a lookup would record its need, with
/// whether the round may take one more: the answer, and whether this round takes it for the first
/// time. One the round took already it gives again, room or not.
pub(crate) type Holding<'a, D> = &'a (dyn Fn(&Need, bool) -> Option<(Answer<D>, bool)> + Sync + 'a);

/// `None` is "not answered yet"; the need is recorded.
pub type Lazy<T> = Option<T>;

impl<'a, D: Describe> Host<'a, D> {
    pub fn new(answers: &'a Answers<D>) -> Host<'a, D> {
        Host::holding(answers, None, Asks::Analysis)
    }

    /// A host that also reads what `held` holds, for as many lookups as its room, for a request
    /// that asks what `asks` asks.
    pub(crate) fn holding(answers: &'a Answers<D>, held: Option<(Holding<'a, D>, usize)>, asks: Asks) -> Host<'a, D> {
        Host { answers, held: held.map(|(held, _)| held), needs: RefCell::new(Vec::new()), taken: Cell::new(0), room: Cell::new(held.map_or(0, |(_, room)| room)), asks, round: RefCell::default() }
    }

    /// What the request asks of its statement: its whole analysis, or the columns of its result
    /// alone, which a read that only the rest of the analysis turns on is left out of ([`Asks`]).
    pub fn asks(&self) -> Asks {
        self.asks
    }

    /// The answers the host gave.
    pub fn answers(&self) -> &'a Answers<D> {
        self.answers
    }

    /// Run `f` over these answers on the engine's stack ([`crate::stack`]), for the same request,
    /// with what it held, how many lookups took what it held and the needs it records carried back
    /// here.
    pub fn on_engine_stack<T: Send>(&self, f: impl FnOnce(&Host<'_, D>) -> T + Send) -> T {
        let (answers, held, taken, room, asks) = (self.answers, self.held, self.taken.get(), self.room.get(), self.asks);
        let (value, needs, taken, room) = crate::stack::run(move || {
            let host = Host { answers, held, needs: RefCell::new(Vec::new()), taken: Cell::new(taken), room: Cell::new(room), asks, round: RefCell::default() };
            let value = f(&host);
            (value, host.needs.into_inner(), host.taken.get(), host.room.get())
        });
        for need in needs {
            self.record(need);
        }
        self.taken.set(taken);
        self.room.set(room);
        value
    }

    pub fn needs(&self) -> Vec<Need> {
        self.needs.borrow().clone()
    }

    pub fn pending(&self) -> bool {
        !self.needs.borrow().is_empty()
    }

    /// What `settle` works out once everything it asks is answered, made once in a statement's replay:
    /// its answers stay as they are from round to round, so what they settled in one round they
    /// settle in the next ([`crate::kept`]). `settling` is its name, and `text` and `beside` are all
    /// it turns on beside the answers and the request. Nothing is kept past a round that has asked
    /// for anything yet, since what a lookup left unanswered may have been read as unknown; within
    /// it, a lookup is answered or not as it was before, and so is what it settled.
    pub fn settled<K: PartialEq + Clone + Send + 'static, T: Send + Sync + 'static>(&self, settling: &'static str, text: &str, beside: &K, settle: impl FnOnce() -> Lazy<T>) -> Lazy<Arc<T>> {
        if let Some(settled) = crate::kept::settled(settling, text, beside) {
            return Some(settled);
        }
        let place = (settling, text.to_string());
        if let Some((_, worked)) = self.round.borrow().get(&place).and_then(|all| all.iter().find(|(of, _)| of.downcast_ref::<K>() == Some(beside))) {
            return worked.clone()?.downcast().ok();
        }
        let settled = settle().map(Arc::new);
        match &settled {
            Some(settled) if !self.pending() => crate::kept::settle(settling, text, beside, settled),
            _ => {
                let worked = settled.clone().map(|settled| settled as Arc<dyn Any + Send + Sync>);
                self.round.borrow_mut().entry(place).or_default().push((Box::new(beside.clone()), worked));
            }
        }
        settled
    }

    /// How many lookups took a held answer first, a `query_each` counting once.
    pub(crate) fn taken(&self) -> usize {
        self.taken.get()
    }

    fn record(&self, need: Need) {
        let mut needs = self.needs.borrow_mut();
        if !needs.contains(&need) {
            needs.push(need);
        }
    }

    /// The answer to the need `id` names, which `need` makes: the host's, else the one it holds,
    /// else none, the need recorded; and whether the held answer is taken for the first time.
    fn answer(&self, id: String, need: impl FnOnce(String) -> Need) -> (Option<Answer<D>>, bool) {
        if let Some(answer) = self.answers.get(&id) {
            return (Some(answer.clone()), false);
        }
        let need = need(id);
        let more = self.taken.get() < self.room.get();
        match self.held.and_then(|held| held(&need, more)) {
            Some((answer, first)) => return (Some(answer), first),
            None if more => self.room.set(self.taken.get()),
            None => {}
        }
        self.record(need);
        (None, false)
    }

    fn took(&self, first: bool) {
        self.taken.set(self.taken.get() + usize::from(first));
    }

    /// The database's describe of `sql`: its own payload, or the error the database answered with.
    pub fn describe(&self, sql: &str) -> Lazy<Result<D, DbError>> {
        let (answer, first) = self.answer(format!("describe:{sql}"), |id| Need::Describe { id, sql: sql.to_string() });
        self.took(first);
        Some(match answer? {
            Answer::Describe { describe } => Ok(describe),
            Answer::Error { error } => Err(error),
            Answer::Rows { .. } => Err(DbError { message: "the host answered a describe with something else".into(), code: None, position: None }),
        })
    }

    /// A catalog query's rows, as the answer holds them: shared, not copied, for a caller that only
    /// reads them, as one that reads a whole session answer in every round does ([`Rows`]).
    pub fn rows(&self, sql: &str, params: Vec<Value>, scope: Scope) -> Lazy<Result<Rows, DbError>> {
        let (rows, first) = self.ask(sql, params, scope);
        self.took(first);
        rows
    }

    /// [`Host::rows`], copied: what the caller keeps or changes is its own.
    pub fn query(&self, sql: &str, params: Vec<Value>, scope: Scope) -> Lazy<Result<Vec<Vec<Value>>, DbError>> {
        self.rows(sql, params, scope).map(|rows| rows.map(|rows| rows.to_vec()))
    }

    /// A catalog query's [`Reading`], made once for every round and statement that shares its rows
    /// where it is the one reading they keep, else each time, as for the database's refusal of the
    /// query: for a reading of a session answer that every round would otherwise make again.
    pub fn read<T: Reading>(&self, sql: &str, params: Vec<Value>, scope: Scope) -> Lazy<Arc<T>> {
        self.rows(sql, params, scope).map(reading)
    }

    /// [`Host::read`] of a query asked once per set of parameters, in the order given, counting once
    /// as [`Host::query_each`] does. `None` until each is answered.
    pub fn read_each<T: Reading>(&self, sql: &str, each: impl IntoIterator<Item = Vec<Value>>, scope: Scope) -> Lazy<Vec<Arc<T>>> {
        let asked: Vec<_> = each.into_iter().map(|params| self.ask(sql, params, scope)).collect();
        self.took(asked.iter().any(|(_, first)| *first));
        asked.into_iter().map(|(rows, _)| rows.map(reading)).collect()
    }

    /// [`Host::rows`], leaving it to the caller to count a held answer taken first.
    fn ask(&self, sql: &str, params: Vec<Value>, scope: Scope) -> (Lazy<Result<Rows, DbError>>, bool) {
        let id = format!("query:{sql}|{}", serde_json::to_string(&params).unwrap_or_default());
        let (answer, first) = self.answer(id, |id| Need::Query { id, sql: sql.to_string(), params, scope });
        let rows = answer.map(|answer| match answer {
            Answer::Rows { rows } => Ok(rows),
            Answer::Error { error } => Err(error),
            Answer::Describe { .. } => Err(DbError { message: "the host answered a query with a describe".into(), code: None, position: None }),
        });
        (rows, first)
    }

    /// A catalog query asked once per set of parameters, its rows together: the host keeps the
    /// answers by what each asks, so what a later statement asks again of the same relation costs
    /// no round trip, where a list of a statement's own relations would be a new question each time.
    /// `None` until each is answered; the first error otherwise.
    pub fn query_each(&self, sql: &str, each: impl IntoIterator<Item = Vec<Value>>, scope: Scope) -> Lazy<Result<Vec<Vec<Value>>, DbError>> {
        let mut asked = Vec::new();
        let (mut rows, mut error, mut pending, mut first) = (Vec::new(), None, false, false);
        for params in each {
            if asked.contains(&params) {
                continue;
            }
            asked.push(params.clone());
            let (answer, taken) = self.ask(sql, params, scope);
            first |= taken;
            match answer {
                Some(Ok(found)) => rows.extend(found.iter().cloned()),
                Some(Err(e)) => error = error.or(Some(e)),
                None => pending = true,
            }
        }
        self.took(first);
        if pending {
            return None;
        }
        Some(error.map_or(Ok(rows), Err))
    }
}

/// The reading of an answer: the one its rows keep, else, of the database's refusal, one made each time.
fn reading<T: Reading>(answer: Result<Rows, DbError>) -> Arc<T> {
    match answer {
        Ok(rows) => rows.reading(),
        Err(error) => Arc::new(T::read(Err(&error))),
    }
}

/// A number the driver may have decoded as a JSON number or, for `int8`, as a string.
pub fn as_u32(v: &Value) -> Option<u32> {
    match v {
        Value::Number(n) => n.as_u64().map(|n| n as u32),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

pub fn as_str(v: &Value) -> Option<&str> {
    v.as_str()
}

pub fn as_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.as_str() {
            "t" | "true" => Some(true),
            "f" | "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

pub fn as_strings(v: &Value) -> Option<Vec<String>> {
    match v {
        Value::Array(items) => items.iter().map(|i| i.as_str().map(String::from)).collect(),
        Value::Null => None,
        _ => None,
    }
}
