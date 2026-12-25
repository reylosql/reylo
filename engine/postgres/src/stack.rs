//! Postgres's parser on the engine's stack ([`reylo_engine_core::stack`]), and how deeply a statement it
//! parses may nest for the engine to read it.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

pub use syntax::postgres::ParseResult as Parsed;
pub use reylo_engine_core::stack::{host, nested, run, MAX_DEPTH, STACK_BYTES};

/// An owned copy of the tree of `sql`, for a caller that changes it or takes it apart, and for a
/// host that reads the tree itself: a copy of the one the engine's own passes share, which costs a
/// fraction of the parse.
pub fn parse(sql: &str) -> syntax::postgres::Result<Parsed> {
    view(sql).map(|tree| tree.parsed.clone())
}

/// Parse `sql`, on the engine's stack, with its row comparisons read as the scalar comparisons
/// Postgres makes of them ([`crate::row_comparisons`]) and a column named with its table's schema by
/// the table's name alone ([`crate::qualified_names`]). Every parse of the engine and of a host
/// that reads the tree itself comes through here: the reading of the tree is the deepest recursion
/// of an analysis, and a caller that is not on the engine's stack (a helper on a tokio worker) gets the
/// room for it all the same. The tree comes back to the caller, whose own walks over it take far
/// less stack per level.
///
/// An analysis reads one statement, and each probe of it, many times over, and a host replays it
/// round after round, so the trees of the last statements read are kept by their text, each with
/// its JSON once a reader asks for it ([`Tree::json`]), and every reader of the same text shares
/// them; [`parse`] copies one out.
pub(crate) fn view(sql: &str) -> syntax::postgres::Result<Rc<Tree>> {
    let kept = TREES.with(|kept| {
        let mut kept = kept.borrow_mut();
        let at = kept.iter().rposition(|(text, _)| text == sql)?;
        // The tree read last goes last, so that a statement an analysis keeps coming back to
        // outlasts the probes it reads in between.
        let entry = kept.remove(at);
        let tree = entry.1.clone();
        kept.push(entry);
        Some(tree)
    });
    if let Some(tree) = kept {
        return Ok(tree);
    }
    let rewrite = |list: &syntax::postgres::nodes::V| {
        crate::row_comparisons::expand(list);
        crate::qualified_names::shorten(list);
    };
    let parsed = run(|| syntax::postgres::parse_at_most_with(sql, MAX_DEPTH as u32, rewrite).map(|protobuf| Parsed { protobuf }))?;
    let tree = Rc::new(Tree { parsed, json: OnceCell::new(), edits: OnceCell::new() });
    TREES.with(|kept| {
        let mut kept = kept.borrow_mut();
        kept.push((sql.to_string(), tree.clone()));
        let mut bytes: usize = kept.iter().map(|(text, _)| text.len()).sum();
        while kept.len() > KEPT || (bytes > KEPT_BYTES && kept.len() > KEPT_LAST) {
            bytes -= kept.remove(0).0.len();
        }
    });
    Ok(tree)
}

/// A statement's tree as [`view`] shares it, and the tree as JSON, made when a reader first asks.
pub(crate) struct Tree {
    parsed: Parsed,
    json: OnceCell<serde_json::Value>,
    /// Whether it holds an edit of an object ([`crate::jsonshape::holds_edit`]), read once, since every
    /// round of an analysis asks.
    pub(crate) edits: OnceCell<bool>,
}

impl std::ops::Deref for Tree {
    type Target = Parsed;

    fn deref(&self) -> &Parsed {
        &self.parsed
    }
}

/// The JSON is freed without recursing into it: the cache frees a tree wherever a later read
/// evicts it, which may be deep in another statement's walk, and the JSON nests several levels for
/// each of the tree's. The tree itself is freed as the copies [`parse`] returns are.
impl Drop for Tree {
    fn drop(&mut self) {
        let mut pending: Vec<serde_json::Value> = self.json.take().into_iter().collect();
        while let Some(value) = pending.pop() {
            match value {
                serde_json::Value::Array(items) => pending.extend(items),
                serde_json::Value::Object(map) => pending.extend(map.into_iter().map(|(_, value)| value)),
                _ => {}
            }
        }
    }
}

impl Tree {
    /// The tree as JSON, as `serde_json::to_value` writes it, for the passes that walk it so: made
    /// once, and kept with the tree.
    pub(crate) fn json(&self) -> serde_json::Result<&serde_json::Value> {
        if let Some(json) = self.json.get() {
            return Ok(json);
        }
        let json = serde_json::to_value(&self.parsed.protobuf)?;
        Ok(self.json.get_or_init(|| json))
    }

