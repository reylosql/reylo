//! What a statement's analysis works out, kept for as long as the statement is analyzed.
//!
//! An analysis is replayed from its start in every round ([`crate::replay`]), and reads the
//! statement and each probe of it many times in one. What it reads of a text alone is the same every
//! time ([`kept`]), and so is what it settles from answers it has, since a replay's answers never
//! change ([`crate::host::Host::settled`]). A replay so holds one [`Readings`] for its rounds, and what
//! one round works out is there in the next. It ends with the replay, so nothing in it is ever out
//! of date.
//!
//! A long statement's probes are together many times its length, so what is kept of each is what was
//! read, never its tree.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// By the text it was worked out of, then by what was.
type Table = HashMap<String, Vec<(&'static str, Box<dyn Any + Send>)>>;

/// What one statement's replay has worked out.
#[derive(Default)]
pub struct Readings {
    /// Of a text alone, true of it in any replay.
    texts: Table,
    /// Of what the replay's answers say too, true in it alone.
    settled: Table,
}

thread_local! {
    /// The readings of the replay whose round runs on this thread; none outside a round, where
    /// everything is worked out each time.
    static KEPT: RefCell<Option<Readings>> = const { RefCell::new(None) };
}

impl Readings {
    /// Runs `round` with these readings, and what it works out added to them.
    pub(crate) fn during<T>(&mut self, round: impl FnOnce() -> T) -> T {
        /// Takes the readings back however the round ends, a panic a host catches included.
        struct Back<'k>(&'k mut Readings, Option<Readings>);
        impl Drop for Back<'_> {
            fn drop(&mut self) {
                *self.0 = KEPT.with(|kept| kept.replace(self.1.take())).unwrap_or_default();
            }
        }
        let around = KEPT.with(|kept| kept.replace(Some(std::mem::take(self))));
        let _back = Back(self, around);
        round()
    }

    /// These readings for another replay of the statement, whose answers may be others.
    pub(crate) fn of_texts(self) -> Readings {
        Readings { texts: self.texts, settled: Table::default() }
    }
}

/// What one name and one text hold: an answer for each `K` it was worked out beside.
type Found<K, T> = Vec<(K, Arc<T>)>;

fn find<K: PartialEq + 'static, T: 'static>(table: impl Fn(&Readings) -> &Table, name: &str, text: &str, beside: &K) -> Option<Arc<T>> {
    KEPT.with(|kept| {
        let kept = kept.borrow();
        let found = table(kept.as_ref()?).get(text)?.iter().find(|(of, _)| *of == name)?.1.downcast_ref::<Found<K, T>>()?;
        found.iter().find(|(k, _)| k == beside).map(|(_, answer)| answer.clone())
    })
}

fn keep<K: Clone + Send + 'static, T: Send + Sync + 'static>(table: impl Fn(&mut Readings) -> &mut Table, name: &'static str, text: &str, beside: &K, answer: &Arc<T>) {
    KEPT.with(|kept| {
        let Some(kept) = &mut *kept.borrow_mut() else { return };
        let table = table(kept);
        if !table.contains_key(text) {
            table.insert(text.to_string(), Vec::new());
        }
        let Some(readings) = table.get_mut(text) else { return };
        let at = readings.iter().position(|(of, _)| *of == name).unwrap_or_else(|| {
            readings.push((name, Box::<Found<K, T>>::default()));
            readings.len() - 1
        });
        if let Some(found) = readings[at].1.downcast_mut::<Found<K, T>>() {
            found.push((beside.clone(), answer.clone()));
        }
    });
}

/// What `read` reads of `text` alone, `reading` its name: made once in a statement's replay.
pub fn kept<T: Send + Sync + 'static>(reading: &'static str, text: &str, read: impl FnOnce() -> T) -> Arc<T> {
    once(|kept| &kept.texts, |kept| &mut kept.texts, reading, text, &(), read)
}

/// [`kept`] of a reading that turns on `beside` too, which one text is read beside few of: what the
/// answers so far say, as a rule.
pub fn kept_beside<K: PartialEq + Clone + Send + 'static, T: Send + Sync + 'static>(reading: &'static str, text: &str, beside: &K, read: impl FnOnce() -> T) -> Arc<T> {
    once(|kept| &kept.settled, |kept| &mut kept.settled, reading, text, beside, read)
}

fn once<K: PartialEq + Clone + Send + 'static, T: Send + Sync + 'static>(held: impl Fn(&Readings) -> &Table, holds: impl Fn(&mut Readings) -> &mut Table, reading: &'static str, text: &str, beside: &K, read: impl FnOnce() -> T) -> Arc<T> {
    if let Some(answer) = find(held, reading, text, beside) {
        return answer;
    }
    let answer = Arc::new(read());
    keep(holds, reading, text, beside, &answer);
    answer
}

/// What was settled in this replay under `settling` ([`crate::host::Host::settled`]).
pub(crate) fn settled<K: PartialEq + 'static, T: 'static>(settling: &str, text: &str, beside: &K) -> Option<Arc<T>> {
    find(|kept| &kept.settled, settling, text, beside)
}

/// Keeps `answer` as what is [`settled`].
pub(crate) fn settle<K: Clone + Send + 'static, T: Send + Sync + 'static>(settling: &'static str, text: &str, beside: &K, answer: &Arc<T>) {
    keep(|kept| &mut kept.settled, settling, text, beside, answer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_is_made_once_in_a_replay_and_again_in_another() {
        let made = std::cell::Cell::new(0);
        let read = |text: &str| *kept("length", text, || {
            made.set(made.get() + 1);
            text.len()
        });
        let mut one = Readings::default();
        for _ in 0..2 {
            assert_eq!(one.during(|| (read("a"), read("bc"), read("a"))), (1, 2, 1));
        }
        assert_eq!(made.get(), 2);
        assert_eq!(Readings::default().during(|| read("a")), 1);
        assert_eq!(made.get(), 3);
        // Outside a round nothing is kept.
        assert_eq!((read("a"), read("a"), made.get()), (1, 1, 5));
    }

    #[test]
    fn a_reading_beside_another_fact_is_another_reading() {
        let made = std::cell::Cell::new(0);
        let read = |beside: u32| *kept_beside("sum", "a", &beside, || {
            made.set(made.get() + 1);
            beside + 1
        });
        assert_eq!(Readings::default().during(|| (read(1), read(2), read(1), made.get())), (2, 3, 2, 2));
    }

    #[test]
    fn a_round_that_panics_leaves_what_was_read() {
        let made = std::cell::Cell::new(0);
        let read = || *kept("one", "a", || {
            made.set(made.get() + 1);
            1
        });
        let mut one = Readings::default();
        let round = std::panic::AssertUnwindSafe(|| one.during(|| {
            read();
            panic!("a round");
        }));
        assert!(std::panic::catch_unwind(round).is_err());
        assert_eq!((one.during(read), made.get()), (1, 1));
        KEPT.with(|kept| assert!(kept.borrow().is_none()));
    }
}
