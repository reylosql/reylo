//! Which of a batch's names SQL Server reads as one identifier. A name in a table's place binds to
//! a WITH query or a write's alias where the catalog's collation compares the two equal, and that
//! collation decides case, accents, width, the spaces after a name and the characters it ignores:
//! under most, the WITH query `[customers ]` is what `customers` names, and under a case-sensitive
//! one `Customers` is not `customers`. The engine decides none of that itself. Two names it reads
//! spelled alike are one identifier; any other pair a binding turns on, the server ranks under
//! `catalog_default`, all of a batch's in one query ([`ranked`]), and a pair it has no rank for is
//! one the engine cannot tell apart.

use crate::api::Scope;
use crate::host::{Host, Lazy};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};

/// The most spellings one query ranks, which keeps it small: a batch that needs more has no pair
/// known.
const MOST: usize = 256;

/// The query that ranks `n` spellings, `@P1` to `@Pn`, under the catalog's collation: one row per
/// spelling, its number and its rank, two spellings the collation compares equal ranked alike. A
/// table value constructor, which every compatibility level reads, where `openjson` needs 130.
pub(crate) fn ranked(n: usize) -> String {
    let rows: Vec<String> = (1..=n).map(|i| format!("({i}, @P{i})")).collect();
    format!("select slot, dense_rank() over (order by spelling collate catalog_default) from (values {}) as q (slot, spelling)", rows.join(", "))
}

/// Whether two identifiers are one as the catalog compares them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Same {
    Yes,
    No,
    /// The server was not asked, or did not answer.
    Unknown,
}

/// How the catalog compares a batch's identifiers.
#[derive(Debug)]
pub enum Identifiers {
    /// Spelling alone, before the server is asked: each spelling a comparison needed and could not
    /// tell is kept, to be asked.
    Spelled(RefCell<BTreeSet<String>>),
    /// Each spelling's rank under the catalog's collation, as the server answered: none where it
    /// refused, or the batch needed more than [`MOST`].
    Ranked(HashMap<String, i64>),
}

impl Default for Identifiers {
    fn default() -> Identifiers {
        Identifiers::Spelled(RefCell::default())
    }
}

impl Identifiers {
    /// Whether `a` and `b`, each a name as the statement spells it inside its quotes, are one
    /// identifier.
    pub fn same(&self, a: &str, b: &str) -> Same {
        if a == b {
            return Same::Yes;
        }
        match self {
            Identifiers::Ranked(ranks) => match (ranks.get(a), ranks.get(b)) {
                (Some(x), Some(y)) if x == y => Same::Yes,
                (Some(_), Some(_)) => Same::No,
                _ => Same::Unknown,
            },
            Identifiers::Spelled(asked) => {
                let mut asked = asked.borrow_mut();
                asked.insert(a.to_string());
                asked.insert(b.to_string());
                Same::Unknown
            }
        }
    }

    /// The spellings comparisons needed and could not tell by spelling, in order.
    pub fn asked(self) -> Vec<String> {
        match self {
            Identifiers::Spelled(asked) => asked.into_inner().into_iter().collect(),
            Identifiers::Ranked(_) => Vec::new(),
        }
    }

    /// The catalog's comparison of `spellings`, as the server ranks them.
    pub fn ranked_by(spellings: &[String], host: &Host) -> Lazy<Identifiers> {
        if spellings.len() > MOST {
            return Some(Identifiers::Ranked(HashMap::new()));
        }
        let ranks = match host.query(&ranked(spellings.len()), spellings.iter().map(|s| json!(s)).collect(), Scope::Statement)? {
            Ok(rows) => {
                let int = |v: Option<&Value>| v.and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()));
                rows.iter().filter_map(|row| Some((spellings.get(usize::try_from(int(row.first())?).ok()?.checked_sub(1)?)?.clone(), int(row.get(1))?))).collect()
            }
            Err(_) => HashMap::new(),
        };
        Some(Identifiers::Ranked(ranks))
    }
}

/// The rows a collation that compares two spellings equal where `key` gives them one key ranks the
/// parameters `params` with, as [`ranked`]'s.
#[cfg(test)]
pub(crate) fn ranks_by(params: &[Value], key: &dyn Fn(&str) -> String) -> Vec<Vec<Value>> {
    let keys: Vec<String> = params.iter().map(|p| key(p.as_str().unwrap_or_default())).collect();
    let mut order = keys.clone();
    order.sort();
    order.dedup();
    keys.iter().enumerate().map(|(i, k)| vec![json!(i + 1), json!(order.binary_search(k).unwrap_or(0) + 1)]).collect()
}

/// A case-insensitive collation's key, which pads with spaces: `Users ` is `users`.
#[cfg(test)]
pub(crate) fn insensitive(spelling: &str) -> String {
    spelling.trim_end_matches(' ').to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Answer, Answers, Need};

    #[test]
    fn a_spelling_is_itself_and_any_other_pair_waits_on_the_server() {
        let spelled = Identifiers::default();
        assert_eq!(spelled.same("customers", "customers"), Same::Yes);
        assert_eq!(spelled.same("customers ", "customers"), Same::Unknown);
        assert_eq!(spelled.same("x", "y"), Same::Unknown);
        assert_eq!(spelled.asked(), ["customers", "customers ", "x", "y"]);
        let spellings = ["CUSTOMERS".to_string(), "customers".into(), "customers ".into()];
        let mut answers = Answers::new();
        let host = Host::new(&answers);
        assert!(Identifiers::ranked_by(&spellings, &host).is_none());
        for need in host.needs() {
            if let Need::Query { id, sql, params, .. } = need {
                assert_eq!(sql, ranked(3));
                answers.insert(id, Answer::Rows { rows: ranks_by(&params, &|s| s.trim_end_matches(' ').to_string()).into() });
            }
        }
        let ranked = Identifiers::ranked_by(&spellings, &Host::new(&answers)).unwrap();
        assert_eq!((ranked.same("customers ", "customers"), ranked.same("CUSTOMERS", "customers"), ranked.same("x", "customers")), (Same::Yes, Same::No, Same::Unknown));
    }

    #[test]
    fn a_ranking_the_server_refused_or_too_long_tells_nothing() {
        let spellings = ["a".to_string(), "A".into()];
        let mut answers = Answers::new();
        let host = Host::new(&answers);
        let _ = Identifiers::ranked_by(&spellings, &host);
        for need in host.needs() {
            if let Need::Query { id, .. } = need {
                answers.insert(id, Answer::Error { error: crate::api::DbError { message: "no".into(), code: None, position: None } });
            }
        }
        assert_eq!(Identifiers::ranked_by(&spellings, &Host::new(&answers)).unwrap().same("a", "A"), Same::Unknown);
        let many: Vec<String> = (0..=MOST).map(|i| format!("t{i}")).collect();
        let host = Host::new(&answers);
        assert_eq!(Identifiers::ranked_by(&many, &host).unwrap().same("t1", "t2"), Same::Unknown);
        assert!(host.needs().is_empty());
    }
}
