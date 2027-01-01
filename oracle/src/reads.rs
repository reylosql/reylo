//! Holds each condition the engine lists on a read of a table (`capabilities.reads`) to what listing
//! it says: the statement returns and changes the same rows whether or not the table holds the rows
//! that fail it. A run is made again with every row gone that no read of its table may read by its
//! own conditions, and once more as it was: where the two runs over the same rows agree, the one
//! between them must too. No verdict is written down anywhere.

use crate::seed::message;
use reylo_engine_core::types::{Condition, TableRead};
use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_postgres::{Client, SimpleQueryMessage};

/// How many runs of each statement in each state are made again: each is four more of them.
pub(crate) const RUNS: usize = 8;

/// How many runs the whole of this run of the oracle compared.
static COMPARED: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn compared() -> usize {
    COMPARED.load(Ordering::Relaxed)
}

/// One run of a statement to make again.
pub(crate) struct Run<'r> {
    /// The statement with its values written in it.
    pub text: &'r str,
    /// Whether it changes rows, and so is held to what every table holds after it.
    pub writes: bool,
    /// Every table of the schema.
    pub tables: &'r [Table],
    /// A parameter's value as the statement writes it.
    pub value: &'r dyn Fn(&str) -> Option<String>,
}

/// A table: as the capabilities name it, and as a FROM reads its own rows alone, none of a table's
/// that inherits from it.
pub(crate) struct Table {
    label: String,
    own: String,
}

/// Each table of the database's own schemas, a partition read as its table's: none where a collation
/// of the schema's takes two texts for one, since a plan leaves out the collation each comparison
/// runs under.
pub(crate) async fn tables(client: &Client) -> Result<Vec<Table>, String> {
    let named = "select n.nspname::text, c.relname::text, c.relkind = 'p' from pg_class c join pg_namespace n on n.oid = c.relnamespace \
        where c.relkind in ('r', 'p') and not c.relispartition and n.nspname !~ '^pg_' and n.nspname <> 'information_schema' \
          and not exists (select from pg_collation where not collisdeterministic and oid >= 16384)";
    let rows = client.query(named, &[]).await.map_err(|e| message(&e))?;
    let written = |name: String| if name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit()) { name } else { quoted(&name) };
    Ok(rows.into_iter().map(|row| {
        let label = format!("{}.{}", written(row.get(0)), written(row.get(1)));
        Table { own: if row.get(2) { label.clone() } else { format!("only {label}") }, label }
    }).collect())
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The condition of a row one of the table's reads may read: `None` where one of them lists none that
/// a row alone answers.
fn kept(reads: &[TableRead], table: &str, run: &Run<'_>) -> Option<String> {
    let each: Option<Vec<String>> = reads
        .iter()
        .filter(|read| read.table == table)
        .map(|read| {
            let asked: Vec<String> = read.conditions.iter().filter_map(|condition| asked(condition, run)).collect();
            (!asked.is_empty()).then(|| format!("({})", asked.join(" and ")))
        })
        .collect();
    each.map(|each| each.join(" or "))
}

fn asked(condition: &Condition, run: &Run<'_>) -> Option<String> {
    let (column, op) = (quoted(condition.column.as_ref()?), condition.op.as_deref()?);
    if matches!(op, "IS NULL" | "IS NOT NULL") {
        return Some(format!("{column} {op}"));
    }
    if !matches!(op, "=" | "<>" | "<" | "<=" | ">" | ">=") {
        return None;
    }
    if let Some(name) = &condition.param {
        return Some(format!("{column} {op} {}", (run.value)(name)?));
    }
    let value = condition.value.as_ref()?;
    let literal = value.starts_with(|c: char| c == '\'' || c == '-' || c.is_ascii_digit()) || matches!(value.as_str(), "true" | "false" | "now()");
    literal.then(|| format!("{column} {op} {value}"))
}

