//! What a project's `migrate.exclude` names (engine/core's [`Exclude`]): the objects every read of a
//! database leaves out, as it leaves out a migration tool's history. A command runs inside [`scope`]
//! with the project's lists, and every read takes them from there: each query is written with them,
//! so that a target and its shadows read alike.

use crate::Dialect;
use reylo_engine_core::config::Exclude;
use std::sync::Arc;

tokio::task_local! {
    static CURRENT: Arc<Exclude>;
    static OWNED: Arc<Owned>;
}

/// The schemas of a Postgres database a project owns, on a command that reaches a database it may
/// share ([`owning`]): the schemas its migrations put their tables, views, types and routines in,
/// which its lock records ([`crate::lock::Lock::schemas`]). Every other schema, and what it holds, is
/// the database's, left out of every read as [`Exclude::schemas`] leaves one out. None is the whole
/// database, as a project with no lock, or one written before Reylo recorded its schemas, owns.
#[derive(Debug, Default)]
pub(crate) struct Owned {
    /// What the command's checks read: the schemas the database's last run left the project, which
    /// its stored fingerprint was read in, so that the two compare; the lock's, where no run has.
    pub check: Option<Vec<String>>,
    /// The lock's alone, which a run leaves the project: its fingerprint is read in them, and the
    /// history records them ([`crate::commands`]).
    pub store: Option<Vec<String>>,
    /// The checksum of the lock's first migration, which the project's history begins with.
    pub first: Option<String>,
    /// The project's history table, by its oid: the one whose first migration is the lock's first,
    /// wherever it is, which the command found as it began or made as it ran. Another project's
    /// history is never this one's, whatever schema it is in.
    pub history: std::sync::Mutex<Option<String>>,
    /// How the database began, read before the project's first migration where its history is made
    /// with that migration ([`crate::commands`]).
    pub began: std::sync::Mutex<Option<([bool; 2], Vec<String>)>>,
    /// What of other apps' depended on the project's as the command's first migration began, each by
    /// its catalog identity: what a later migration may never take away ([`crate::commands`]).
    pub watched: std::sync::Mutex<Option<std::collections::HashSet<String>>>,
}

impl Owned {
    /// Owning `schemas` alone, read and stored, with no history found yet.
    pub(crate) fn of(schemas: Vec<String>) -> Owned {
        Owned { check: Some(schemas.clone()), store: Some(schemas), ..Default::default() }
    }

    /// The project's history table's oid, where one is known.
    pub(crate) fn history(&self) -> Option<String> {
        self.history.lock().map(|h| h.clone()).unwrap_or_default()
    }

    /// The project's schemas as a migration's run sees them: those its last run left it and those its
    /// lock names. None where it owns the whole database.
    pub(crate) fn inside(&self) -> Option<Vec<String>> {
        let mut inside = self.check.clone()?;
        inside.extend(self.store.iter().flatten().cloned());
        inside.sort();
        inside.dedup();
        Some(inside)
    }

    /// Of `now`, each a key and what it is, those that were there as the command's first migration
    /// began, which the first call records.
    pub(crate) fn watched(&self, now: Vec<(String, String)>) -> Vec<(String, String)> {
        let Ok(mut watched) = self.watched.lock() else { return now };
        let start = watched.get_or_insert_with(|| now.iter().map(|(k, _)| k.clone()).collect());
        now.into_iter().filter(|(k, _)| start.contains(k)).collect()
    }

    /// Records `oid` as the project's history table.
    pub(crate) fn found(&self, oid: String) {
        if let Ok(mut h) = self.history.lock() {
            *h = Some(oid);
        }
    }
}

/// Runs `f` with `owned` as the schemas the project owns ([`Owned`]): every Postgres read it writes
/// reads `owned.check` alone, its target's and its shadows' alike.
pub(crate) async fn owning<F: std::future::Future>(owned: Owned, f: F) -> F::Output {
    OWNED.scope(Arc::new(owned), f).await
}

/// The schemas the running command owns: the whole database outside an [`owning`].
pub(crate) fn owned() -> Arc<Owned> {
    OWNED.try_with(Arc::clone).unwrap_or_default()
}

/// A condition that holds where the running command reads the whole database ([`owned`]), written
/// into the query, as the project's lists are ([`pg_named`]). Where it reads only the schemas a
/// project owns, what belongs to no schema (a foreign server and its wrapper, a user mapping, a
/// language, a transform, an access method) is the database's, as an extension outside them is: the
/// project's objects may need it, and its migrations make it where missing, but nothing of it is
/// compared or dropped.
pub(crate) fn pg_whole_database() -> String {
    if owned().check.is_none() { "true" } else { "false" }.to_string()
}

