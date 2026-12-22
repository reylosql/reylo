//! The columns a table's CHECKs hold to a value in the rows a statement reads: the part of the rule
//! every database shares.
//!
//! A row of a table passes each CHECK its database enforces for it, which a CHECK does where it is
//! TRUE or NULL. One whose top level is a disjunction `B1 OR … OR col IS NOT NULL` therefore holds
//! `col` to a value in every row where each other branch is FALSE: the last branch must then pass,
//! and `IS NOT NULL` is never NULL. A branch that holds `col IS NOT NULL` among its conjuncts does
//! the same, since it is FALSE wherever the column is NULL, and a branch is FALSE where one of its
//! conjuncts is. Each conjunct of a CHECK's top-level AND is a CHECK of its own, since an AND is
//! FALSE wherever one of its sides is. A database's engine reads its CHECKs, as its server prints
//! them, into such branches of conjuncts, and says which conjuncts the statement's own facts about
//! the row make FALSE; nothing here evaluates an expression.

/// A conjunct of a CHECK's branch, as a database's engine reads it.
pub trait Conjunct {
    /// The column a conjunct `col IS NOT NULL` tests.
    fn holds(&self) -> Option<&str>;
}

/// A column a CHECK holds to a value, with what proved each other branch FALSE, and whether any
/// branch needed proving: a CHECK of `col IS NOT NULL` alone holds in every row of the table, but
/// not in the row of NULLs an outer join adds, which no fact about the table's own row passed.
#[derive(Debug, Clone, PartialEq)]
pub struct Held<P> {
    pub column: String,
    pub proofs: Vec<P>,
    pub factual: bool,
}

/// The columns one CHECK, given as its branches of conjuncts, holds to a value in a row where
/// `falsified` proves a conjunct FALSE, with the proof it gives.
pub fn held<C: Conjunct, P: Clone>(branches: &[Vec<C>], falsified: impl Fn(&C) -> Option<P>) -> Vec<Held<P>> {
    let mut out = Vec::new();
    for (at, branch) in branches.iter().enumerate() {
        let columns: Vec<&str> = branch.iter().filter_map(Conjunct::holds).collect();
        if columns.is_empty() {
            continue;
        }
        let proofs: Option<Vec<P>> = branches.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, other)| other.iter().find_map(&falsified)).collect();
        let Some(proofs) = proofs else { continue };
        for column in columns {
            out.push(Held { column: column.to_string(), proofs: proofs.clone(), factual: branches.len() > 1 });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    enum Atom {
        Holds(&'static str),
        Other(bool),
    }

    impl Conjunct for Atom {
        fn holds(&self) -> Option<&str> {
            match self {
                Atom::Holds(column) => Some(column),
                Atom::Other(_) => None,
            }
        }
    }

    fn found(branches: &[Vec<Atom>]) -> Vec<(String, bool)> {
        held(branches, |atom| matches!(atom, Atom::Other(true)).then_some(())).into_iter().map(|h| (h.column, h.factual)).collect()
    }

    #[test]
    fn a_column_is_held_where_every_other_branch_is_false() {
        // `B OR col IS NOT NULL`, with B proved FALSE and then not.
        assert_eq!(found(&[vec![Atom::Other(true)], vec![Atom::Holds("name")]]), [("name".to_string(), true)]);
        assert_eq!(found(&[vec![Atom::Other(false)], vec![Atom::Holds("name")]]), []);
        // A branch is FALSE where one of its conjuncts is.
        assert_eq!(found(&[vec![Atom::Other(false), Atom::Other(true)], vec![Atom::Holds("name")]]), [("name".to_string(), true)]);
        // `col IS NOT NULL` alone needs no fact, and among a branch's conjuncts holds as alone.
        assert_eq!(found(&[vec![Atom::Holds("nick")]]), [("nick".to_string(), false)]);
        assert_eq!(found(&[vec![Atom::Other(true)], vec![Atom::Other(false), Atom::Holds("a"), Atom::Holds("b")]]), [("a".to_string(), true), ("b".to_string(), true)]);
    }
}