async fn rows(client: &Client, sql: &str) -> Result<Vec<String>, String> {
    let messages = client.simple_query(sql).await.map_err(|e| message(&e))?;
    let mut rows: Vec<String> = messages.iter().filter_map(|m| if let SimpleQueryMessage::Row(row) = m { Some(format!("{:?}", (0..row.len()).map(|i| row.get(i)).collect::<Vec<_>>())) } else { None }).collect();
    rows.sort();
    Ok(rows)
}

/// What a run returns, and where it writes, what each table holds after it. What it changed is
/// undone.
async fn left(client: &Client, run: &Run<'_>) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    rows(client, "SAVEPOINT left_").await?;
    let outcome = async {
        let returned = rows(client, run.text).await?;
        let mut held = Vec::new();
        for table in run.tables.iter().filter(|_| run.writes) {
            held.push(rows(client, &format!("select * from {}", table.own)).await?);
        }
        Ok((returned, held))
    }
    .await;
    rows(client, "ROLLBACK TO SAVEPOINT left_; RELEASE SAVEPOINT left_").await?;
    outcome
}

/// Why the run shows a condition listed on a read that isn't one of every row it reads, if it does.
/// Nothing is said where no row can be taken, where the run fails, as a write whose key a row taken
/// held does, where it isn't the same twice over the same rows, and of an upsert, which a row fails
/// by holding its key, whatever its condition says.
pub(crate) async fn contradiction(client: &Client, reads: &Value, run: &Run<'_>) -> Result<Option<String>, String> {
    let Ok(reads) = serde_json::from_value::<Vec<TableRead>>(reads.clone()) else { return Ok(None) };
    let text = run.text.to_ascii_lowercase();
    // Two runs of a statement that draws a value agree by chance alone.
    if text.contains("rand") || text.contains("on conflict") {
        return Ok(None);
    }
    let read = run.tables.iter().enumerate().filter(|(_, table)| reads.iter().any(|read| read.table == table.label));
    let gone: Vec<(usize, String)> = read.filter_map(|(at, table)| Some((at, format!("delete from {} where not coalesce({}, false) returning *", table.own, kept(&reads, &table.label, run)?)))).collect();
    if gone.is_empty() {
        return Ok(None);
    }
    let Ok(whole) = left(client, run).await else { return Ok(None) };
    rows(client, "SAVEPOINT gone_").await?;
    let reduced = async {
        // Only the rows go: no trigger, no check of a foreign key and no action of one.
        rows(client, "SET LOCAL session_replication_role = replica").await?;
        let mut taken = Vec::new();
        for (at, delete) in &gone {
            taken.push((*at, rows(client, delete).await?));
        }
        rows(client, "SET LOCAL session_replication_role = origin").await?;
        if taken.iter().all(|(_, rows)| rows.is_empty()) {
            return Ok(None);
        }
        let (returned, mut held) = left(client, run).await?;
        // The rows taken are ones the run neither reads nor changes.
        for (at, rows) in taken {
            if let Some(held) = held.get_mut(at) {
                held.extend(rows);
                held.sort();
            }
        }
        Ok::<_, String>(Some((returned, held)))
    }
    .await;
    rows(client, "ROLLBACK TO SAVEPOINT gone_; RELEASE SAVEPOINT gone_").await?;
    let Ok(Some(reduced)) = reduced else { return Ok(None) };
    let Ok(again) = left(client, run).await else { return Ok(None) };
    if again != whole {
        return Ok(None);
    }
    COMPARED.fetch_add(1, Ordering::Relaxed);
    let listed = || reads.iter().map(|read| format!("{} where {}", read.table, read.conditions.iter().map(|condition| condition.sql.as_str()).collect::<Vec<_>>().join(" and "))).collect::<Vec<_>>().join("; ");
    Ok(if reduced.0 != whole.0 {
        Some(format!("returns {} row(s), and {} without the rows its reads leave out ({})", whole.0.len(), reduced.0.len(), listed()))
    } else if reduced.1 != whole.1 {
        Some(format!("changes other rows without the rows its reads leave out ({})", listed()))
    } else {
        None
    })
}
