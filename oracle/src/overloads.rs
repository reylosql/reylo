//! Every built-in overload of the operators, functions and casts the Postgres rules read, held to
//! `oracle/overloads.txt`.
//!
//! A rule reads a built-in by its name, or a cast by its target, and says what holds of every
//! overload of it: `+` answers for every pair of non-null operands, `lower` is NULL only for a NULL
//! argument. One overload that breaks the claim makes the rule unsound for it (`path + path` is
//! NULL where a path is closed), and a new Postgres release can add one. The file lists every
//! overload whose claim has been checked; a run on a server with one it does not list fails, so a
//! new overload is read against the rules before they trust it. A line's note after `#` says how
//! the rules handle an overload the claim of its name does not hold for. `--bless` adds the server's
//! missing overloads to the file, with no note, for that reading.

use reylo_engine::engines::postgres::infer;
use std::collections::BTreeMap;
use std::fs;
use tokio_postgres::Client;

const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/overloads.txt");

/// One line per built-in overload of the names: `operator <name> (<left>, <right>)`, a prefix
/// operator's with its one operand, `function <name>(<arguments>)` and `cast <source> as <target>`.
const QUERY: &str = "SELECT 'operator ' || o.oprname::pg_catalog.text || ' (' || CASE WHEN o.oprleft OPERATOR(pg_catalog.=) 0 THEN '' \
    ELSE pg_catalog.format_type(o.oprleft, NULL) || ', ' END || pg_catalog.format_type(o.oprright, NULL) || ')' \
    FROM pg_catalog.pg_operator o WHERE o.oid OPERATOR(pg_catalog.<) 16384 AND o.oprname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($1::pg_catalog.text[]) \
    UNION SELECT 'function ' || p.proname::pg_catalog.text || '(' || pg_catalog.oidvectortypes(p.proargtypes) || ')' \
    FROM pg_catalog.pg_proc p WHERE p.oid OPERATOR(pg_catalog.<) 16384 AND p.proname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[]) \
    UNION SELECT 'cast ' || pg_catalog.format_type(c.castsource, NULL) || ' as ' || pg_catalog.format_type(c.casttarget, NULL) \
    FROM pg_catalog.pg_cast c JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) c.casttarget \
    WHERE c.oid OPERATOR(pg_catalog.<) 16384 AND t.typname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($3::pg_catalog.text[])";

/// Hold the server's overloads to the file, or with `bless` add the missing ones to it. False where
/// the server has one the file does not list.
pub async fn check(client: &Client, bless: bool) -> Result<bool, String> {
    let operators: Vec<String> = infer::postgres_operator_names().into_iter().map(String::from).collect();
    let functions: Vec<String> = infer::postgres_function_names().into_iter().map(String::from).collect();
    let casts: Vec<String> = infer::POSTGRES_CASTS.iter().map(|(name, _)| name.to_string()).collect();
    let rows = client.query(QUERY, &[&operators, &functions, &casts]).await.map_err(|e| format!("overloads: {e}"))?;
    let server: Vec<String> = rows.iter().map(|row| row.get::<_, String>(0)).collect();
    let text = fs::read_to_string(FILE).unwrap_or_default();
    let (header, mut lines) = read(&text);
    let missing: Vec<String> = server.iter().filter(|o| !lines.contains_key(*o)).cloned().collect();
    if bless {
        if !missing.is_empty() {
            for overload in &missing {
                lines.insert(overload.clone(), String::new());
            }
            let body: Vec<String> = lines.iter().map(|(overload, note)| if note.is_empty() { overload.clone() } else { format!("{overload}  # {note}") }).collect();
            fs::write(FILE, format!("{}{}\n", header, body.join("\n"))).map_err(|e| format!("overloads.txt: {e}"))?;
        }
        println!("overloads: {} on this server, {} added to oracle/overloads.txt", server.len(), missing.len());
        return Ok(true);
    }
    if missing.is_empty() {
        println!("overloads: {} on this server, every one in oracle/overloads.txt", server.len());
        return Ok(true);
    }
    println!("overloads: FAILED: {} built-in overload(s) of names the rules read are in no line of oracle/overloads.txt. Check each against what the rules claim of its name, then add it (--bless adds them):", missing.len());
    for overload in &missing {
        println!("  {overload}");
    }
    Ok(false)
}

/// The file's comment lines at its top, and each overload it lists with its note.
fn read(text: &str) -> (String, BTreeMap<String, String>) {
    let mut header = String::new();
    let mut lines = BTreeMap::new();
    for line in text.lines() {
        if line.starts_with('#') && lines.is_empty() {
            header.push_str(line);
            header.push('\n');
        } else if !line.trim().is_empty() {
            let (overload, note) = line.split_once("  # ").unwrap_or((line, ""));
            lines.insert(overload.trim_end().to_string(), note.to_string());
        }
    }
    (header, lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_its_overload_and_its_note() {
        let (header, lines) = read("# about\n\noperator + (path, path)  # NULL where a path is closed\nfunction lower(text)\n");
        assert_eq!(header, "# about\n");
        assert_eq!(lines.get("operator + (path, path)").map(String::as_str), Some("NULL where a path is closed"));
        assert_eq!(lines.get("function lower(text)").map(String::as_str), Some(""));
    }
}
