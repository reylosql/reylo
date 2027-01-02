//! The analyses of a run's statements, for `reylo run` and `reylo generate`: from `reylo/.cache/`
//! where the schema is the one they were made under, else from the database, and then kept there.
//!
//! The statements the cache doesn't hold are analyzed together ([`Window`]), and everything a run reads
//! is held to one reading of the schema before it and one after ([`Reading::stands`]): a read of it
//! for each statement would cost a distant database more than the analyses do. The entries are the type check's and the built-in generators'
//! ([`crate::generate`]), so each finds what another kept.

use crate::analyze::{checked, descriptor, Lease, Session, Target, Window};
use crate::generate::{entry_file, ANALYSES};
use crate::typescript::UNTYPED;
use reylo_build::generate::{cacheable, forget_entry, matching, read_entry, write_entry};
use reylo_engine::{Failure, Schema};
use reylo_engine_core::api::Analysis;
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::types::{DialectVersion, StatementDescriptor};
use reylo_migrate::terminal::Stream;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// One statement read: its descriptor, and its analysis where the engine made one.
pub(crate) type Read = (StatementDescriptor, Option<Analysis>);

/// The statements of a run, read under one schema: that `schema`, and what is to be kept by it once
/// it is known not to have moved meanwhile ([`Reading::keep`]).
pub(crate) struct Reading {
    pub reads: Vec<Read>,
    schema: Option<Schema>,
    fresh: Vec<Fresh>,
    /// Whether a ClickHouse replica answered from another schema than that.
    astray: bool,
}

/// An analysis the cache didn't hold: its entry, and what that held.
struct Fresh {
    file: PathBuf,
    entry: Option<Value>,
    analysis: Value,
    /// Whether the engine could not type a parameter of it, whose entry goes.
    refused: bool,
}

/// Reads each statement of `target`, all of one database, whose `session` this is, in their order;
/// or the failure no later statement can be read past, with the place of the statement it was met in.
pub(crate) async fn read(session: &mut Session, target: &mut Target, cache: &Path, version: &DialectVersion) -> Result<Reading, (usize, Failure)> {
    let schema = schema_of(session).await.map_err(|failure| (0, failure))?;
    let Some(first) = target.inputs.first() else { return Ok(Reading { reads: Vec::new(), schema, fresh: Vec::new(), astray: false }) };
    let database = target.database(first);
    let dialect = database.dialect;
    let mut reads: Vec<Option<Read>> = Vec::with_capacity(target.inputs.len());
    // The place of each statement the cache doesn't hold, with its entry.
    let mut missing: Vec<(usize, PathBuf, Option<Value>)> = Vec::new();
    for (at, input) in target.inputs.iter().enumerate() {
        let file = entry_file(cache, database, &input.sql);
        let entry = read_entry(&file);
        let kept = schema.as_ref().and_then(|schema| matching(Some(&file), entry.as_ref(), dialect, &schema.fingerprint)).and_then(loaded);
        reads.push(kept.map(|analysis| (descriptor(&input.sql, &analysis, version.clone(), dialect, Some(&database.project)), Some(analysis))));
        if reads[at].is_none() {
            missing.push((at, file, entry));
        }
    }
    let held: Vec<usize> = (0..reads.len()).filter(|&at| reads[at].is_some()).collect();
    let (mut fresh, mut astray) = (Vec::new(), false);
    if !missing.is_empty() {
        // The window reads a target's own statements, so it is given these alone for a while.
        let these = missing.iter().map(|(at, ..)| target.inputs[*at].clone()).collect();
        let every = std::mem::replace(&mut target.inputs, these);
        let analyzed = analyze(session, target, schema.as_ref(), version).await;
        target.inputs = every;
        let analyzed = analyzed.map_err(|(at, failure)| (missing[at].0, failure))?;
        for ((at, file, entry), (one, keep)) in missing.into_iter().zip(analyzed) {
            astray |= keep == Under::Another;
            if let Some(analysis) = one.1.as_ref().filter(|_| keep == Under::This) {
                let refused = analysis.diagnostics.iter().any(|d| UNTYPED.contains(&u64::from(d.code)));
                fresh.push(Fresh { file, entry, analysis: serde_json::to_value(analysis).unwrap_or(Value::Null), refused });
            }
            reads[at] = Some(one);
        }
    }
    let mut reads: Vec<Read> = reads.into_iter().map(|one| one.expect("each is held or was missing")).collect();
    plan(session, target, &mut reads, &held).await;
    Ok(Reading { reads, schema, fresh, astray })
}

impl Reading {
    /// Whether the schema is still the one the statements were read under, asked after everything
    /// that is to agree with them was read; and where it is, keeps what the cache lacked. A database
    /// that says nothing of its schema is taken at its word that nothing moved.
    pub(crate) async fn stands(&mut self, session: &mut Session, dialect: Dialect) -> Result<bool, Failure> {
        let Some(schema) = &self.schema else { return Ok(true) };
        let stands = !self.astray && schema_of(session).await?.as_ref() == Some(schema);
        if stands {
            for fresh in self.fresh.drain(..) {
                if fresh.refused {
                    forget_entry(&fresh.file, fresh.entry.as_ref());
                } else if cacheable(dialect, &fresh.analysis) {
                    write_entry(&fresh.file, fresh.entry.as_ref(), dialect, &schema.fingerprint, &fresh.analysis);
                }
            }
        }
        Ok(stands)
    }
}