    /// The first statement as [`Tree::json`] holds it: the object of its fields, inside the key that
    /// names its kind (`{"SelectStmt": {…}}`), as `serde_json::to_value` writes the statement itself.
    /// What a pass reads of the statement as JSON, taken from the tree's rather than written out again.
    pub(crate) fn statement_json(&self) -> Option<&serde_json::Value> {
        self.json().ok()?.pointer("/stmts/0/stmt/node")?.as_object()?.values().next()
    }
}

/// What `read` answers for `sql`, kept with the last answers by the text: a pure reading of a
/// statement, which an analysis asks for over and over ([`view`]).
pub(crate) fn kept<T: Clone + 'static>(answers: &'static std::thread::LocalKey<RefCell<Vec<(String, T)>>>, sql: &str, read: impl FnOnce() -> T) -> T {
    if let Some(answer) = answers.with(|kept| kept.borrow().iter().find(|(text, _)| text == sql).map(|(_, answer)| answer.clone())) {
        return answer;
    }
    let answer = read();
    answers.with(|kept| {
        let mut kept = kept.borrow_mut();
        if kept.len() >= KEPT {
            kept.remove(0);
        }
        kept.push((sql.to_string(), answer.clone()));
    });
    answer
}

/// How many trees [`view`] keeps, and how many answers [`kept`] keeps: more than the statements one
/// analysis parses, its probes and the expressions it reads alone included.
const KEPT: usize = 64;

/// How long the texts of the trees [`view`] keeps may be between them. A tree and its JSON take
/// hundreds of times the bytes of their text, so fewer trees of long statements are kept: the ones
/// read longest ago go first, and the last [`KEPT_LAST`] read stay whatever their length.
const KEPT_BYTES: usize = 32 << 10;

/// How many of the trees [`view`] read last it keeps however long their texts: the one just read
/// and the one read before it. So a statement longer than [`KEPT_BYTES`] stays parsed while an
/// analysis reads it again after each probe, and the trees of no more than two such texts are kept.
const KEPT_LAST: usize = 2;

thread_local! {
    static TREES: RefCell<Vec<(String, Rc<Tree>)>> = const { RefCell::new(Vec::new()) };
}

/// Print a tree back to SQL with the deparser, on the engine's stack, where every tree is read.
pub fn deparse(tree: &syntax::postgres::protobuf::ParseResult) -> syntax::postgres::Result<String> {
    run(|| syntax::postgres::deparse(tree, Default::default()))
}

