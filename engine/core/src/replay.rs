//! The replay run to its end, for a host that links the engine natively: call a round, answer
//! every need it names, call again, until the engine answers with the analysis. [`run`] does it
//! for an [`Answerer`] that answers as it is called, and [`run_async`] for one whose answers are
//! futures, as a database client's are. Each round runs on the engine's stack, as [`crate::api::call`]
//! runs one.
//!
//! A host keeps the answers it has across statements in an [`AnswerCache`]: every need is named by
//! what it asks (`describe:<sql>`, `query:<sql>|<params>`), so a later statement that asks the same
//! is answered without a round trip, for as long as the answer's [`Scope`] says it stays true and
//! the cache's bounds keep it. A round reads the cache where a lookup would record its need, so a
//! statement whose answers are kept settles without a round for each answer it waits on ([`Replay`]).

use crate::api::{Analysis, Answer, Answers, Asks, Columns, DbError, Need, Response, Scope};
use crate::database::Database;
use crate::kept::Readings;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How many rounds a statement may take before the replay is given up as unsettled. A statement
/// settles in a handful: each round collects every need that does not wait on another's answer. An
/// array of rows nested in another waits a few rounds per level, so three levels take about twenty.
/// It equals the loader's limit, the bound of the replay loop in `src/engine-core.ts`, so a native
/// host never settles a statement the loader gives up on, whatever its cache holds ([`Replay`]).
pub const ROUNDS: usize = 32;

/// How far the bound on a statement's rounds may grow with what its rounds take from the cache
/// ([`Replay`]): three quarters of [`ROUNDS`], the rest left for the rounds after the last that took
/// anything. Of the shares measured, from a half to the whole, it ran the fewest analyses over the
/// oracle's statements and over wider ones built of dozens of binds, subqueries and WITH queries.
const TAKES: usize = ROUNDS * 3 / 4;

/// What answers the engine's needs as it is called: a database client that blocks.
pub trait Answerer<D> {
    /// Why the host could not answer at all, such as a lost connection; it ends the replay. A
    /// database's refusal of what it was asked is not one: that is the inner `Err`, an answer the
    /// engine reads (an unknown column in a describe becomes a diagnostic).
    type Error;

    /// The database's describe of `sql`: Postgres's Parse and Describe, MySQL's prepare; never
    /// asked of SQLite, which prepares inside the engine.
    fn describe(&mut self, sql: &str) -> Result<Result<D, DbError>, Self::Error>;

    /// A catalog query's rows, each an array of its values in column order.
    fn query(&mut self, sql: &str, params: &[Value]) -> Result<Result<Vec<Vec<Value>>, DbError>, Self::Error>;
}

/// [`Answerer`] for a client whose answers are futures.
pub trait AsyncAnswerer<D> {
    /// As [`Answerer::Error`].
    type Error;

    /// As [`Answerer::describe`].
    fn describe(&mut self, sql: &str) -> impl Future<Output = Result<Result<D, DbError>, Self::Error>> + Send;

    /// As [`Answerer::query`].
    fn query(&mut self, sql: &str, params: &[Value]) -> impl Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, Self::Error>> + Send;
}

/// [`AsyncAnswerer`] for a client that takes several requests at once, as a tokio-postgres client
/// pipelines the statements it is given together over its one connection. [`run_concurrent`] asks
/// each round's needs together, so a round waits about one round trip to the server rather than one
/// per need, which is most of an analysis's time on a server far from the host.
pub trait ConcurrentAnswerer<D> {
    /// As [`Answerer::Error`].
    type Error;

    /// As [`Answerer::describe`].
    fn describe(&self, sql: &str) -> impl Future<Output = Result<Result<D, DbError>, Self::Error>> + Send;

    /// As [`Answerer::query`].
    fn query(&self, sql: &str, params: &[Value]) -> impl Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, Self::Error>> + Send;

    /// Whether `error` ended the session, or leaves it to the host to give up on, so that nothing else asked on it need finish. A round stops at such an error at once; after any other it lets what it already asked finish, since a request dropped halfway can leave its state on a session the host goes on using.
    fn ends_session(&self, _error: &Self::Error) -> bool {
        true
    }
}

/// Why a replay ended without an analysis.
#[derive(Debug)]
pub enum ReplayError<E> {
    /// The host could not answer.
    Host(E),
    /// The engine failed, with its message.
    Engine(String),
    /// The engine was still asking after [`ROUNDS`] rounds.
    Unsettled,
}

impl<E: std::fmt::Display> std::fmt::Display for ReplayError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReplayError::Host(e) => write!(f, "{e}"),
            ReplayError::Engine(message) => write!(f, "{message}"),
            ReplayError::Unsettled => write!(f, "the engine was still asking after {ROUNDS} rounds"),
        }
    }
}

impl<E: std::fmt::Debug + std::fmt::Display> std::error::Error for ReplayError<E> {}

/// The answers a host keeps across statements. A session answer (`Scope::Session`: a server
/// setting, a type the database defines) stays for `session`, any other for `statement`, so a
/// migration shows up within seconds and a statement analyzed again a moment later costs no round
/// trip. A failure is never kept: the next statement asks again.
///
/// A host that serves an editor's type check is given new text at every edit, so what it keeps is
/// bounded, and what is asked for again is what it keeps longest. An answer that only the statement
/// that asked for it has asked for, as the describe of that statement's own text is, is kept among
/// the newest 4 MiB of those. One that a second statement asks for, as a table's columns are, is
/// about the schema, and is kept among the 32 MiB of those most recently asked for, with the
/// session's answers. Each answer is kept by the text it was asked with, held once however many
/// answers share it, as every relation a catalog query is asked of does, and by its parameters; it
/// counts for its parameters and a kibibyte, and each text for its length once among the answers of
/// a kind that share it. An answer whose rows alone are past its pool's bound is not kept.
pub struct AnswerCache<D> {
    /// The answers by the text they were asked with ([`split`]), then by their parameters.
    entries: HashMap<Arc<str>, HashMap<Arc<str>, Kept<D>>>,
    /// The answers only the statement that asked for them has asked for.
    own: Pool,
    /// The answers two statements have asked for, and the session's.
    schema: Pool,
    /// Moves on each time an answer is kept or asked for again, which orders each pool.
    clock: u64,
    session: Duration,
    statement: Duration,
}

struct Kept<D> {
    at: Instant,
    answer: Answer<D>,
    /// The statement that asked for it ([`statement`]), until another statement asks for it: in
    /// [`AnswerCache::own`] until then, and in [`AnswerCache::schema`] after.
    asker: Option<u64>,
    /// Its place in its pool, by when it was last asked for.
    place: u64,
}

/// Answers by when each was last asked for, oldest first, by their text and parameters, within a bound.
struct Pool {
    order: BTreeMap<u64, (Arc<str>, Arc<str>)>,
    /// How many of the pool's answers were asked with each text.
    texts: HashMap<Arc<str>, usize>,
    /// What the answers come to, and the most they may.
    held: usize,
    bound: usize,
}

/// The most a cache keeps of answers only their own statement has asked for, as [`Pool`] counts them.
const OWN: usize = 4 << 20;

/// The most a cache keeps of answers two statements have asked for, and the session's: the catalog
/// of a schema of thousands of tables.
const SCHEMA: usize = 32 << 20;

/// What an answer counts for beside its parameters, for the answer and its place in the cache, which
/// a describe of a few dozen columns comes to. A pool's bound is so also a count of answers: what
/// each holds is not counted, since a table's catalog facts would then crowd out one another before
/// a second statement asked for them.
const ANSWER: usize = 1 << 10;

/// What a query's rows hold, as each row's and each value's own size and its text, which decides
/// only whether an answer fits its pool at all ([`AnswerCache::put`]). A describe's payload is the
/// database's own, which the cache can't weigh.
fn weight<D>(answer: &Answer<D>) -> usize {
    let Answer::Rows { rows } = answer else { return 0 };
    let mut values: Vec<&Value> = rows.iter().flatten().collect();
    let mut weight = std::mem::size_of_val::<[Vec<Value>]>(rows);
    while let Some(value) = values.pop() {
        weight += std::mem::size_of::<Value>();
        match value {
            Value::String(text) => weight += text.len(),
            Value::Array(items) => values.extend(items),
            Value::Object(fields) => {
                weight += fields.keys().map(String::len).sum::<usize>();
                values.extend(fields.values());
            }
            _ => {}
        }
    }
    weight
}

/// The hash of a statement's text, which tells an answer another statement asks for from one the
/// same statement asks for again.
fn statement(sql: &str) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    sql.hash(&mut hasher);
    hasher.finish()
}

/// A need's id as the text it was asked with and its parameters: a describe's is all text, and a
/// query's text runs up to its parameters.
fn split(need: &Need) -> (&str, &str) {
    let id = id(need);
    match need {
        Need::Query { sql, .. } if id.strip_prefix("query:").is_some_and(|rest| rest.starts_with(sql.as_str())) => id.split_at("query:".len() + sql.len()),
        _ => (id, ""),
    }
}

impl Pool {
    fn new(bound: usize) -> Pool {
        Pool { order: BTreeMap::new(), texts: HashMap::new(), held: 0, bound }
    }

    fn clear(&mut self) {
        self.order.clear();
        self.texts.clear();
        self.held = 0;
    }

    /// Takes in the answer asked with `text` and `parameters` at `place`: its parameters and
    /// [`ANSWER`], and its text once among the pool's answers that share it.
    fn enter(&mut self, place: u64, text: Arc<str>, parameters: Arc<str>) {
        let count = self.texts.entry(text.clone()).or_default();
        *count += 1;
        self.held += parameters.len() + ANSWER + if *count == 1 { text.len() } else { 0 };
        self.order.insert(place, (text, parameters));
    }

    /// Lets go of the answer at `place`, and gives back its text and parameters.
    fn leave(&mut self, place: u64) -> (Arc<str>, Arc<str>) {
        let (text, parameters) = self.order.remove(&place).expect("an answer's place is in its pool");
        let count = self.texts.get_mut(&text).expect("an answer's text is counted");
        *count -= 1;
        self.held -= parameters.len() + ANSWER + if *count == 0 { text.len() } else { 0 };
        if *count == 0 {
            self.texts.remove(&text);
        }
        (text, parameters)
    }

    /// Moves the answer at `place` to `to`, the newest.
    fn renew(&mut self, place: u64, to: u64) {
        let key = self.order.remove(&place).expect("an answer's place is in its pool");
        self.order.insert(to, key);
    }

    /// The oldest answer's place, while the pool is past its bound.
    fn over(&self) -> Option<u64> {
        self.order.keys().next().copied().filter(|_| self.held > self.bound)
    }
}

impl<D> Default for AnswerCache<D> {
    fn default() -> Self {
        AnswerCache::new(Duration::from_secs(60), Duration::from_secs(5))
    }
}