/// A condition that holds where the schema named by `nspname`, an expression, is none the running
/// command owns ([`owned`]): the database's, which every read leaves out.
pub(crate) fn pg_unowned(nspname: &str) -> String {
    match owned().check.as_deref() {
        None => "false".to_string(),
        Some([]) => "true".to_string(),
        Some(schemas) => format!("({nspname} not in ({}))", schemas.iter().map(|s| crate::db::literal(s)).collect::<Vec<_>>().join(", ")),
    }
}

/// A condition that holds, where the running command owns only some schemas, for the trigger `tg` (a
/// `pg_trigger` row) on a table of a platform's own schemas, `n` (its `pg_namespace` row), that is the
/// project's. No app owns the platform's tables (Supabase's `auth.users`), so a trigger on one is the
/// project's where the function it runs is, and, where the project owns `public`, the schema the
/// platform serves its app from, where that function is no other app's: the platform's own or the
/// database's.
pub(crate) fn pg_platform_trigger(tg: &str, n: &str) -> String {
    format!(
        "(not {} and {} and exists (select 1 from pg_proc pf join pg_namespace pn on pn.oid = pf.pronamespace where pf.oid = {tg}.tgfoid and (not {} or {} and not {})))",
        pg_whole_database(),
        on_platform_table(n),
        pg_unowned("pn.nspname"),
        owns_public(),
        another_apps("pn")
    )
}

/// [`pg_platform_trigger`] for the policy `po` (a `pg_policy` row): the project's where its
/// expressions read a table, a type or a function of an owned schema, and, where the project owns
/// `public`, where they read nothing of another app's.
pub(crate) fn pg_platform_policy(po: &str, n: &str) -> String {
    let read = |which: &str| {
        format!(
            "exists (select 1 from pg_depend pd join pg_namespace pn on pn.oid = case pd.refclassid
               when 'pg_class'::regclass::oid then (select pc.relnamespace from pg_class pc where pc.oid = pd.refobjid)
               when 'pg_proc'::regclass::oid then (select pp.pronamespace from pg_proc pp where pp.oid = pd.refobjid)
               when 'pg_type'::regclass::oid then (select pt.typnamespace from pg_type pt where pt.oid = pd.refobjid) end
             where pd.classid = 'pg_policy'::regclass and pd.objid = {po}.oid and pd.deptype = 'n' and {which})"
        )
    };
    format!(
        "(not {} and {} and ({} or {} and not {}))",
        pg_whole_database(),
        on_platform_table(n),
        read(&format!("not {}", pg_unowned("pn.nspname"))),
        owns_public(),
        read(&another_apps("pn"))
    )
}

/// Whether the running command owns `public`.
fn owns_public() -> String {
    owned().check.as_ref().is_some_and(|schemas| schemas.iter().any(|s| s == "public")).to_string()
}

/// Whether the schema `pn` (a `pg_namespace` row) is another app's: none the session owns, nor a
/// platform's own, nor the database's.
fn another_apps(pn: &str) -> String {
    let names = crate::catalog::PLATFORM_SCHEMAS.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ");
    format!("({} and {pn}.nspname <> all (array[{names}]) and {pn}.nspname not in ('pg_catalog', 'information_schema'))", pg_unowned(&format!("{pn}.nspname")))
}

/// Whether the schema `n` (a `pg_namespace` row) is one of a platform's own, on a platform's database.
fn on_platform_table(n: &str) -> String {
    let names = crate::catalog::PLATFORM_SCHEMAS.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ");
    format!("({n}.nspname = any (array[{names}]) and {})", crate::catalog::platform_names())
}

/// Runs `f` with `exclude` as what every read leaves out.
pub async fn scope<F: std::future::Future>(exclude: Exclude, f: F) -> F::Output {
    CURRENT.scope(Arc::new(exclude), f).await
}

/// What the running command leaves out: none outside a [`scope`].
pub(crate) fn current() -> Arc<Exclude> {
    CURRENT.try_with(Arc::clone).unwrap_or_default()
}

