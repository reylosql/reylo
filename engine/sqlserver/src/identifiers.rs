//! Which of a batch's names SQL Server reads as one identifier. A name in a table's place binds to
//! a WITH query or a write's alias where the catalog's collation compares the two equal, and that
//! collation decides case, accents, width, the spaces after a name and the characters it ignores:
//! under most, the WITH query `[customers ]` is what `customers` names, and under a case-sensitive
//! one `Customers` is not `customers`. The engine decides none of that itself. Two names it reads
//! spelled alike are one identifier; any other pair a binding turns on, the server ranks under
//! `catalog_default`, all of a batch's in one query ([`RANKED`]), and a pair it has no rank for is
//! one the engine cannot tell apart.

use crate::api::Scope;
use crate::host::{Host, Lazy};
use serde_json::{json, Value};
use sqlparser::ast::Statement;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};

/// The most spellings one query ranks: past them, no pair is known.
const MOST: usize = 256;

/// The query that ranks `n` spellings, `@P1` to `@Pn`, under the catalog's collation: one row per
/// spelling, its number and its rank, two spellings the collation compares equal ranked alike. A
/// table value constructor, which every compatibility level reads, where `openjson` needs 130.
pub fn ranked(n: usize) -> String {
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
#[derive(Debug, Default)]
pub struct Identifiers {
    /// Each spelling's rank under the catalog's collation, once the server was asked: none for a
    /// spelling it did not rank, past [`MOST`] or where it refused.
    ranks: Option<HashMap<String, i64>>,
    /// The spellings a comparison needed and found no rank for, before the server was asked.
    asked: RefCell<BTreeSet<String>>,
}

impl Identifiers {
    /// How the catalog compares the identifiers of `statements`: the batch read once with spellings
    /// alone, and every pair that read needed and could not tell, ranked by the server.
    pub fn of(statements: &[Statement], host: &Host) -> Lazy<Identifiers> {
        let spelled = Identifiers::default();
        let _ = crate::reads::read(statements, &spelled);
        let asked: Vec<String> = spelled.asked.into_inner().into_iter().collect();
        let ranks = if asked.is_empty() || asked.len() > MOST {
            HashMap::new()
        } else {
            match host.query(&ranked(asked.len()), asked.iter().map(|s| json!(s)).collect(), Scope::Statement)? {
                Ok(rows) => ranks(&rows, &asked).unwrap_or_default(),
                Err(_) => HashMap::new(),
            }
        };
        Some(Identifiers { ranks: Some(ranks), asked: RefCell::default() })
    }

    /// Whether `a` and `b`, each a name as the statement spells it inside its quotes, are one
    /// identifier.
    pub fn same(&self, a: &str, b: &str) -> Same {
        if a == b {
            return Same::Yes;
        }
        match &self.ranks {
            Some(ranks) => match (ranks.get(a), ranks.get(b)) {
                (Some(x), Some(y)) if x == y => Same::Yes,
                (Some(_), Some(_)) => Same::No,
                _ => Same::Unknown,
            },
            None => {
                let mut asked = self.asked.borrow_mut();
                asked.insert(a.to_string());
                asked.insert(b.to_string());
                Same::Unknown
            }
        }
    }
}

/// Each spelling's rank, where the rows hold one for each of `spellings` and nothing else.
fn ranks(rows: &[Vec<Value>], spellings: &[String]) -> Option<HashMap<String, i64>> {
    let int = |v: Option<&Value>| v.and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()));
    if rows.len() != spellings.len() {
        return None;
    }
    let mut out = HashMap::new();
    for row in rows {
        let slot = usize::try_from(int(row.first())?).ok()?.checked_sub(1)?;
        if out.insert(spellings.get(slot)?.clone(), int(row.get(1))?).is_some() {
            return None;
        }
    }
    Some(out)
}

/// How the catalog compares `statements`' identifiers where its collation compares two equal when
/// `key` gives them one key: [`Identifiers::of`], its rank query answered so.
#[cfg(test)]
pub(crate) fn compared_by(statements: &[Statement], key: impl Fn(&str) -> String) -> Identifiers {
    use crate::api::{Answer, Answers, Need};
    let mut answers = Answers::new();
    for _ in 0..3 {
        let host = Host::new(&answers);
        if let Some(identifiers) = Identifiers::of(statements, &host) {
            return identifiers;
        }
        for need in host.needs() {
            if let Need::Query { id, params, .. } = need {
                let keys: Vec<String> = params.iter().map(|p| key(p.as_str().unwrap_or_default())).collect();
                let mut order = keys.clone();
                order.sort();
                order.dedup();
                let rows = keys.iter().enumerate().map(|(i, k)| vec![json!(i + 1), json!(order.binary_search(k).unwrap_or(0) + 1)]).collect();
                answers.insert(id, Answer::Rows { rows });
            }
        }
    }
    panic!("the identifiers took more than one round");
}

/// A case-insensitive collation's key, which pads with spaces: `Users ` is `users`.
#[cfg(test)]
pub(crate) fn insensitive(spelling: &str) -> String {
    spelling.trim_end_matches(' ').to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(pairs: &[(&str, i64)]) -> Identifiers {
        Identifiers { ranks: Some(pairs.iter().map(|(s, r)| (s.to_string(), *r)).collect()), asked: RefCell::default() }
    }

    #[test]
    fn a_spelling_is_itself_and_any_other_pair_waits_on_the_server() {
        let spelled = Identifiers::default();
        assert_eq!(spelled.same("customers", "customers"), Same::Yes);
        assert_eq!(spelled.same("customers ", "customers"), Same::Unknown);
        assert_eq!(spelled.same("x", "y"), Same::Unknown);
        assert_eq!(spelled.asked.borrow().iter().cloned().collect::<Vec<_>>(), ["customers", "customers ", "x", "y"]);
        let ranked = answered(&[("customers", 1), ("customers ", 1), ("CUSTOMERS", 2)]);
        assert_eq!((ranked.same("customers ", "customers"), ranked.same("CUSTOMERS", "customers"), ranked.same("x", "customers")), (Same::Yes, Same::No, Same::Unknown));
        // Once asked, nothing more is recorded.
        assert!(ranked.asked.borrow().is_empty());
    }

    #[test]
    fn ranks_count_only_a_whole_answer() {
        let spellings = ["a".to_string(), "b".into()];
        assert_eq!(ranks(&[vec![json!(1), json!(1)], vec![json!(2), json!("1")]], &spellings), Some(HashMap::from([("a".to_string(), 1), ("b".to_string(), 1)])));
        // A row missing, a slot twice, a slot out of range or a rank that is no number.
        for rows in [vec![vec![json!(1), json!(1)]], vec![vec![json!(1), json!(1)], vec![json!(1), json!(2)]], vec![vec![json!(1), json!(1)], vec![json!(3), json!(2)]], vec![vec![json!(1), json!(1)], vec![json!(2), json!(null)]]] {
            assert_eq!(ranks(&rows, &spellings), None, "{rows:?}");
        }
        assert_eq!(ranked(2), "select slot, dense_rank() over (order by spelling collate catalog_default) from (values (1, @P1), (2, @P2)) as q (slot, spelling)");
    }
}