impl<D> AnswerCache<D> {
    /// Answers kept as their scope says, a session answer for `session` and any other for
    /// `statement`, within the cache's bounds. With `Duration::MAX` for both, they are kept until
    /// [`AnswerCache::clear`] or the bounds drop them, for a host that clears them when the schema
    /// changes and serves statements for as long as it runs, as a database's program serves an
    /// editor's type check.
    pub fn new(session: Duration, statement: Duration) -> Self {
        AnswerCache { entries: HashMap::new(), own: Pool::new(OWN), schema: Pool::new(SCHEMA), clock: 0, session, statement }
    }

    /// Every answer kept until [`AnswerCache::clear`], with no bound, for a host that lives for one
    /// run, or that clears them before each statement: each catalog fact is then read once.
    pub fn until_cleared() -> Self {
        AnswerCache { own: Pool::new(usize::MAX), schema: Pool::new(usize::MAX), ..AnswerCache::new(Duration::MAX, Duration::MAX) }
    }

    /// Forgets every answer, as after a change to the schema.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.own.clear();
        self.schema.clear();
    }

    /// The answer kept for `need`, asked for by `statement`: one past its time is none, and the
    /// answer asked for again replaces it ([`AnswerCache::put`]); one its own statement asks for again
    /// is its newest; and one another statement asks for is the schema's, past whose bound the oldest
    /// are dropped once the round has taken what it found ([`AnswerCache::trim`]).
    fn get(&mut self, need: &Need, statement: u64) -> Option<&Answer<D>> {
        let ttl = match need {
            Need::Query { scope: Scope::Session, .. } => self.session,
            _ => self.statement,
        };
        let (text, parameters) = split(need);
        let kept = self.entries.get_mut(text)?.get_mut(parameters)?;
        if kept.at.elapsed() >= ttl {
            return None;
        }
        self.clock += 1;
        match kept.asker {
            Some(asker) if asker != statement => {
                let (text, parameters) = self.own.leave(kept.place);
                self.schema.enter(self.clock, text, parameters);
                kept.asker = None;
            }
            Some(_) => self.own.renew(kept.place, self.clock),
            None => self.schema.renew(kept.place, self.clock),
        }
        kept.place = self.clock;
        Some(&kept.answer)
    }

    /// Keeps `answer` for `need`, asked for by `askers`, each a statement ([`statement`]): a failure
    /// never, a session answer as the schema's, and any other as its statement's own unless two
    /// statements asked for it together. One that alone would be past its bound, rows and all, is not
    /// kept.
    fn put(&mut self, need: &Need, answer: &Answer<D>, askers: impl IntoIterator<Item = u64>)
    where
        D: Clone,
    {
        if matches!(answer, Answer::Error { .. }) {
            return;
        }
        let (text, parameters) = split(need);
        self.remove(text, parameters);
        let mut askers = askers.into_iter();
        let first = askers.next();
        let shared = matches!(need, Need::Query { scope: Scope::Session, .. }) || askers.any(|other| Some(other) != first);
        let asker = first.filter(|_| !shared);
        let pool = if asker.is_some() { &mut self.own } else { &mut self.schema };
        if text.len() + parameters.len() + ANSWER + weight(answer) > pool.bound {
            return;
        }
        let text: Arc<str> = self.entries.get_key_value(text).map_or_else(|| Arc::from(text), |(text, _)| text.clone());
        let parameters: Arc<str> = Arc::from(parameters);
        self.clock += 1;
        pool.enter(self.clock, text.clone(), parameters.clone());
        self.entries.entry(text).or_default().insert(parameters, Kept { at: Instant::now(), answer: answer.clone(), asker, place: self.clock });
        self.trim();
    }

    /// Drops the oldest answers of each pool past its bound: whenever an answer is kept, and once
    /// each round has taken the answers it found, which an answer another statement asks for moves
    /// to the schema's pool.
    fn trim(&mut self) {
        while let Some(place) = self.own.over() {
            let (text, parameters) = self.own.leave(place);
            self.take(&text, &parameters);
        }
        while let Some(place) = self.schema.over() {
            let (text, parameters) = self.schema.leave(place);
            self.take(&text, &parameters);
        }
    }

    /// Takes the answer out of `entries`, and its text with it once no answer shares it.
    fn take(&mut self, text: &str, parameters: &str) {
        let answers = self.entries.get_mut(text).expect("an answer in a pool is kept");
        answers.remove(parameters).expect("an answer in a pool is kept");
        if answers.is_empty() {
            self.entries.remove(text);
        }
    }

    fn remove(&mut self, text: &str, parameters: &str) {
        let Some(kept) = self.entries.get(text).and_then(|answers| answers.get(parameters)) else { return };
        match kept.asker {
            Some(_) => self.own.leave(kept.place),
            None => self.schema.leave(kept.place),
        };
        self.take(text, parameters);
    }
}

fn id(need: &Need) -> &str {
    match need {
        Need::Describe { id, .. } | Need::Query { id, .. } => id,
    }
}

/// Where a round left a statement's replay: what it still needs, which the caller answers
/// ([`Replay::give`]), or its end.
enum Round<E> {
    Needs(Vec<Need>),
    Ended(Result<Analysis, ReplayError<E>>),
}

/// One statement's replay over a cache. A lookup the statement's answers miss takes what the
/// cache holds for it ([`crate::host::Holding`]), so a round goes on past it rather than ending to
/// be replayed with it, and a statement whose answers are all kept settles in one round. What a
/// round takes from the cache joins the statement's answers, so the cache is read once for each
/// need, and a later round reads the same answer whatever the cache has dropped or kept since.
///
/// A statement settles here only where it would within [`ROUNDS`] with nothing taken inside a
/// round, as the loader replays it. That replay takes at most one round for each round here and each
/// lookup in it that took a cached answer first (a `query_each` counting once): from the answers of
/// the rounds before, each of its rounds reaches the first such lookup it lacks, as this round did,
/// and asks for all that lookup asks. While that bound is within ROUNDS the statement settles as it
/// would there, in as many rounds or fewer. Past it, the replay starts again with no answer and
/// takes nothing inside a round, so its rounds are that replay's, reading what it was given before
/// ahead of the cache, with nothing settled of what its rounds before had answers to. Where no round took anything, its rounds already were.
///
/// A round's lookups mostly don't wait on one another, so the bound runs well past the rounds it
/// stands for. A round so takes from the cache only while the bound stays within [`TAKES`], which
/// leaves room for the rounds after it ([`crate::host::Host`] stops it there, and at the first need
/// the cache doesn't hold), and the caller reads the cache for the rest of its needs at its end, as
/// for any round's.
struct Replay<'s, D> {
    sql: &'s str,
    /// What the statement's request asks of it ([`Asks`]).
    asks: Asks,
    /// The statement ([`statement`]) that asks the cache.
    asker: u64,
    answers: Answers<D>,
    /// The rounds run since the replay began, or since it started again.
    rounds: usize,
    /// The most rounds the replay with nothing taken inside a round would have taken for the
    /// answers so far.
    bound: usize,
    /// Once the replay has started again, the answers it was given before.
    given: Option<Answers<D>>,
    /// What its rounds have worked out ([`crate::kept`]).
    kept: Readings,
}

impl<'s, D: crate::api::Describe> Replay<'s, D> {
    fn new(sql: &'s str, asks: Asks) -> Self {
        Replay { sql, asks, asker: statement(sql), answers: Answers::new(), rounds: 0, bound: 0, given: None, kept: Readings::default() }
    }

    /// The next round, on the engine's stack ([`crate::api::round`]). What the rounds worked out goes
    /// with the last of them: a window's other statements may go on for long.
    fn round<Db: Database<Describe = D>, E>(&mut self, cache: &mut AnswerCache<D>) -> Round<E> {
        let round = self.next::<Db, E>(cache);
        if matches!(round, Round::Ended(_)) {
            self.kept = Readings::default();
        }
        round
    }

    fn next<Db: Database<Describe = D>, E>(&mut self, cache: &mut AnswerCache<D>) -> Round<E> {
        loop {
            if self.rounds == ROUNDS {
                return Round::Ended(Err(ReplayError::Unsettled));
            }
            self.rounds += 1;
            let room = if self.given.is_some() { 0 } else { TAKES.saturating_sub(self.bound + 1) };
            let (response, taken) = from_cache::<Db>(self.sql, self.asks, &mut self.answers, &mut self.kept, cache, self.asker, room);
            self.bound += 1 + taken;
            match response {
                Response::Analysis { analysis } if self.bound <= ROUNDS => return Round::Ended(Ok(analysis)),
                Response::Need { needs } if self.bound < ROUNDS || self.bound == self.rounds => {
                    let Some(given) = self.given.as_mut() else { return Round::Needs(needs) };
                    let mut asked = Vec::new();
                    for need in needs {
                        match given.remove(id(&need)) {
                            Some(answer) => {
                                self.answers.insert(id(&need).to_string(), answer);
                            }
                            None => asked.push(need),
                        }
                    }
                    if !asked.is_empty() {
                        return Round::Needs(asked);
                    }
                }
                Response::Analysis { .. } | Response::Need { .. } => {
                    self.given = Some(std::mem::take(&mut self.answers));
                    self.kept = std::mem::take(&mut self.kept).of_texts();
                    (self.rounds, self.bound) = (0, 0);
                }
                Response::Error { message } => return Round::Ended(Err(ReplayError::Engine(message))),
                other => return Round::Ended(Err(ReplayError::Engine(format!("the engine answered a request for an analysis with {other:?}")))),
            }
        }
    }

    /// The answer to one of the needs a round returned.
    fn give(&mut self, need: &Need, answer: Answer<D>) {
        self.answers.insert(id(need).to_string(), answer);
    }
}

/// One round of the request `asks` names over `answers`, where a lookup they miss takes what
/// `cache` holds for it, as `asker` asks it ([`AnswerCache::get`]), and takes it once, `room`
/// lookups at most taking one first (a `query_each` counting once): what the round took joins
/// `answers`. With how many lookups took a cached answer first ([`crate::host::Host`]). The cache
/// is left past its bounds where what the round took moved answers there, for the caller to trim
/// once every statement asking with this one has taken its answers, as it trims after a round's
/// needs.
fn from_cache<Db: Database>(sql: &str, asks: Asks, answers: &mut Answers<Db::Describe>, kept: &mut Readings, cache: &mut AnswerCache<Db::Describe>, asker: u64, room: usize) -> (Response, usize) {
    let mut found = Answers::new();
    let round = {
        let state = Mutex::new((&mut *cache, &mut found));
        let take = |need: &Need, more: bool| {
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            let (cache, found) = &mut *state;
            if let Some(answer) = found.get(id(need)) {
                return Some((answer.clone(), false));
            }
            if !more {
                return None;
            }
            let answer = cache.get(need, asker)?.clone();
            found.insert(id(need).to_string(), answer.clone());
            Some((answer, true))
        };
        crate::api::round::<Db>(sql, answers, Some((&take, room)), asks, kept)
    };
    answers.extend(found);
    round
}

fn answer<D, E>(answered: Result<Result<D, DbError>, E>) -> Result<Answer<D>, ReplayError<E>> {
    Ok(match answered.map_err(ReplayError::Host)? {
        Ok(describe) => Answer::Describe { describe },
        Err(error) => Answer::Error { error },
    })
}