/// The deepest statement of each shape that parses under [`MAX_DEPTH`].
#[cfg(test)]
pub(crate) const BOUNDS: &[(&str, usize)] = &[("sum", 496), ("concat", 496), ("and_or", 495), ("case", 493), ("coalesce", 495), ("json", 495), ("subquery", 164)];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyze::{analyze, AnalyzeError};

    /// On a thread with a small stack, as a host may call from, so that the engine's own stack is
    /// what carries the parse.
    fn on_small_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
        std::thread::scope(|s| std::thread::Builder::new().stack_size(256 << 10).spawn_scoped(s, f).unwrap().join().unwrap())
    }

    #[test]
    fn every_shape_parses_at_the_bound_and_none_one_level_past_it() {
        on_small_stack(|| {
            for &(shape, n) in BOUNDS {
                assert!(analyze(&nested(shape, n)).is_ok(), "{shape} at {n}");
                assert_eq!(analyze(&nested(shape, n + 1)).err(), Some(AnalyzeError::TooDeep), "{shape} at {}", n + 1);
            }
        });
        // Far past it the refusal is the same; and what does not nest is no deeper for being long.
        assert_eq!(analyze(&nested("sum", 100_000)).err(), Some(AnalyzeError::TooDeep));
        assert!(analyze(&nested("or", 10_000)).is_ok());
        assert!(analyze(&nested("parens", 5_000)).is_ok());
        assert!(AnalyzeError::TooDeep.to_string().contains("1000 levels of its parse tree"));
    }

    /// The lengths of the texts whose trees [`view`] keeps, the one read last last.
    fn kept_lengths() -> Vec<usize> {
        TREES.with(|kept| kept.borrow().iter().map(|(text, _)| text.len()).collect())
    }

    /// A statement `bytes` long, whatever `i` is below 1000, with one target however long it is.
    fn long(i: usize, bytes: usize) -> String {
        let text = format!("SELECT '' AS c{i:03}");
        format!("SELECT '{}' AS c{i:03}", "x".repeat(bytes - text.len()))
    }

    #[test]
    fn readers_of_a_text_share_its_tree_and_its_json_made_once_asked_and_a_parse_copies_it() {
        let sql = "SELECT a FROM t WHERE (a, b) = (1, 2)";
        let (one, two) = (view(sql).unwrap(), view(sql).unwrap());
        assert!(Rc::ptr_eq(&one, &two));
        assert!(one.json.get().is_none());
        assert!(std::ptr::eq(one.json().unwrap(), two.json().unwrap()));
        assert_eq!(one.json().unwrap(), &serde_json::to_value(&one.protobuf).unwrap());
        assert_eq!(parse(sql).unwrap(), one.parsed);
    }

    #[test]
    fn a_statement_that_does_not_parse_is_refused_each_time_and_kept_by_none() {
        TREES.with(|kept| kept.borrow_mut().clear());
        view("SELECT 1").unwrap();
        for _ in 0..2 {
            assert!(matches!(view("SELEC 1"), Err(syntax::postgres::Error::Parse(_))));
            assert_eq!(view(&nested("sum", 497)).err(), Some(syntax::postgres::Error::TooDeep));
        }
        assert_eq!(kept_lengths(), ["SELECT 1".len()]);
    }

    #[test]
    fn the_trees_kept_are_bounded_by_count_and_by_length() {
        TREES.with(|kept| kept.borrow_mut().clear());
        // Short texts: as many as the count allows.
        for i in 0..2 * KEPT {
            view(&long(i, 32)).unwrap();
        }
        assert_eq!(kept_lengths(), [32; KEPT]);
        // Longer ones: as many of the last as the bytes allow, a tenth of them each.
        let bytes = KEPT_BYTES / 10 + 1;
        assert!(KEPT_BYTES / bytes > KEPT_LAST);
        for i in 0..KEPT {
            view(&long(i, bytes)).unwrap();
        }
        assert_eq!(kept_lengths(), vec![bytes; KEPT_BYTES / bytes]);
        // Texts longer than the bytes: the last two, whatever their length.
        for i in 0..4 {
            view(&long(i, 2 * KEPT_BYTES)).unwrap();
        }
        assert_eq!(kept_lengths(), [2 * KEPT_BYTES; KEPT_LAST]);
    }

    #[test]
    fn a_tree_s_json_is_freed_however_deep_it_nests() {
        on_small_stack(|| {
            // Objects in arrays, as a tree's JSON nests: `{"node": {"AExpr": {"lexpr": …}}}`.
            let mut json = serde_json::Value::Null;
            for _ in 0..100_000 {
                let mut node = serde_json::Map::new();
                node.insert("node".into(), json);
                json = serde_json::Value::Array(vec![serde_json::Value::Object(node)]);
            }
            drop(Tree { parsed: parse("SELECT 1").unwrap(), json: OnceCell::from(json), edits: OnceCell::new() });
        });
    }

    #[test]
    fn a_statement_longer_than_the_bytes_is_parsed_once_while_its_probes_alternate_with_it() {
        TREES.with(|kept| kept.borrow_mut().clear());
        let statement = long(0, KEPT_BYTES + 1);
        let tree = view(&statement).unwrap();
        for round in 0..2 {
            for probe in 1..4 {
                view(&long(probe, KEPT_BYTES / 2 + round)).unwrap();
                assert!(Rc::ptr_eq(&tree, &view(&statement).unwrap()), "round {round}, probe {probe}");
            }
        }
        assert_eq!(kept_lengths(), [KEPT_BYTES / 2 + 1, KEPT_BYTES + 1]);
    }

    #[test]
    fn a_statement_past_the_bound_is_refused_where_its_tree_is_read() {
        let error = parse(&nested("sum", 497)).err();
        assert_eq!(error, Some(syntax::postgres::Error::TooDeep));
        assert!(error.unwrap().to_string().contains("parse tree is nested too deeply to read"));
        // A syntax error is one whatever it quotes.
        let quoted = crate::analyze::analyze("SELECT * FROM t WHERE x = 1 \"nested too deeply\"");
        assert!(matches!(quoted, Err(crate::analyze::AnalyzeError::Parse(_))), "{quoted:?}");
    }
}