/// A condition that holds where `name`, an expression, matches one of the patterns the project's
/// list `key` holds ([`like`]), written into the query: Aurora DSQL has no session setting to carry
/// them, and the one text serves every Postgres. Where the list is empty, it never holds.
pub(crate) fn pg_named(key: &str, name: &str) -> String {
    let current = current();
    let list = current.lists().into_iter().find(|(k, _)| *k == key).map(|(_, list)| list).unwrap_or_default();
    if list.is_empty() {
        return "false".into();
    }
    let patterns: Vec<String> = list.iter().map(|p| format!("E'{}'", like(p).replace('\\', "\\\\").replace('\'', "''"))).collect();
    format!("({name} like any (array[{}]))", patterns.join(", "))
}

/// The partitions that the project's lists have every read of a Postgres session leave out without a
/// partitioned table above them, at any depth, or the other way round, each as the relation left out
/// and the one kept, as the catalog tells them ([`crate::catalog::pg_left_out_relation`]). A wipe empties a
/// partitioned table and a reset drops it, with every partition, so the lists leave out both or
/// neither. What Reylo leaves out of itself is no choice of the project's, and is not refused here.
pub(crate) fn pg_partitions_left_out_alone() -> String {
    let (part, root) = (crate::catalog::pg_left_out_relation("c", "n"), crate::catalog::pg_left_out_relation("r", "rn"));
    let listed = |n: &str, c: &str| format!("({} or {})", pg_named("tables", &format!("({n}.nspname || '.' || {c}.relname)")), pg_named("schemas", &format!("{n}.nspname")));
    let name = |n: &str, c: &str| format!("format('%I.%I', {n}.nspname, {c}.relname)");
    let (part_name, root_name) = (name("n", "c"), name("rn", "r"));
    format!(
        "select case when {part} then {part_name} else {root_name} end as part, case when {part} then {root_name} else {part_name} end as root
        from pg_class c join pg_namespace n on n.oid = c.relnamespace cross join lateral pg_partition_ancestors(c.oid) a (relid) join pg_class r on r.oid = a.relid and r.oid <> c.oid join pg_namespace rn on rn.oid = r.relnamespace
        where c.relispartition and c.relkind in ('r', 'p', 'f') and ({part} and not {root} and {} or {root} and not {part} and {})
        order by 1, 2",
        listed("n", "c"),
        listed("rn", "r")
    )
}

/// Whether the project's lists may leave out a partition, so that a session is asked for one left out
/// alone ([`pg_partitions_left_out_alone`]).
pub(crate) fn may_leave_out_partitions(exclude: &Exclude) -> bool {
    !exclude.tables.is_empty() || !exclude.schemas.is_empty()
}

/// The refusal of one left out without the other ([`pg_partitions_left_out_alone`]), from its rows.
pub(crate) fn partition_refusal(rows: &[(String, String)]) -> Option<String> {
    let (out, kept) = rows.first()?;
    Some(format!("migrate.exclude leaves out {out} and not {kept}, but a partition goes with its partitioned table: leave out both or neither"))
}

/// `pattern`, a name with `*` for any run of characters and `?` for any one, as a LIKE pattern
/// escaped with `\`.
pub(crate) fn like(pattern: &str) -> String {
    let mut out = String::new();
    for ch in pattern.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            '*' => out.push('%'),
            '?' => out.push('_'),
            _ => out.push(ch),
        }
    }
    out
}