fn rows<D, E>(answered: Result<Result<Vec<Vec<Value>>, DbError>, E>) -> Result<Answer<D>, ReplayError<E>> {
    Ok(match answered.map_err(ReplayError::Host)? {
        Ok(rows) => Answer::Rows { rows: rows.into() },
        Err(error) => Answer::Error { error },
    })
}

/// The analysis of `sql`, each need answered from `cache` or by `answerer`.
pub fn run<Db: Database, A: Answerer<Db::Describe>>(sql: &str, answerer: &mut A, cache: &mut AnswerCache<Db::Describe>) -> Result<Analysis, ReplayError<A::Error>> {
    let mut replay = Replay::new(sql, Asks::Analysis);
    loop {
        let needs = match replay.round::<Db, A::Error>(cache) {
            Round::Needs(needs) => needs,
            // What the last round took may have moved answers past the cache's bounds.
            Round::Ended(ended) => {
                cache.trim();
                return ended;
            }
        };
        // Every answer the cache has for the round is taken before any it asks for is kept, as the
        // replays that ask a round's needs together take them, so none pushes out another it needs.
        let known: Vec<_> = needs.iter().map(|need| cache.get(need, replay.asker).cloned()).collect();
        cache.trim();
        for (need, known) in needs.into_iter().zip(known) {
            let given = match known {
                Some(known) => known,
                None => {
                    let fresh = match &need {
                        Need::Describe { sql, .. } => answer(answerer.describe(sql))?,
                        Need::Query { sql, params, .. } => rows(answerer.query(sql, params))?,
                    };
                    cache.put(&need, &fresh, [replay.asker]);
                    fresh
                }
            };
            replay.give(&need, given);
        }
    }
}

/// [`run`] for an [`AsyncAnswerer`].
pub async fn run_async<Db: Database, A: AsyncAnswerer<Db::Describe>>(sql: &str, answerer: &mut A, cache: &mut AnswerCache<Db::Describe>) -> Result<Analysis, ReplayError<A::Error>> {
    replay_async::<Db, A>(sql, Asks::Analysis, answerer, cache).await
}

/// The columns of `sql`'s result alone ([`Asks::Columns`]), as [`run_async`] reads its analysis.
pub async fn columns_async<Db: Database, A: AsyncAnswerer<Db::Describe>>(sql: &str, answerer: &mut A, cache: &mut AnswerCache<Db::Describe>) -> Result<Columns, ReplayError<A::Error>> {
    replay_async::<Db, A>(sql, Asks::Columns, answerer, cache).await.map(Columns::from)
}

/// [`run_async`] for the request `asks` names.
async fn replay_async<Db: Database, A: AsyncAnswerer<Db::Describe>>(sql: &str, asks: Asks, answerer: &mut A, cache: &mut AnswerCache<Db::Describe>) -> Result<Analysis, ReplayError<A::Error>> {
    let mut replay = Replay::new(sql, asks);
    loop {
        let needs = match replay.round::<Db, A::Error>(cache) {
            Round::Needs(needs) => needs,
            // What the last round took may have moved answers past the cache's bounds.
            Round::Ended(ended) => {
                cache.trim();
                return ended;
            }
        };
        // Every answer the cache has for the round is taken before any it asks for is kept, as the
        // replays that ask a round's needs together take them, so none pushes out another it needs.
        let known: Vec<_> = needs.iter().map(|need| cache.get(need, replay.asker).cloned()).collect();
        cache.trim();
        for (need, known) in needs.into_iter().zip(known) {
            let given = match known {
                Some(known) => known,
                None => {
                    let fresh = match &need {
                        Need::Describe { sql, .. } => answer(answerer.describe(sql).await)?,
                        Need::Query { sql, params, .. } => rows(answerer.query(sql, params).await)?,
                    };
                    cache.put(&need, &fresh, [replay.asker]);
                    fresh
                }
            };
            replay.give(&need, given);
        }
    }
}

/// [`run_async`] for a [`ConcurrentAnswerer`]: the needs of a round that the cache does not answer
/// are asked together, and each is kept in the cache as it would be one at a time.
pub async fn run_concurrent<Db: Database, A: ConcurrentAnswerer<Db::Describe>>(sql: &str, answerer: &A, cache: &mut AnswerCache<Db::Describe>) -> Result<Analysis, ReplayError<A::Error>> {
    replay_concurrent::<Db, A>(sql, Asks::Analysis, answerer, cache).await
}

/// The columns of `sql`'s result alone ([`Asks::Columns`]), as [`run_concurrent`] reads its analysis.
pub async fn columns_concurrent<Db: Database, A: ConcurrentAnswerer<Db::Describe>>(sql: &str, answerer: &A, cache: &mut AnswerCache<Db::Describe>) -> Result<Columns, ReplayError<A::Error>> {
    replay_concurrent::<Db, A>(sql, Asks::Columns, answerer, cache).await.map(Columns::from)
}

/// [`run_concurrent`] for the request `asks` names.
async fn replay_concurrent<Db: Database, A: ConcurrentAnswerer<Db::Describe>>(sql: &str, asks: Asks, answerer: &A, cache: &mut AnswerCache<Db::Describe>) -> Result<Analysis, ReplayError<A::Error>> {
    let mut replay = Replay::new(sql, asks);
    loop {
        let needs = match replay.round::<Db, A::Error>(cache) {
            Round::Needs(needs) => needs,
            // What the last round took may have moved answers past the cache's bounds.
            Round::Ended(ended) => {
                cache.trim();
                return ended;
            }
        };
        let mut asked: Vec<Need> = Vec::new();
        for need in needs {
            match cache.get(&need, replay.asker).cloned() {
                Some(known) => replay.give(&need, known),
                None if asked.iter().all(|other| id(other) != id(&need)) => asked.push(need),
                None => {}
            }
        }
        cache.trim();
        let asking = asked.iter().map(|need| ask(answerer, need));
        let fresh = join_to_first_error(asking, |error| matches!(error, ReplayError::Host(host) if answerer.ends_session(host))).await;
        for (need, fresh) in asked.iter().zip(fresh) {
            let fresh = fresh?;
            cache.put(need, &fresh, [replay.asker]);
            replay.give(need, fresh);
        }
    }
}

async fn ask<D, A: ConcurrentAnswerer<D>>(answerer: &A, need: &Need) -> Result<Answer<D>, ReplayError<A::Error>> {
    match need {
        Need::Describe { sql, .. } => answer(answerer.describe(sql).await),
        Need::Query { sql, params, .. } => rows(answerer.query(sql, params).await),
    }
}

/// Statements a host analyzes together, a bounded window of them: the inputs of `reylo analyze` and
/// `reylo lint`, the `run`s a type check sends the engine's program at once, or the statements a
/// reader of the schema asks the columns of ([`columns_window`]). Each statement
/// keeps its own replay, including its round limit and any refusals. Only the outstanding requests
/// and successful cache are shared. A statement goes on through every round the cache answers in
/// full, so one whose answers are kept finishes without waiting on another's. A session-ending
/// error belongs to the statement that asked, never to the first open slot: the caller runs
/// unfinished statements individually. The same fallback keeps a shared failure from spending
/// another statement's round budget on retries.
#[doc(hidden)]
pub async fn run_window<Db: Database, A: ConcurrentAnswerer<Db::Describe>>(sql: &[&str], answerer: &A, cache: &mut AnswerCache<Db::Describe>) -> Vec<Option<Result<Analysis, ReplayError<A::Error>>>> {
    replay_window::<Db, A>(sql, Asks::Analysis, answerer, cache).await
}

/// The columns of each statement's result alone ([`Asks::Columns`]), as [`run_window`] reads their
/// analyses.
#[doc(hidden)]
pub async fn columns_window<Db: Database, A: ConcurrentAnswerer<Db::Describe>>(sql: &[&str], answerer: &A, cache: &mut AnswerCache<Db::Describe>) -> Vec<Option<Result<Columns, ReplayError<A::Error>>>> {
    replay_window::<Db, A>(sql, Asks::Columns, answerer, cache).await.into_iter().map(|slot| slot.map(|result| result.map(Columns::from))).collect()
}

/// [`run_window`] for the request `asks` names.
async fn replay_window<Db: Database, A: ConcurrentAnswerer<Db::Describe>>(sql: &[&str], asks: Asks, answerer: &A, cache: &mut AnswerCache<Db::Describe>) -> Vec<Option<Result<Analysis, ReplayError<A::Error>>>> {
    let mut replays: Vec<Replay<'_, Db::Describe>> = sql.iter().map(|text| Replay::new(text, asks)).collect();
    let mut results: Vec<_> = sql.iter().map(|_| None).collect();
    let stops = |error: &ReplayError<A::Error>| matches!(error, ReplayError::Host(host) if answerer.ends_session(host));
    loop {
        let mut pending = Vec::new();
        let mut owners = HashMap::<String, Vec<usize>>::new();
        for (at, replay) in replays.iter_mut().enumerate() {
            while results[at].is_none() {
                let needs = match replay.round::<Db, A::Error>(cache) {
                    Round::Needs(needs) => needs,
                    Round::Ended(ended) => {
                        results[at] = Some(ended);
                        break;
                    }
                };
                let mut waits = false;
                for need in needs {
                    if let Some(known) = cache.get(&need, replay.asker) {
                        replay.give(&need, known.clone());
                    } else {
                        let waiting = owners.entry(id(&need).to_string()).or_default();
                        if waiting.is_empty() {
                            pending.push(need);
                        }
                        waiting.push(at);
                        waits = true;
                    }
                }
                if waits {
                    break;
                }
            }
        }
        cache.trim();
        if results.iter().all(Option::is_some) {
            return results;
        }
        let fresh = together(pending.iter().map(|need| ask(answerer, need)), &stops).await;
        let mut interrupted = false;
        for (need, result) in pending.iter().zip(fresh) {
            let waiting = &owners[id(need)];
            match result {
                Some(Ok(given)) => {
                    // A refusal can be the answer a probe expects. Give it to everyone who
                    // asked this round, but never to a later request (AnswerCache::put).
                    cache.put(need, &given, waiting.iter().map(|&at| replays[at].asker));
                    for &at in waiting {
                        replays[at].give(need, given.clone());
                    }
                }
                Some(Err(error)) => {
                    // A cancellation is only the first requester's. A lock ends the session
                    // even if an earlier need of the same statement was cancelled.
                    let slot = &mut results[waiting[0]];
                    let ends = stops(&error);
                    if ends || slot.is_none() {
                        *slot = Some(Err(error));
                    }
                    interrupted |= ends || waiting.len() > 1;
                }
                None => interrupted = true,
            }
        }
        if interrupted {
            return results;
        }
    }
}

