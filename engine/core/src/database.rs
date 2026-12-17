//! The boundary between core and a database: what a database's crate implements so that
//! [`crate::api::call`] can serve its statements. The trait is used through static dispatch only:
//! each artifact instantiates `call::<D>` for exactly one `D`, and a native host that links several
//! databases picks one per request ([`crate::api::dialect_of`]).

use crate::api::{Analysis, Answers, Asks, Describe, Response};
use crate::dialect::Dialect;
use crate::errors::Errors;
use crate::host::{Host, Lazy};

pub trait Database {
    /// The name a request carries, and the placeholder rules the lexer applies.
    const DIALECT: Dialect;
    /// The sources this database's answers come from: core's and its own ([`crate::fingerprint`]).
    const FINGERPRINT: &'static str;
    /// What the host answers a `describe` need with.
    type Describe: Describe;

    /// The analysis of the statement as its author wrote it, from what the host has answered so
    /// far, or `None` with the missing needs recorded on `host`. An analysis it returns reads
    /// nothing through a lookup left unanswered (a prefetch drops what it asks for), so whether the
    /// host answered that lookup, as one that keeps answers may already have ([`crate::replay`]),
    /// changes nothing.
    fn analyze(sql: &str, host: &Host<'_, Self::Describe>) -> Lazy<Analysis>;

    /// The names each error the statement may raise can carry ([`crate::errors`]): `Some(None)`
    /// where the statement may run code the database does not define, or the database narrows none.
    fn errors(_analysis: &Analysis, _host: &Host<'_, Self::Describe>) -> Lazy<Option<Errors>> {
        Some(None)
    }

    /// Whether the engine finds nothing in the statement that could write, read once the rest of the analysis is
    /// settled: by default it is not.
    fn read_only(_analysis: &Analysis, _host: &Host<'_, Self::Describe>) -> Lazy<bool> {
        Some(false)
    }

    /// What running the statement may do, an upper bound ([`crate::types::Capabilities`]), read
    /// once the rest of the analysis is settled: by default nothing is said.
    fn capabilities(_analysis: &Analysis, _host: &Host<'_, Self::Describe>) -> Lazy<Option<crate::types::Capabilities>> {
        Some(None)
    }

    /// One request's round over what `host` answers: the analysis, and then what it reads once the
    /// rest is settled. Postgres overrides it to settle what a server-side extension offers first.
    fn round(sql: &str, host: &Host<'_, Self::Describe>) -> Response {
        match Self::analyze(sql, host) {
            Some(analysis) => with_facts::<Self>(analysis, host),
            None => Response::Need { needs: host.needs() },
        }
    }

    /// Answers that came back in a form of the database's own, put where the analysis looks for
    /// them. By default nothing; Postgres unpacks a `reylo.answer` bundle.
    fn unbundle(_answers: &mut Answers<Self::Describe>) {}
}

/// Whether a statement writes nothing, from its database's own rule and its capabilities.
/// Capabilities that name every table the statement touches are definite, and a statement they say
/// may write, lock or do anything past reading those tables is never read-only, whatever the rule
/// found. Where they can't name the tables they are only a bound, and the rule, which may know more
/// (a function labelled stable reads tables it doesn't name and writes none), decides.
pub fn read_only_by(rule: bool, capabilities: Option<&crate::types::Capabilities>) -> bool {
    rule && capabilities.is_none_or(|c| c.tables_unknown() || c.only_reads())
}

/// The analysis with the errors it may raise, whether it writes nothing and what it may do, read in
/// one more round ([`crate::errors`]); none of them for a request that asks for the columns alone
/// ([`Asks::Columns`]), which is answered with those.
pub fn with_facts<D: Database + ?Sized>(mut analysis: Analysis, host: &Host<'_, D::Describe>) -> Response {
    if host.asks() == Asks::Columns {
        return Response::Analysis { analysis };
    }
    let errors = if analysis.diagnostics.is_empty() { D::errors(&analysis, host) } else { Some(None) };
    match errors {
        Some(errors) => {
            analysis.errors = errors;
            match (D::read_only(&analysis, host), D::capabilities(&analysis, host)) {
                (Some(read_only), Some(capabilities)) => {
                    analysis.read_only = read_only_by(read_only, capabilities.as_ref());
                    analysis.capabilities = capabilities;
                    Response::Analysis { analysis }
                }
                _ => Response::Need { needs: host.needs() },
            }
        }
        None => Response::Need { needs: host.needs() },
    }
}

#[cfg(test)]
mod tests {
    use super::read_only_by;
    use crate::types::Capabilities;
    use serde_json::json;

    #[test]
    fn named_capabilities_overrule_the_rule_and_unknown_ones_leave_it() {
        let caps = |value: serde_json::Value| serde_json::from_value::<Capabilities>(value).unwrap();
        assert!(read_only_by(true, Some(&caps(json!({"tables": {"public.users": "read"}})))));
        assert!(!read_only_by(true, Some(&caps(json!({"tables": {"public.users": "write"}})))));
        assert!(!read_only_by(true, Some(&caps(json!({"tables": {"public.jobs": "readlock"}})))));
        assert!(!read_only_by(true, Some(&caps(json!({"tables": {}, "session": true})))));
        assert!(read_only_by(true, Some(&caps(json!({"tables": "unknown", "ddl": true, "session": true, "external": true})))));
        assert!(read_only_by(true, None));
        assert!(!read_only_by(false, Some(&caps(json!({"tables": {}})))));
        assert!(!read_only_by(false, None));
    }
}