/// Whether `name` matches `pattern` ([`like`]'s rules), case-insensitively where `fold`.
pub(crate) fn matches(pattern: &str, name: &str, fold: bool) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = if fold { (pattern.to_lowercase().chars().collect(), name.to_lowercase().chars().collect()) } else { (pattern.chars().collect(), name.chars().collect()) };
    // Classic glob matching, `*` backtracking to the last star.
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < n.len() {
        if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(s) = star {
            i = s + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// A condition that holds where `name`, an expression, matches one of `patterns`, written into the
/// query (MySQL's and SQLite's, whose LIKE matches in any case), with `!` as the escape, which no SQL
/// mode reads otherwise.
pub(crate) fn named(name: &str, patterns: &[String]) -> String {
    if patterns.is_empty() {
        return "false".into();
    }
    let escaped = |p: &str| {
        let mut out = String::new();
        for ch in p.chars() {
            match ch {
                '!' | '%' | '_' => {
                    out.push('!');
                    out.push(ch);
                }
                '*' => out.push('%'),
                '?' => out.push('_'),
                // A backslash in a quoted string is an escape under MySQL's default mode and a
                // character under NO_BACKSLASH_ESCAPES, so it is matched as any one character.
                '\\' => out.push('_'),
                _ => out.push(ch),
            }
        }
        out
    };
    let alternatives: Vec<String> = patterns.iter().map(|p| format!("{name} like {} escape '!'", crate::db::literal(&escaped(p)))).collect();
    format!("({})", alternatives.join(" or "))
}

/// The keys each dialect has objects for, and a refusal of a list it has none of.
pub fn check(exclude: &Exclude, dialect: Dialect) -> Result<(), String> {
    let has: &[&str] = match dialect {
        Dialect::Postgres => &["schemas", "tables", "triggers", "functions", "procedures", "publications", "event_triggers"],
        Dialect::Mysql => &["tables", "triggers", "functions", "procedures", "events"],
        Dialect::Sqlite => &["tables"],
        // SQL Server's reader leaves nothing out by name yet, so every list is refused there.
        Dialect::Sqlserver => &[],
    };
    for (key, list) in exclude.lists() {
        if dialect == Dialect::Sqlserver && !list.is_empty() {
            return Err(format!("migrate.exclude.{key} isn't read on SQL Server, which is in preview: list nothing under migrate.exclude for a SQL Server database"));
        }
        if dialect == Dialect::Sqlite && key == "triggers" && !list.is_empty() {
            // A migration that changes a SQLite table's columns makes it again, and the old table's
            // triggers go with it: one left out would be gone after it, unmade.
            return Err("migrate.exclude.triggers isn't read on SQLite: a migration that rebuilds a table drops its triggers, so Reylo keeps every trigger in the migrations".into());
        }
        if !list.is_empty() && !has.contains(&key) {
            let name = match dialect {
                Dialect::Postgres => "Postgres",
                Dialect::Mysql => "MySQL",
                Dialect::Sqlite => "SQLite",
                Dialect::Sqlserver => "SQL Server",
            };
            return Err(format!("migrate.exclude.{key} names {}, which {name} has none of", key.replace('_', " ")));
        }
    }
    Ok(())
}

/// A digest of the lists, which a fingerprint and a cache key carry: a list changed reads the
/// database anew. Empty where nothing is left out, so that a project with none keeps its old ones.
pub(crate) fn digest(exclude: &Exclude) -> String {
    if exclude.is_empty() {
        return String::new();
    }
    let mut h = crate::cache::Sha256::new();
    for (key, list) in exclude.lists() {
        // Each list's length, so that a name moved from one list to the next changes it.
        h.part(key.as_bytes()).part(list.len().to_string().as_bytes());
        for name in list {
            h.part(name.as_bytes());
        }
    }
    crate::cache::hex(&h.finish()[..6])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_matches_as_a_glob() {
        assert!(matches("public.flow_*", "public.flow_watermarks", false));
        assert!(matches("_vt_???_*", "_vt_hld_abc", false));
        assert!(!matches("public.flow_*", "reporting.flow_watermarks", false));
        assert!(!matches("Orders", "orders", false));
        assert!(matches("Orders", "orders", true));
        assert!(matches("*", "", false));
        assert_eq!(like("a_b%c*d?\\"), "a\\_b\\%c%d_\\\\");
    }

    #[test]
    fn a_list_a_dialect_has_no_objects_for_is_refused() {
        let exclude = Exclude { schemas: vec!["x".into()], ..Exclude::default() };
        assert!(check(&exclude, Dialect::Postgres).is_ok());
        assert_eq!(check(&exclude, Dialect::Sqlite).unwrap_err(), "migrate.exclude.schemas names schemas, which SQLite has none of");
        assert!(check(&Exclude { events: vec!["e".into()], ..Exclude::default() }, Dialect::Postgres).is_err());
        assert!(check(&Exclude { triggers: vec!["t".into()], ..Exclude::default() }, Dialect::Sqlite).is_err());
    }

    #[tokio::test]
    async fn a_list_is_written_into_the_condition_it_names() {
        assert_eq!(pg_named("schemas", "r"), "false");
        let exclude = Exclude { schemas: vec!["app_*".into(), "o'k_x".into()], ..Exclude::default() };
        let condition = scope(exclude, async { pg_named("schemas", "r") }).await;
        assert_eq!(condition, r"(r like any (array[E'app\\_%', E'o''k\\_x']))");
        assert_eq!(scope(Exclude { tables: vec!["t".into()], ..Exclude::default() }, async { pg_named("schemas", "r") }).await, "false");
    }

    #[test]
    fn a_name_in_another_list_digests_otherwise() {
        let tables = Exclude { tables: vec!["triggers".into()], ..Exclude::default() };
        let triggers = Exclude { triggers: vec!["triggers".into()], ..Exclude::default() };
        assert_ne!(digest(&tables), digest(&triggers));
        assert_eq!(digest(&Exclude::default()), "");
    }
}