/// Poll together, leaving open requests in their own slots if an error ends the session.
async fn together<T, E, F: Future<Output = Result<T, E>>>(futures: impl IntoIterator<Item = F>, stops: impl Fn(&E) -> bool) -> Vec<Option<Result<T, E>>> {
    let mut futures: Vec<std::pin::Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<Result<T, E>>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        for (future, output) in futures.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                if let std::task::Poll::Ready(value) = future.as_mut().poll(cx) {
                    *output = Some(value);
                }
            }
        }
        let done = outputs.iter().all(Option::is_some);
        let stopped = outputs.iter().any(|output| matches!(output, Some(Err(error)) if stops(error)));
        if done || stopped {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
    outputs
}

/// The futures' outputs in their order, the futures polled together, up to and including the first error. An error `stops` says stops the rest returns at once, wherever it falls: a future before it that is still open may be queued behind the same wait on the session, so the outputs end with the first error before it where one has settled, else with it, after the outputs settled before the first open future. After any other error, the rest are polled to their end first.
async fn join_to_first_error<T, E, F: Future<Output = Result<T, E>>>(futures: impl IntoIterator<Item = F>, stops: impl Fn(&E) -> bool) -> Vec<Result<T, E>> {
    let mut outputs = together(futures, &stops).await;
    let stopping = outputs.iter().position(|output| matches!(output, Some(Err(error)) if stops(error)));
    let mut settled = Vec::with_capacity(outputs.len());
    for i in 0..outputs.len() {
        match outputs[i].take() {
            Some(Ok(value)) => settled.push(Ok(value)),
            Some(Err(error)) => {
                settled.push(Err(error));
                break;
            }
            // Open when a later future's error stopped the round: that error ends it here. Its
            // caller returns at the first error, before reading what it stands beside.
            None => {
                if let Some(Some(Err(error))) = stopping.and_then(|s| outputs.get_mut(s)).map(Option::take) {
                    settled.push(Err(error));
                }
                break;
            }
        }
    }
    settled
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Diagnostic;
    use crate::dialect::Dialect;
    use crate::host::{Host, Lazy};
    use crate::types::{Slot, Type};
    use serde_json::json;

    /// A database that asks, in one round, for the statement's describe and the server's version,
    /// and puts both answers in the analysis's one diagnostic.
    struct Toy;

    impl Database for Toy {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "toy";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            let described = host.describe(sql);
            let version = host.query("select version()", vec![], Scope::Session);
            let (described, version) = (described?, version?);
            let described = described.unwrap_or_else(|e| e.message);
            let version = version.map(|rows| rows[0][0].to_string()).unwrap_or_else(|e| e.message);
            Some(crate::analysis::bare_of(sql, Dialect::Postgres, vec![Diagnostic { message: format!("{described} | {version}"), start: 0, length: 0, code: 0, server_code: None }]))
        }
    }

    #[derive(Default)]
    struct Counting {
        describes: usize,
        queries: usize,
        lost: bool,
        /// How long a text each query's one value is, where it is not the version's.
        wide: usize,
    }

    impl Counting {
        fn describe_now(&mut self, sql: &str) -> Result<Result<String, DbError>, String> {
            self.describes += 1;
            if sql.contains("nope") {
                return Ok(Err(DbError { message: "relation \"nope\" does not exist".into(), code: Some("42P01".into()), position: None }));
            }
            Ok(Ok(format!("described {sql}")))
        }

        fn query_now(&mut self) -> Result<Result<Vec<Vec<Value>>, DbError>, String> {
            self.queries += 1;
            if self.lost {
                return Err("connection lost".into());
            }
            if self.wide > 0 {
                return Ok(Ok(vec![vec![json!("x".repeat(self.wide))]]));
            }
            Ok(Ok(vec![vec![json!("18.0")]]))
        }
    }

    impl Answerer<String> for Counting {
        type Error = String;
        fn describe(&mut self, sql: &str) -> Result<Result<String, DbError>, String> {
            self.describe_now(sql)
        }
        fn query(&mut self, _sql: &str, _params: &[Value]) -> Result<Result<Vec<Vec<Value>>, DbError>, String> {
            self.query_now()
        }
    }

    impl AsyncAnswerer<String> for Counting {
        type Error = String;
        fn describe(&mut self, sql: &str) -> impl Future<Output = Result<Result<String, DbError>, String>> + Send {
            let answered = self.describe_now(sql);
            async move { answered }
        }
        fn query(&mut self, _sql: &str, _params: &[Value]) -> impl Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, String>> + Send {
            let answered = self.query_now();
            async move { answered }
        }
    }

    fn said(analysis: &Analysis) -> &str {
        &analysis.diagnostics[0].message
    }

    /// Polls a future whose every await is ready, as the answers above are.
    fn ready<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match future.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(value) => value,
            std::task::Poll::Pending => panic!("an answer was not ready"),
        }
    }

    /// How deeply [`Deep`]'s document nests: as deep as `json_build_object` nests at the depth bound.
    const DOCUMENT_DEPTH: usize = 495;

    /// A database whose one column is a JSON document nested [`DOCUMENT_DEPTH`] objects deep.
    struct Deep;

    impl Database for Deep {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "deep";
        type Describe = String;

        fn analyze(sql: &str, _host: &Host<'_, String>) -> Lazy<Analysis> {
            let object = (0..DOCUMENT_DEPTH).fold(Type::integer(32), |inner, _| Type::structure(vec![crate::types::Field::new("a", inner, false)]));
            Some(Analysis { columns: vec![crate::api::Column::new("j", Type::json_of(Slot::non_null(object)), false)], ..crate::analysis::bare_of(sql, Dialect::Postgres, Vec::new()) })
        }
    }

    #[test]
    fn a_round_and_its_finish_run_on_the_engine_s_stack_whatever_thread_replays_them() {
        // A Windows main thread's stack: a host may replay from one. Writing the document as JSON
        // Schema walks it as deep as it nests, as the engine's passes over the statement do.
        let analysis = std::thread::scope(|s| {
            let small = std::thread::Builder::new().stack_size(1 << 20);
            small.spawn_scoped(s, || run::<Deep, _>("select j from deep", &mut Counting::default(), &mut AnswerCache::default()).unwrap()).unwrap().join().unwrap()
        });
        // The host's own walks over it are the host's to give room, as `reylo` does for every command.
        let depth = crate::stack::host(move || {
            let mut at = analysis.columns[0].ty.schema().expect("the document is written as JSON Schema");
            let mut depth = 0;
            while let Some(inner) = at.get_mut("properties").and_then(|p| p.get_mut("a")).map(Value::take) {
                (at, depth) = (inner, depth + 1);
            }
            depth
        });
        assert_eq!(depth, DOCUMENT_DEPTH);
    }

    #[test]
    fn answers_every_need_and_keeps_what_stays_true() {
        let mut host = Counting::default();
        let mut cache = AnswerCache::default();
        let first = run::<Toy, _>("select 1", &mut host, &mut cache).unwrap();
        assert_eq!(said(&first), "described select 1 | \"18.0\"");
        assert_eq!((host.describes, host.queries), (1, 1));
        // The same statement again: both answers from the cache.
        run::<Toy, _>("select 1", &mut host, &mut cache).unwrap();
        assert_eq!((host.describes, host.queries), (1, 1));
        // Another statement: its own describe, the session's version kept.
        let other = run::<Toy, _>("select 2", &mut host, &mut cache).unwrap();
        assert_eq!(said(&other), "described select 2 | \"18.0\"");
        assert_eq!((host.describes, host.queries), (2, 1));
        // A statement answer stays for `statement`, a session one for `session`.
        let mut brief = AnswerCache::new(Duration::from_secs(60), Duration::ZERO);
        run::<Toy, _>("select 3", &mut host, &mut brief).unwrap();
        run::<Toy, _>("select 3", &mut host, &mut brief).unwrap();
        assert_eq!((host.describes, host.queries), (4, 2));
    }

    #[test]
    fn a_refusal_is_an_answer_and_a_lost_host_ends_the_replay() {
        let mut host = Counting::default();
        let mut cache = AnswerCache::default();
        let refused = run::<Toy, _>("select * from nope", &mut host, &mut cache).unwrap();
        assert_eq!(said(&refused), "relation \"nope\" does not exist | \"18.0\"");
        // A refusal is not kept: the next statement that asks asks the database again.
        run::<Toy, _>("select * from nope", &mut host, &mut cache).unwrap();
        assert_eq!(host.describes, 2);
        let mut lost = Counting { lost: true, ..Counting::default() };
        match run::<Toy, _>("select 1", &mut lost, &mut AnswerCache::default()) {
            Err(ReplayError::Host(e)) => assert_eq!(e, "connection lost"),
            other => panic!("expected the host's error, got {:?}", other.map(|a| a.diagnostics)),
        }
    }

    /// Answers that come only once every need of Toy's round, its describe and its query, has been
    /// asked: a host that waits on each answer before it asks the next never gets one.
    #[derive(Default)]
    struct Together {
        asked: std::sync::atomic::AtomicUsize,
        answered: std::sync::atomic::AtomicUsize,
        probes: std::sync::atomic::AtomicUsize,
        minimum: usize,
    }

    impl Together {
        fn once_both_asked<'a, T: Send + 'a>(&'a self, value: T) -> impl Future<Output = T> + Send + 'a {
            use std::sync::atomic::Ordering::SeqCst;
            let mut value = Some(value);
            let mut counted = false;
            std::future::poll_fn(move |_| {
                if !counted {
                    counted = true;
                    self.asked.fetch_add(1, SeqCst);
                }
                if self.asked.load(SeqCst) < self.minimum.max(2) {
                    return std::task::Poll::Pending;
                }
                self.answered.fetch_add(1, SeqCst);
                std::task::Poll::Ready(value.take().expect("polled after it was ready"))
            })
        }
    }

    impl ConcurrentAnswerer<String> for Together {
        type Error = String;
        async fn describe(&self, sql: &str) -> Result<Result<String, DbError>, String> {
            if sql == "select n + 1" {
                self.probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return Ok(Err(DbError { message: "unknown column n".into(), code: Some("42703".into()), position: Some(8) }));
            }
            self.once_both_asked(Ok(Ok(format!("described {sql}")))).await
        }
        fn query(&self, _sql: &str, _params: &[Value]) -> impl Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, String>> + Send {
            self.once_both_asked(Ok(Ok(vec![vec![json!("18.0")]])))
        }
    }

    /// Polls a future until it is ready, for answers that are ready once others have been asked.
    fn settled<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        for _ in 0..8 {
            if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
        }
        panic!("the replay waited on an answer that comes only once the round's other needs are asked")
    }

    #[test]
    fn the_concurrent_replay_asks_a_rounds_needs_together() {
        let host = Together::default();
        let mut cache = AnswerCache::default();
        let analysis = settled(run_concurrent::<Toy, _>("select 1", &host, &mut cache)).unwrap();
        assert_eq!(said(&analysis), "described select 1 | \"18.0\"");
        assert_eq!(host.answered.load(std::sync::atomic::Ordering::SeqCst), 2);
        // Both answers kept, as the one-at-a-time replay keeps them.
        let mut counting = Counting::default();
        ready(run_async::<Toy, _>("select 1", &mut counting, &mut cache)).unwrap();
        assert_eq!((counting.describes, counting.queries), (0, 0));
    }

    #[test]
    fn a_window_asks_distinct_needs_together_and_keeps_the_answers() {
        let host = Together { minimum: 3, ..Together::default() };
        let mut cache = AnswerCache::until_cleared();
        let statements = ["select 2", "select 1", "select 2"];
        let results = settled(run_window::<Toy, _>(&statements, &host, &mut cache));
        assert_eq!(host.answered.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert_eq!(results.len(), statements.len());
        for (slot, sql) in results.into_iter().zip(statements) {
            assert_eq!(said(&slot.unwrap().unwrap()), format!("described {sql} | \"18.0\""));
        }
        settled(run_window::<Toy, _>(&statements, &host, &mut cache));
        assert_eq!(host.asked.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn a_shared_refusal_answers_this_round_without_serializing_the_next() {
        use std::sync::atomic::Ordering::SeqCst;
        // As when Postgres distinguishes a function argument from a column in its body.
        struct Probed;
        impl Database for Probed {
            const DIALECT: Dialect = Dialect::Postgres;
            const FINGERPRINT: &'static str = "probed";
            type Describe = String;

            fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
                let refusal = host.describe("select n + 1")?.unwrap_err();
                assert_eq!(refusal.code.as_deref(), Some("42703"));
                Toy::analyze(sql, host)
            }
        }

        // Neither describe nor the version query answers until all three are in flight.
        let host = Together { minimum: 3, ..Together::default() };
        let mut cache = AnswerCache::until_cleared();
        for pass in 1..=2 {
            let sql = ["select add_one(1)", "select add_one(2)"];
            let results = settled(run_window::<Probed, _>(&sql, &host, &mut cache));
            assert!(results.iter().all(|slot| matches!(slot, Some(Ok(_)))));
            assert_eq!(host.probes.load(SeqCst), pass);
            assert_eq!(host.asked.load(SeqCst), 3);
        }
    }

    /// A host that loses the connection on one of Toy's two needs: on the describe with the query never answered, or on the query after the describe is answered.
    struct Lost {
        on_describe: bool,
    }

    impl ConcurrentAnswerer<String> for Lost {
        type Error = String;
        fn describe(&self, sql: &str) -> impl Future<Output = Result<Result<String, DbError>, String>> + Send {
            let answered = if self.on_describe { Err("connection lost".to_string()) } else { Ok(Ok(format!("described {sql}"))) };
            async move { answered }
        }
        fn query(&self, _sql: &str, _params: &[Value]) -> impl Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, String>> + Send {
            let on_describe = self.on_describe;
            async move {
                if on_describe {
                    std::future::pending::<()>().await;
                }
                Err("connection lost".to_string())
            }
        }
    }

    #[test]
    fn a_lost_host_ends_the_concurrent_replay_without_waiting_for_the_round() {
        let mut cache = AnswerCache::default();
        match settled(run_concurrent::<Toy, _>("select 1", &Lost { on_describe: true }, &mut cache)) {
            Err(ReplayError::Host(e)) => assert_eq!(e, "connection lost"),
            other => panic!("expected the host's error, got {:?}", other.map(|a| a.diagnostics)),
        }
        // An answer before the lost one is kept.
        let mut cache = AnswerCache::default();
        assert!(matches!(settled(run_concurrent::<Toy, _>("select 1", &Lost { on_describe: false }, &mut cache)), Err(ReplayError::Host(_))));
        let mut counting = Counting::default();
        ready(run_async::<Toy, _>("select 1", &mut counting, &mut cache)).unwrap();
        assert_eq!((counting.describes, counting.queries), (0, 1));
    }

    /// A host whose query gives up on the session while the describe asked before it is still waiting, as a describe queued behind the same lock waits.
    struct Behind;

    impl ConcurrentAnswerer<String> for Behind {
        type Error = String;
        fn describe(&self, _sql: &str) -> impl Future<Output = Result<Result<String, DbError>, String>> + Send {
            async {
                std::future::pending::<()>().await;
                Ok(Ok(String::new()))
            }
        }
        fn query(&self, _sql: &str, _params: &[Value]) -> impl Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, String>> + Send {
            async { Err("locked".to_string()) }
        }
    }

    #[test]
    fn an_error_that_stops_the_round_ends_it_while_a_need_asked_before_it_is_open() {
        match settled(run_concurrent::<Toy, _>("select 1", &Behind, &mut AnswerCache::default())) {
            Err(ReplayError::Host(e)) => assert_eq!(e, "locked"),
            other => panic!("expected the host's error, got {:?}", other.map(|a| a.diagnostics)),
        }
    }

    /// A host whose describe fails with an error the session survives, and whose query is still on its way.
    #[derive(Default)]
    struct Survives {
        finished: std::sync::atomic::AtomicBool,
    }

    impl ConcurrentAnswerer<String> for Survives {
        type Error = String;
        fn describe(&self, _sql: &str) -> impl Future<Output = Result<Result<String, DbError>, String>> + Send {
            async { Err("permission denied".to_string()) }
        }
        fn query(&self, _sql: &str, _params: &[Value]) -> impl Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, String>> + Send {
            let mut polled = false;
            std::future::poll_fn(move |_| {
                if !polled {
                    polled = true;
                    return std::task::Poll::Pending;
                }
                self.finished.store(true, std::sync::atomic::Ordering::SeqCst);
                std::task::Poll::Ready(Ok(Ok(vec![vec![json!("18.0")]])))
            })
        }
        fn ends_session(&self, _error: &String) -> bool {
            false
        }
    }

    #[test]
    fn a_window_leaves_the_other_waiter_to_retry_a_failed_need() {
        let host = Survives::default();
        let mut cache = AnswerCache::until_cleared();
        let results = settled(run_window::<Toy, _>(&["same", "same"], &host, &mut cache));
        assert!(matches!(&results[0], Some(Err(ReplayError::Host(e))) if e == "permission denied"));
        assert!(results[1].is_none());
        assert!(host.finished.load(std::sync::atomic::Ordering::SeqCst));
        let mut counting = Counting::default();
        run::<Toy, _>("same", &mut counting, &mut cache).unwrap();
        assert_eq!((counting.describes, counting.queries), (1, 0));
    }

    /// A statement whose answers the cache keeps finishes in a window though another statement's
    /// need ends the session, as it would alone: it waits on no round of another's.
    #[test]
    fn a_statement_the_cache_answers_finishes_whatever_ends_the_others() {
        // Two rounds: the describe, then the version once the describe is answered.
        struct Twice;
        impl Database for Twice {
            const DIALECT: Dialect = Dialect::Postgres;
            const FINGERPRINT: &'static str = "twice";
            type Describe = String;

            fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
                let _described = host.describe(sql)?;
                Toy::analyze(sql, host)
            }
        }
        let mut cache = AnswerCache::until_cleared();
        ready(run_async::<Twice, _>("kept", &mut Counting::default(), &mut cache)).unwrap();
        let results = settled(run_window::<Twice, _>(&["kept", "new"], &Lost { on_describe: true }, &mut cache));
        assert_eq!(said(results[0].as_ref().unwrap().as_ref().unwrap()), "described kept | \"18.0\"");
        assert!(matches!(&results[1], Some(Err(ReplayError::Host(e))) if e == "connection lost"));
    }

    #[test]
    fn an_error_the_session_survives_lets_the_round_finish() {
        let host = Survives::default();
        match settled(run_concurrent::<Toy, _>("select 1", &host, &mut AnswerCache::default())) {
            Err(ReplayError::Host(e)) => assert_eq!(e, "permission denied"),
            other => panic!("expected the host's error, got {:?}", other.map(|a| a.diagnostics)),
        }
        assert!(host.finished.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn the_async_replay_answers_as_the_blocking_one() {
        let mut host = Counting::default();
        let mut cache = AnswerCache::default();
        let analysis = ready(run_async::<Toy, _>("select 1", &mut host, &mut cache)).unwrap();
        assert_eq!(said(&analysis), "described select 1 | \"18.0\"");
        ready(run_async::<Toy, _>("select 1", &mut host, &mut cache)).unwrap();
        assert_eq!((host.describes, host.queries), (1, 1));
    }

    /// A database that asks for the statement's describe, the columns of each table its text names
    /// before a `#` (asked one table at a time, as a catalog query is, with a text `TEXT` bytes
    /// longer than `columns`), and a server setting, and says what it was given.
    struct Catalog<const TEXT: usize = 0>;

    impl<const TEXT: usize> Database for Catalog<TEXT> {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "catalog";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            let tables = sql.split('#').next().unwrap_or_default().split_whitespace().map(|table| vec![json!(table)]);
            let described = host.describe(sql);
            let columns = host.query_each(&format!("columns{}", " ".repeat(TEXT)), tables, Scope::Statement);
            let setting = host.query("show setting", vec![], Scope::Session);
            let (described, columns, _) = (described?, columns?, setting?);
            let said = format!("{} | {} tables", described.unwrap_or_else(|e| e.message), columns.map_or(0, |rows| rows.len()));
            Some(crate::analysis::bare_of(sql, Dialect::Postgres, vec![Diagnostic { message: said, start: 0, length: 0, code: 0, server_code: None }]))
        }
    }

    /// [`Counting`] for the replays that ask a round's needs together.
    #[derive(Default)]
    struct Pipelined(std::sync::Mutex<Counting>);

    impl ConcurrentAnswerer<String> for Pipelined {
        type Error = String;
        fn describe(&self, sql: &str) -> impl Future<Output = Result<Result<String, DbError>, String>> + Send {
            let answered = self.0.lock().unwrap().describe_now(sql);
            async move { answered }
        }
        fn query(&self, _sql: &str, _params: &[Value]) -> impl Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, String>> + Send {
            let answered = self.0.lock().unwrap().query_now();
            async move { answered }
        }
    }

    /// What the cache holds is what it counts: each answer in the pool its asker says, once, at the
    /// place it records, each pool's texts counted once, each within its bound, and every text kept
    /// once.
    fn consistent<D>(cache: &AnswerCache<D>) {
        for (pool, own) in [(&cache.own, true), (&cache.schema, false)] {
            let kept: Vec<_> = cache.entries.iter().flat_map(|(text, answers)| answers.iter().map(move |(parameters, kept)| (text, parameters, kept))).filter(|(_, _, kept)| kept.asker.is_some() == own).collect();
            assert_eq!(kept.len(), pool.order.len());
            let mut texts = HashMap::new();
            for (text, parameters, kept) in &kept {
                let (in_pool, kept_parameters) = &pool.order[&kept.place];
                assert!(Arc::ptr_eq(in_pool, text) && kept_parameters == *parameters);
                *texts.entry(text.to_string()).or_insert(0) += 1;
            }
            assert_eq!(pool.texts.len(), texts.len());
            assert_eq!(pool.held, kept.iter().map(|(_, parameters, _)| parameters.len() + ANSWER).sum::<usize>() + texts.keys().map(String::len).sum::<usize>());
            assert!(pool.held <= pool.bound);
        }
        assert!(cache.entries.values().all(|answers| !answers.is_empty()));
    }

    /// How many answers the cache holds.
    fn answers<D>(cache: &AnswerCache<D>) -> usize {
        cache.entries.values().map(HashMap::len).sum()
    }

    /// A cache with room for `answers` of [`Catalog`]'s own answers to the statements below.
    fn keeping(answers: usize) -> AnswerCache<String> {
        let mut cache = AnswerCache::new(Duration::MAX, Duration::MAX);
        cache.own.bound = answers * (ANSWER + 32);
        cache
    }

    #[test]
    fn a_statement_s_own_answers_stay_among_the_newest_and_the_schema_s_until_cleared() {
        let statements: Vec<String> = ["t1 #0", "t1 #1"].into_iter().map(String::from).chain((0..20).map(|n| format!("t2 #{n}"))).collect();
        // However a replay asks, the same statements keep the same answers and ask the same.
        for replay in ["run", "async", "concurrent", "window"] {
            let (mut host, pipelined, mut cache) = (Counting::default(), Pipelined::default(), keeping(3));
            for sql in &statements {
                let analysis = match replay {
                    "run" => run::<Catalog, _>(sql, &mut host, &mut cache),
                    "async" => ready(run_async::<Catalog, _>(sql, &mut host, &mut cache)),
                    "concurrent" => settled(run_concurrent::<Catalog, _>(sql, &pipelined, &mut cache)),
                    _ => settled(run_window::<Catalog, _>(&[sql.as_str()], &pipelined, &mut cache)).remove(0).unwrap(),
                };
                assert_eq!(said(&analysis.unwrap()), format!("described {sql} | 1 tables"));
                consistent(&cache);
            }
            let asked = |host: &Counting, pipelined: &Pipelined| {
                let pipelined = pipelined.0.lock().unwrap();
                (host.describes + pipelined.describes, host.queries + pipelined.queries)
            };
            // Each statement's describe, each table's columns once, the setting once.
            assert_eq!(asked(&host, &pipelined), (22, 3), "{replay}");
            // A second statement asked for each table's columns, which are the schema's now; of the
            // statements' own answers, the newest three are kept and the older ones dropped.
            for (sql, more) in [("t1 #2", (1, 0)), ("t2 #19", (0, 0)), ("t2 #0", (1, 0))] {
                let before = asked(&host, &pipelined);
                run::<Catalog, _>(sql, &mut host, &mut cache).unwrap();
                assert_eq!(asked(&host, &pipelined), (before.0 + more.0, before.1 + more.1), "{replay}: {sql}");
            }
            consistent(&cache);
            assert_eq!((answers(&cache), cache.own.order.len()), (6, 3), "{replay}");
        }
    }

    #[test]
    fn statements_asked_together_share_their_answers_as_the_schema_s() {
        let (host, mut cache) = (Pipelined::default(), keeping(8));
        let results = settled(run_window::<Catalog, _>(&["t1 #0", "t1 #1", "t2 #0", "t2 #0"], &host, &mut cache));
        assert!(results.iter().all(|slot| matches!(slot, Some(Ok(_)))));
        let own = |text: &str, parameters: &str| cache.entries[text][parameters].asker.is_some();
        // Two statements asked for t1's columns; only one, twice, for t2's.
        assert!(!own("query:columns", r#"|["t1"]"#));
        assert!(own("query:columns", r#"|["t2"]"#));
        assert!(own("describe:t2 #0", ""));
        consistent(&cache);
    }

    #[test]
    fn a_replay_that_needs_more_than_the_bound_finishes_and_the_next_keep_its_schema() {
        let (mut host, mut cache) = (Counting::default(), keeping(4));
        let tables = (0..12).map(|n| format!("t{n}")).collect::<Vec<_>>().join(" ");
        for edit in 0..12 {
            let sql = format!("{tables} #{edit}");
            let analysis = run::<Catalog, _>(&sql, &mut host, &mut cache).unwrap();
            assert_eq!(said(&analysis), format!("described {sql} | 12 tables"));
            consistent(&cache);
        }
        // Each statement found some of the columns the one before it asked for, which are the
        // schema's now: by the twelfth, all of them.
        let before = (host.describes, host.queries);
        run::<Catalog, _>(&format!("{tables} #12"), &mut host, &mut cache).unwrap();
        assert_eq!((host.describes, host.queries), (before.0 + 1, before.1));
    }

    #[test]
    fn a_long_session_of_new_statements_keeps_within_the_bound_and_keeps_the_schema() {
        let (mut host, mut cache) = (Counting::default(), AnswerCache::new(Duration::MAX, Duration::MAX));
        let comment = "x".repeat(16384);
        for n in 0..600 {
            run::<Catalog, _>(&format!("t1 #{n} /* {comment} */"), &mut host, &mut cache).unwrap();
        }
        consistent(&cache);
        assert!(answers(&cache) < 300, "{} answers kept", answers(&cache));
        assert_eq!((host.describes, host.queries), (600, 2));
        // A statement larger than the bound is not kept, and pushes out none of the others.
        let kept = (cache.own.held, cache.own.order.len());
        run::<Catalog, _>(&format!("t1 #huge {}", "y".repeat(OWN)), &mut host, &mut cache).unwrap();
        assert_eq!((cache.own.held, cache.own.order.len()), kept);
        // Cleared, as after a change to the schema: every answer is asked again.
        cache.clear();
        consistent(&cache);
        run::<Catalog, _>("t1 #0", &mut host, &mut cache).unwrap();
        assert_eq!((host.describes, host.queries), (602, 4));
    }

    #[test]
    fn a_normal_project_asks_nothing_more_of_the_database() {
        // 40 tables, 8 statements on each that also read the next, of several lines each, in a fixed
        // shuffled order; then each statement edited; then the same again. The catalog query's text
        // is as long as the longest the engines ask: the whole project's own answers fit the bound.
        let mut statements: Vec<String> = (0..320).map(|n| format!("t{} t{} #{n} {}", n / 8, (n / 8 + 1) % 40, "-".repeat(400))).collect();
        let mut seed = 7u64;
        for i in (1..statements.len()).rev() {
            seed = (seed * 1103515245 + 12345) % 2147483648;
            statements.swap(i, seed as usize % (i + 1));
        }
        let edited: Vec<String> = statements.iter().map(|sql| format!("{sql} edited")).collect();
        let asked = |mut cache: AnswerCache<String>| {
            let mut host = Counting::default();
            let passes: Vec<_> = [&statements, &edited, &edited]
                .into_iter()
                .map(|pass| {
                    let before = (host.describes, host.queries);
                    for sql in pass {
                        run::<Catalog<16384>, _>(sql, &mut host, &mut cache).unwrap();
                    }
                    (host.describes - before.0, host.queries - before.1)
                })
                .collect();
            consistent(&cache);
            passes
        };
        assert_eq!(asked(AnswerCache::until_cleared()), [(320, 41), (320, 0), (0, 0)]);
        assert_eq!(asked(AnswerCache::new(Duration::MAX, Duration::MAX)), [(320, 41), (320, 0), (0, 0)]);
        // A table read by statements a thousand apart, each between them reading a table of its own,
        // past what is kept of those: the second asks for its columns again, since no answer of the
        // first was left, and the third finds the second's, and keeps them as the schema's.
        let (mut host, mut cache) = (Counting::default(), AnswerCache::new(Duration::MAX, Duration::MAX));
        cache.own.bound = 512 << 10;
        let apart = std::iter::once("shared #0".to_string()).chain((0..1000).map(|n| format!("u{n} #{n}"))).chain(["shared #1".to_string()]);
        for sql in apart {
            run::<Catalog<16384>, _>(&sql, &mut host, &mut cache).unwrap();
        }
        consistent(&cache);
        assert_eq!((host.describes, host.queries), (1002, 1003));
        run::<Catalog<16384>, _>("shared #2", &mut host, &mut cache).unwrap();
        assert_eq!((host.describes, host.queries), (1003, 1003));
    }

    #[test]
    fn what_statements_share_is_kept_among_the_most_recently_asked() {
        // Room for four shared answers: the setting, asked for by every statement, and three tables'.
        let (mut host, mut cache) = (Counting::default(), AnswerCache::new(Duration::MAX, Duration::MAX));
        cache.schema.bound = 4 * (ANSWER + 32);
        for n in 0..10 {
            run::<Catalog, _>(&format!("t{n} #0"), &mut host, &mut cache).unwrap();
            run::<Catalog, _>(&format!("t{n} #1"), &mut host, &mut cache).unwrap();
            consistent(&cache);
        }
        assert_eq!(cache.schema.order.len(), 4);
        let asked = |host: &Counting| (host.describes, host.queries);
        let before = asked(&host);
        run::<Catalog, _>("t9 #2", &mut host, &mut cache).unwrap();
        assert_eq!(asked(&host), (before.0 + 1, before.1));
        // The first table's columns were dropped, and are asked for again.
        run::<Catalog, _>("t0 #2", &mut host, &mut cache).unwrap();
        assert_eq!(asked(&host), (before.0 + 2, before.1 + 1));
        consistent(&cache);
    }

    #[test]
    fn an_answer_past_its_time_is_asked_again_and_a_refusal_is_not_kept() {
        let (mut host, mut cache) = (Counting::default(), AnswerCache::new(Duration::from_secs(60), Duration::ZERO));
        run::<Catalog, _>("t1 #0", &mut host, &mut cache).unwrap();
        run::<Catalog, _>("t1 #1", &mut host, &mut cache).unwrap();
        // The columns lasted no time, and were asked again; the setting stays for its minute.
        assert_eq!((host.describes, host.queries), (2, 3));
        assert_eq!(answers(&cache), 4);
        run::<Catalog, _>("nope #0", &mut host, &mut cache).unwrap();
        assert!(!cache.entries.contains_key("describe:nope #0"));
        consistent(&cache);
    }

    #[test]
    fn rows_past_their_pool_are_not_kept_and_push_out_nothing() {
        // Each table's columns are 40 KiB, which the statements' own pool of 100 KiB keeps.
        let (mut host, mut cache) = (Counting { wide: 40 << 10, ..Counting::default() }, AnswerCache::new(Duration::MAX, Duration::MAX));
        cache.own.bound = 100 << 10;
        for sql in ["t1 #0", "t2 #0"] {
            run::<Catalog, _>(sql, &mut host, &mut cache).unwrap();
        }
        // Columns of 200 KiB are past it: not kept, and none of the others is pushed out for them.
        host.wide = 200 << 10;
        let kept = cache.own.order.len();
        run::<Catalog, _>("t3 #0", &mut host, &mut cache).unwrap();
        let columns = &cache.entries["query:columns"];
        assert!(columns.contains_key(r#"|["t1"]"#) && columns.contains_key(r#"|["t2"]"#) && !columns.contains_key(r#"|["t3"]"#));
        assert_eq!(cache.own.order.len(), kept + 1);
        consistent(&cache);
    }

    /// A database that asks for nothing but the columns of each table its text names before a `#`.
    struct Columns;

    impl Database for Columns {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "columns";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            let tables = sql.split('#').next().unwrap_or_default().split_whitespace().map(|table| vec![json!(table)]);
            let columns = host.query_each("columns", tables, Scope::Statement)?;
            let said = format!("{} tables", columns.map_or(0, |rows| rows.len()));
            Some(crate::analysis::bare_of(sql, Dialect::Postgres, vec![Diagnostic { message: said, start: 0, length: 0, code: 0, server_code: None }]))
        }
    }

    #[test]
    fn a_statement_the_cache_answers_whole_keeps_it_within_its_bounds() {
        // The second statement finds the five tables' columns the first asked for, and asks for
        // nothing: they are the schema's, past whose bound the oldest go once the round has them.
        let (mut host, mut cache) = (Counting::default(), AnswerCache::new(Duration::MAX, Duration::MAX));
        cache.schema.bound = 2 * (ANSWER + 32);
        for sql in ["t0 t1 t2 t3 t4 #0", "t0 t1 t2 t3 t4 #1"] {
            assert_eq!(said(&run::<Columns, _>(sql, &mut host, &mut cache).unwrap()), "5 tables");
        }
        assert_eq!(host.queries, 5);
        assert_eq!(cache.schema.order.len(), 2);
        consistent(&cache);
    }

    #[test]
    fn statements_in_a_window_take_what_the_cache_holds_before_it_is_trimmed() {
        // Room for one answer two statements asked for: the second table's columns hold it, and
        // the first table's are one statement's own.
        let (mut host, pipelined, mut cache) = (Counting::default(), Pipelined::default(), AnswerCache::new(Duration::MAX, Duration::MAX));
        cache.schema.bound = ANSWER + 32;
        for sql in ["t1 #0", "t1 #1", "t0 #0"] {
            run::<Columns, _>(sql, &mut host, &mut cache).unwrap();
        }
        assert_eq!((cache.schema.order.len(), cache.own.order.len()), (1, 1));
        // The first statement's columns join the schema's past its bound: the second statement
        // still finds its own before the oldest are dropped.
        let results = settled(run_window::<Columns, _>(&["t0 #1", "t1 #2"], &pipelined, &mut cache));
        assert!(results.iter().all(|slot| matches!(slot, Some(Ok(_)))));
        assert_eq!(pipelined.0.lock().unwrap().queries, 0);
        consistent(&cache);
    }

    /// How many rounds [`Chain`] has run.
    static CHAINED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// A database that asks for one step of a chain a round, each once the step before it is
    /// answered: `N` steps settle in `N + 1` rounds where nothing is cached.
    struct Chain<const N: usize>;

    impl<const N: usize> Database for Chain<N> {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "chain";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            CHAINED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            for step in 0..N {
                let _ = host.query(&format!("step {step}"), vec![], Scope::Session)?;
            }
            Some(crate::analysis::bare_of(sql, Dialect::Postgres, vec![Diagnostic { message: format!("{N} steps"), start: 0, length: 0, code: 0, server_code: None }]))
        }
    }

    /// How a replay answers [`Chain`], with nothing cached and then with every answer cached:
    /// whether it settled, how many queries it asked, and how many rounds it ran.
    fn chained<const N: usize>(replay: &str) -> [(bool, usize, usize); 2] {
        let (mut host, pipelined, mut cache) = (Counting::default(), Pipelined::default(), AnswerCache::until_cleared());
        [(); 2].map(|_| {
            let asked = |host: &Counting, pipelined: &Pipelined| host.queries + pipelined.0.lock().unwrap().queries;
            let before = (asked(&host, &pipelined), CHAINED.load(std::sync::atomic::Ordering::SeqCst));
            let result = match replay {
                "run" => run::<Chain<N>, _>("chain", &mut host, &mut cache),
                "async" => ready(run_async::<Chain<N>, _>("chain", &mut host, &mut cache)),
                "concurrent" => settled(run_concurrent::<Chain<N>, _>("chain", &pipelined, &mut cache)),
                "window" => settled(run_window::<Chain<N>, _>(&["chain"], &pipelined, &mut cache)).remove(0).unwrap(),
                other => unreachable!("no replay named {other}"),
            };
            let settles = match result {
                Ok(analysis) => said(&analysis) == format!("{N} steps"),
                Err(ReplayError::Unsettled) => false,
                Err(other) => panic!("{other}"),
            };
            (settles, asked(&host, &pipelined) - before.0, CHAINED.load(std::sync::atomic::Ordering::SeqCst) - before.1)
        })
    }

    #[test]
    fn a_statement_settles_from_the_cache_only_where_it_would_settle_without_it() {
        for replay in ["run", "async", "concurrent", "window"] {
            // Thirty-one steps settle in the thirty-second round, the last there is. Cached, the
            // first round takes steps until the bound reaches TAKES, and each round after one more.
            assert_eq!(chained::<31>(replay), [(true, 31, ROUNDS), (true, 0, 31 + 2 - TAKES)], "{replay}");
            // Thirty-two would take a thirty-third, so the statement is unsettled however much of it
            // is cached. Cached, once the bound reaches ROUNDS its rounds are taken again one at a
            // time, with no answer asked for.
            assert_eq!(chained::<32>(replay), [(false, 32, ROUNDS), (false, 0, ROUNDS + 1 - TAKES + ROUNDS)], "{replay}");
        }
        // Within TAKES, a statement whose answers are all cached settles in one round.
        assert_eq!(chained::<{ TAKES - 1 }>("run"), [(true, TAKES - 1, TAKES), (true, 0, 1)]);
    }

    /// How many steps [`Settling`] has worked out.
    static WORKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// [`Chain`], each step settled once it is answered ([`Host::settled`]).
    struct Settling<const N: usize>;

    impl<const N: usize> Database for Settling<N> {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "settling";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            for step in 0..N {
                host.settled("step", &step.to_string(), &(), || {
                    let answered = host.query(&format!("step {step}"), vec![], Scope::Session)?;
                    WORKED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Some(answered.is_ok())
                })?;
            }
            Some(crate::analysis::bare_of(sql, Dialect::Postgres, Vec::new()))
        }
    }

    #[test]
    fn what_a_round_settles_is_worked_out_once_in_a_replay_and_never_lends_it_a_round() {
        let worked = || WORKED.swap(0, std::sync::atomic::Ordering::SeqCst);
        let mut cache = AnswerCache::until_cleared();
        run::<Settling<6>, _>("settling", &mut Counting::default(), &mut cache).unwrap();
        assert_eq!(worked(), 6);
        // Another replay of the statement works each out again, from its own answers.
        run::<Settling<6>, _>("settling", &mut Counting::default(), &mut cache).unwrap();
        assert_eq!(worked(), 6);
        // A statement one round past the bound is unsettled with its answers cached as without: the
        // replay that starts again keeps nothing the rounds before it settled.
        let mut cache = AnswerCache::until_cleared();
        for _ in 0..2 {
            assert!(matches!(run::<Settling<ROUNDS>, _>("settling", &mut Counting::default(), &mut cache), Err(ReplayError::Unsettled)));
        }
    }

    /// A database that settles the statement's describe beside a version nobody has answered yet, and
    /// reads the version where it is there.
    struct Early;

    impl Database for Early {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "early";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            let said = host.settled("said", sql, &(), || {
                let version = host.query("select version()", vec![], Scope::Session).map(|rows| rows.unwrap()[0][0].to_string());
                Some(version.unwrap_or_else(|| "no version yet".into()))
            })?;
            host.describe(sql)?.unwrap();
            Some(crate::analysis::bare_of(sql, Dialect::Postgres, vec![Diagnostic { message: said.to_string(), start: 0, length: 0, code: 0, server_code: None }]))
        }
    }

    #[test]
    fn nothing_is_settled_of_a_round_that_still_asks() {
        let analysis = run::<Early, _>("select 1", &mut Counting::default(), &mut AnswerCache::until_cleared()).unwrap();
        assert_eq!(said(&analysis), "\"18.0\"");
    }

    /// A database that asks for the server's version twice and the statement's describe in one round,
    /// and says what it read.
    struct Again;

    impl Database for Again {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "again";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            let version = host.query("select version()", vec![], Scope::Session);
            let again = host.query("select version()", vec![], Scope::Session);
            let described = host.describe(sql)?;
            let (version, again) = (version?, again?);
            let said = format!("{} | {} | {}", described.unwrap_or_else(|e| e.message), version.unwrap()[0][0], again.unwrap()[0][0]);
            Some(crate::analysis::bare_of(sql, Dialect::Postgres, vec![Diagnostic { message: said, start: 0, length: 0, code: 0, server_code: None }]))
        }
    }

    #[test]
    fn what_a_round_takes_from_the_cache_reads_the_same_until_the_statement_settles() {
        let mut cache = AnswerCache::until_cleared();
        run::<Toy, _>("select 1", &mut Counting::default(), &mut cache).unwrap();
        let mut replay = Replay::new("select 2", Asks::Analysis);
        // The version is the cache's, read from it once for both lookups.
        let clock = cache.clock;
        let Round::<String>::Needs(needs) = replay.round::<Again, String>(&mut cache) else { panic!("the describe is the statement's own") };
        assert_eq!(cache.clock, clock + 1);
        assert_eq!(needs.iter().map(|need| id(need)).collect::<Vec<_>>(), ["describe:select 2"]);
        replay.give(&needs[0], Answer::Describe { describe: "described select 2".into() });
        // The cache drops it, as when its time runs out or a schema change clears it: the round
        // after reads what the first took, and asks for nothing more.
        cache.clear();
        let Round::Ended(Ok(analysis)) = replay.round::<Again, String>(&mut cache) else { panic!("the version taken from the cache was asked for again") };
        assert_eq!(said(&analysis), "described select 2 | \"18.0\" | \"18.0\"");
    }

    /// A database that reads the server's version only if it is answered already, as a prefetch,
    /// and settles without it.
    struct Prefetch;

    impl Database for Prefetch {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "prefetch";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            let _ = host.query("select version()", vec![], Scope::Session);
            Some(crate::analysis::bare_of(sql, Dialect::Postgres, Vec::new()))
        }
    }

    #[test]
    fn a_prefetch_the_cache_answers_changes_neither_the_analysis_nor_what_is_asked() {
        let (mut host, mut cache) = (Counting::default(), AnswerCache::until_cleared());
        let cold = run::<Prefetch, _>("select 1", &mut host, &mut cache).unwrap();
        run::<Toy, _>("select 1", &mut host, &mut cache).unwrap();
        let asked = (host.describes, host.queries);
        let warm = run::<Prefetch, _>("select 1", &mut host, &mut cache).unwrap();
        assert_eq!(serde_json::to_value(&cold).unwrap(), serde_json::to_value(&warm).unwrap());
        assert_eq!((host.describes, host.queries), asked);
    }

    /// A database whose analysis types its one column from the describe and prefetches what its
    /// errors read where the request asks for the whole analysis, and whose errors and capabilities
    /// each read a query of their own.
    struct Facts;

    impl Database for Facts {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "facts";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            // What the request asks reaches the engine's stack with it.
            if host.on_engine_stack(|host| host.asks()) == Asks::Analysis {
                let _ = host.query("errors", vec![json!(sql)], Scope::Statement);
            }
            let described = host.describe(sql)?.unwrap_or_else(|e| e.message);
            Some(Analysis { columns: vec![crate::api::Column::new(described, Type::integer(32), false)], ..crate::analysis::bare_of(sql, Dialect::Postgres, Vec::new()) })
        }

        fn errors(analysis: &Analysis, host: &Host<'_, String>) -> Lazy<Option<crate::errors::Errors>> {
            host.query("errors", vec![json!(analysis.rewritten.sql)], Scope::Statement)?.ok()?;
            let mut errors = crate::errors::Errors::default();
            errors.add("23505", "constraint", "t_pkey");
            Some(Some(errors))
        }

        fn read_only(_analysis: &Analysis, _host: &Host<'_, String>) -> Lazy<bool> {
            Some(true)
        }

        fn capabilities(analysis: &Analysis, host: &Host<'_, String>) -> Lazy<Option<crate::types::Capabilities>> {
            host.query("tables", vec![json!(analysis.rewritten.sql)], Scope::Statement)?.ok()?;
            Some(Some(serde_json::from_value(json!({"tables": {"public.t": "read"}})).unwrap()))
        }
    }

    #[test]
    fn a_request_for_the_columns_alone_reads_none_of_the_facts_and_changes_no_analysis_beside_it() {
        let whole = |sql: &str| serde_json::to_value(ready(run_async::<Facts, _>(sql, &mut Counting::default(), &mut AnswerCache::until_cleared())).unwrap()).unwrap();
        let (probe, statement) = ("select * from t", "select * from t where id = 1");
        // The columns alone: the describe, and nothing the errors or the capabilities read.
        let (mut host, mut cache) = (Counting::default(), AnswerCache::until_cleared());
        let columns = ready(columns_async::<Facts, _>(probe, &mut host, &mut cache)).unwrap();
        assert_eq!(columns.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["described select * from t"]);
        assert!(columns.diagnostics.is_empty());
        assert_eq!((host.describes, host.queries), (1, 0));
        // A statement analyzed after it on the same cache is analyzed whole, as on a cache of its own.
        let after = serde_json::to_value(ready(run_async::<Facts, _>(statement, &mut host, &mut cache)).unwrap()).unwrap();
        assert_eq!(after, whole(statement));
        assert!(after["errors"].is_object() && after["capabilities"].is_object() && after["readOnly"] == true, "{after}");
        // So is the probe's own text, which the columns asked before.
        assert_eq!(serde_json::to_value(ready(run_async::<Facts, _>(probe, &mut host, &mut cache)).unwrap()).unwrap(), whole(probe));
        // The other way: the columns of a statement analyzed whole before, on the same cache, are its
        // analysis's, read from what the cache keeps, and the analysis after them is unchanged.
        let (mut host, mut cache) = (Counting::default(), AnswerCache::until_cleared());
        let before = ready(run_async::<Facts, _>(statement, &mut host, &mut cache)).unwrap();
        let asked = (host.describes, host.queries);
        let columns = ready(columns_async::<Facts, _>(statement, &mut host, &mut cache)).unwrap();
        assert_eq!(serde_json::to_value(&columns.columns).unwrap(), serde_json::to_value(&before.columns).unwrap());
        assert_eq!((host.describes, host.queries), asked);
        let again = ready(run_async::<Facts, _>(statement, &mut host, &mut cache)).unwrap();
        assert_eq!(serde_json::to_value(&again).unwrap(), whole(statement));
        // The protocol's request is always for the analysis whole.
        let answers = r#"{"describe:select 1":{"describe":"x"},"query:errors|[\"select 1\"]":{"rows":[]},"query:tables|[\"select 1\"]":{"rows":[]}}"#;
        let answered: Value = serde_json::from_str(&crate::api::call::<Facts>(&format!(r#"{{"op":"analyze","sql":"select 1","dialect":"postgres","answers":{answers}}}"#))).unwrap();
        assert!(answered["analysis"]["errors"].is_object() && answered["analysis"]["capabilities"].is_object(), "{answered}");
    }

    /// Where the rows [`Shared`] read were held, each time it read them.
    static READ: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    /// A database that reads the server's version in every round, and the statement's describe once
    /// it has the version, so that a statement not yet described reads the version from what each
    /// round before it was given.
    struct Shared;

    impl Database for Shared {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "shared";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            let version = host.rows("select version()", vec![], Scope::Session)?;
            READ.lock().unwrap().push(version.as_ref().unwrap().as_ptr() as usize);
            host.describe(sql)?.unwrap();
            Some(crate::analysis::bare_of(sql, Dialect::Postgres, Vec::new()))
        }
    }

    #[test]
    fn every_reader_of_an_answer_reads_the_rows_the_cache_keeps() {
        let kept = |cache: &AnswerCache<String>| {
            cache.entries.values().flat_map(HashMap::values).find_map(|kept| match &kept.answer {
                Answer::Rows { rows } => Some(rows.as_ptr() as usize),
                _ => None,
            })
        };
        let read = || std::mem::take(&mut *READ.lock().unwrap());
        // Given fresh, carried from round to round, taken from the cache inside a round and at a
        // round's end, by each replay.
        let (mut counting, pipelined, mut cache) = (Counting::default(), Pipelined::default(), AnswerCache::until_cleared());
        run::<Shared, _>("select 1", &mut counting, &mut cache).unwrap();
        run::<Shared, _>("select 2", &mut counting, &mut cache).unwrap();
        ready(run_async::<Shared, _>("select 3", &mut counting, &mut cache)).unwrap();
        settled(run_concurrent::<Shared, _>("select 4", &pipelined, &mut cache)).unwrap();
        for result in settled(run_window::<Shared, _>(&["select 5", "select 6"], &pipelined, &mut cache)) {
            result.unwrap().unwrap();
        }
        assert_eq!((counting.queries, pipelined.0.lock().unwrap().queries), (1, 0));
        let reads = read();
        assert_eq!(reads.len(), 6 * 2);
        assert!(reads.iter().all(|&at| Some(at) == kept(&cache)));
        // Given fresh to each statement of a window that asked for it.
        let mut fresh = AnswerCache::until_cleared();
        for result in settled(run_window::<Shared, _>(&["select 7", "select 8"], &pipelined, &mut fresh)) {
            result.unwrap().unwrap();
        }
        let reads = read();
        assert_eq!(reads.len(), 4);
        assert!(reads.iter().all(|&at| Some(at) == kept(&fresh)));
    }

    /// How many readings of a version's rows were made ([`Count`]).
    static READINGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// How many rows an answer has, counting each reading made.
    struct Count(usize);

    impl crate::api::Reading for Count {
        fn read(rows: Result<&[Vec<Value>], &DbError>) -> Count {
            READINGS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Count(rows.map_or(0, <[_]>::len))
        }
    }

    /// Whether an answer has rows, a reading of another type than [`Count`].
    struct HasRows(bool);

    impl crate::api::Reading for HasRows {
        fn read(rows: Result<&[Vec<Value>], &DbError>) -> HasRows {
            HasRows(rows.is_ok())
        }
    }

    /// A database that reads how many rows the server's version has, in every round, as [`Shared`]
    /// reads the rows themselves.
    struct Reads;

    impl Database for Reads {
        const DIALECT: Dialect = Dialect::Postgres;
        const FINGERPRINT: &'static str = "reading";
        type Describe = String;

        fn analyze(sql: &str, host: &Host<'_, String>) -> Lazy<Analysis> {
            assert_eq!(host.read::<Count>("select version()", vec![], Scope::Session)?.0, 1);
            host.describe(sql)?.unwrap();
            Some(crate::analysis::bare_of(sql, Dialect::Postgres, Vec::new()))
        }
    }

    #[test]
    fn a_reading_of_an_answer_is_made_once_for_every_round_and_statement_that_shares_it() {
        let readings = || READINGS.load(std::sync::atomic::Ordering::SeqCst);
        let (mut counting, mut cache) = (Counting::default(), AnswerCache::until_cleared());
        run::<Reads, _>("select 1", &mut counting, &mut cache).unwrap();
        run::<Reads, _>("select 2", &mut counting, &mut cache).unwrap();
        assert_eq!(readings(), 1);
        // An answer asked again is read again.
        cache.clear();
        run::<Reads, _>("select 3", &mut counting, &mut cache).unwrap();
        assert_eq!((readings(), counting.queries), (2, 2));
        // A refusal reads as itself, and a reading of another type than the one the rows keep as its own.
        let refused = DbError { message: "permission denied".into(), code: Some("42501".into()), position: None };
        let answers: Answers<String> = Answers::from([("query:select version()|[]".to_string(), Answer::Error { error: refused }), ("query:show setting|[]".to_string(), Answer::Rows { rows: vec![vec![json!("on")]].into() })]);
        let host = Host::new(&answers);
        for _ in 0..2 {
            assert_eq!(host.read::<Count>("select version()", vec![], Scope::Session).map(|read| read.0), Some(0));
            assert_eq!(host.read::<Count>("show setting", vec![], Scope::Session).map(|read| read.0), Some(1));
            assert_eq!(host.read::<HasRows>("show setting", vec![], Scope::Session).map(|read| read.0), Some(true));
        }
    }

    #[test]
    fn a_window_of_requests_for_the_columns_alone_reads_none_of_the_facts_and_changes_no_analysis_after_it() {
        let sql = ["select * from t", "select * from u", "select * from t where id = 1"];
        // The columns alone: each statement's describe, and none of the facts its analysis reads.
        let (host, mut cache) = (Pipelined::default(), AnswerCache::until_cleared());
        let columns = settled(columns_window::<Facts, _>(&sql, &host, &mut cache));
        let asked = host.0.lock().unwrap();
        assert_eq!((asked.describes, asked.queries), (3, 0));
        drop(asked);
        for (slot, text) in columns.into_iter().zip(sql) {
            let alone = ready(columns_async::<Facts, _>(text, &mut Counting::default(), &mut AnswerCache::until_cleared())).unwrap();
            let slot = slot.unwrap().unwrap();
            assert_eq!((serde_json::to_value(&slot.columns).unwrap(), serde_json::to_value(&slot.diagnostics).unwrap()), (serde_json::to_value(&alone.columns).unwrap(), serde_json::to_value(&alone.diagnostics).unwrap()));
        }
        // The analyses whole, after them on the same cache, as each alone on a cache of its own.
        let analyses = settled(run_window::<Facts, _>(&sql, &host, &mut cache));
        for (slot, text) in analyses.into_iter().zip(sql) {
            let alone = ready(run_async::<Facts, _>(text, &mut Counting::default(), &mut AnswerCache::until_cleared())).unwrap();
            assert_eq!(serde_json::to_value(slot.unwrap().unwrap()).unwrap(), serde_json::to_value(alone).unwrap(), "{text}");
        }
    }
}