/// A kept analysis, as the engine gave it but for what its JSON leaves out.
pub(crate) fn loaded(kept: Value) -> Option<Analysis> {
    let mut analysis: Analysis = serde_json::from_value(kept).ok()?;
    if let Some(capabilities) = &mut analysis.capabilities {
        capabilities.foreign_key_writes = analysis.foreign_key_writes;
    }
    Some(analysis)
}

/// Adds to each statement `held` in the cache the reads of its plan, which no entry keeps
/// ([`reylo_engine::scans::reads_all`]): a statement just analyzed has its own. Postgres alone says
/// what a plan's reads are held to. A plan that fails says nothing, and stops nothing, as for a
/// statement just analyzed.
async fn plan(session: &mut Session, target: &Target, reads: &mut [Read], held: &[usize]) {
    let Session::Postgres(session) = session else { return };
    let planned: Vec<usize> = held.iter().copied().filter(|&at| reads[at].1.as_ref().is_some_and(reylo_engine::scans::reads_all)).collect();
    if planned.is_empty() {
        return;
    }
    let statements: Vec<(&str, &Analysis)> = planned.iter().filter_map(|&at| Some((target.inputs[at].sql.as_str(), reads[at].1.as_ref()?))).collect();
    let Ok((found, locked)) = session.reads(&statements).await else { return };
    if locked {
        eprintln!("{}", Stream::Stderr.paint("dim", "» Another session holds a table locked, so what some queries read of their tables (capabilities.reads) is left out"));
    }
    for (at, found) in planned.into_iter().zip(found) {
        if let Some(capabilities) = &mut reads[at].0.capabilities {
            capabilities.reads = found;
        }
    }
}

/// The schema a statement was analyzed under, against the one it would be kept by.
#[derive(Clone, Copy, PartialEq)]
enum Under {
    This,
    /// Another replica's, which is behind or ahead.
    Another,
    /// One the servers say nothing of.
    Unknown,
}

/// The schema as the database has it now, or none where it won't say, as a role that can't read a
/// catalog is refused: the statements are then analyzed, and kept nowhere.
async fn schema_of(session: &mut Session) -> Result<Option<Schema>, Failure> {
    match session.schema(&mut Lease::default()).await {
        Ok(schema) => Ok(Some(schema)),
        Err(failure) if failure.unreachable() => Err(failure),
        Err(_) => Ok(None),
    }
}

/// Analyzes the statements of `target`, each with what its plan says, and the schema it was analyzed
/// under.
async fn analyze(session: &mut Session, target: &Target, schema: Option<&Schema>, version: &DialectVersion) -> Result<Vec<(Read, Under)>, (usize, Failure)> {
    let mut window = Window::default();
    let mut out = Vec::with_capacity(target.inputs.len());
    for (at, input) in target.inputs.iter().enumerate() {
        let database = target.database(input);
        let (one, keep) = match database.dialect {
            Dialect::Clickhouse => clickhouse(session, &input.sql, schema, version, &database.project).await,
            _ => window.check(session, target, at, version).await.map(|one| (one, Under::This)),
        }
        .map_err(|failure| (at, failure))?;
        let (mut described, mut analysis) = one;
        if let Some(analysis) = analysis.as_mut().filter(|a| a.diagnostics.is_empty()) {
            // A plan that fails says nothing, and stops nothing.
            if let Ok(planned) = window.scans(session, &input.sql, analysis).await {
                planned.note(analysis, database.dialect.title());
                if let Some(capabilities) = described.capabilities.as_mut().filter(|_| reylo_engine::scans::reads_all(analysis)) {
                    capabilities.reads = planned.reads;
                }
            }
        }
        out.push(((described, analysis), keep));
    }
    Ok(out)
}

/// A ClickHouse statement's analysis, and the schema of the replica that made it: a replica behind
/// the others is asked again.
async fn clickhouse(session: &mut Session, sql: &str, schema: Option<&Schema>, version: &DialectVersion, project: &reylo_engine::project::Project) -> Result<(Read, Under), Failure> {
    let label = schema.map(|schema| schema.fingerprint.as_str());
    let mut attempt = 1;
    loop {
        let (result, keep, again) = match session.analyze_for(sql, label, &mut Lease::default()).await {
            Ok((analysis, kept, after, again)) => {
                let under = match &after {
                    Some(after) if label.is_some_and(|label| label != after) => Under::Another,
                    _ if kept => Under::This,
                    _ => Under::Unknown,
                };
                (Ok(analysis), under, !kept && again)
            }
            Err(failure) => (Err(failure), Under::Unknown, false),
        };
        if again && attempt < ANALYSES {
            session.forget();
            attempt += 1;
            continue;
        }
        return checked(result, sql, version, Dialect::Clickhouse, project).map(|one| (one, keep));
    }
}
