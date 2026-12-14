//! What `reylo run --format` writes of the rows a statement returns, for another program to read:
//! every row, each value as the database's own text, as JSON or JSON lines. The default, a table of
//! the first rows, is for a person, and `reylo_migrate` writes it.

use reylo_migrate::db::Table;
use serde_json::{Map, Value};

/// How `reylo run` writes what a statement returns.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Format {
    /// The first rows as a table, under the statement they answer.
    Table,
    /// An array of the rows, each an object, laid out as `reylo analyze` lays its JSON out
    /// ([`crate::compact_json`]).
    Json,
    /// Each row as an object on a line of its own.
    Jsonl,
}

pub(crate) fn format_of(name: &str) -> Option<Format> {
    match name {
        "table" => Some(Format::Table),
        "json" => Some(Format::Json),
        "jsonl" => Some(Format::Jsonl),
        _ => None,
    }
}

/// One statement's rows in a format other than the table, with no newline after them; `terminal`
/// lays JSON out over lines. Fails where two columns have one name, which a JSON object holds once.
pub(crate) fn rendered(format: Format, table: &Table, terminal: bool) -> Result<String, String> {
    if let Some((_, name)) = table.columns.iter().enumerate().find(|(i, name)| table.columns[..*i].contains(name)) {
        return Err(format!("two columns are named {name}, and a JSON object holds one. Give one an alias."));
    }
    let objects = table.rows.iter().map(|row| {
        Value::Object(table.columns.iter().zip(row).map(|(name, value)| (name.clone(), value.clone().map_or(Value::Null, Value::String))).collect::<Map<_, _>>())
    });
    Ok(match format {
        Format::Jsonl => objects.map(|o| o.to_string()).collect::<Vec<_>>().join("\n"),
        _ => {
            let array = Value::Array(objects.collect());
            if terminal {
                crate::compact_json::compact(&array)
            } else {
                array.to_string()
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(columns: &[&str], rows: &[&[Option<&str>]]) -> Table {
        let rows: Vec<Vec<Option<String>>> = rows.iter().map(|row| row.iter().map(|v| v.map(String::from)).collect()).collect();
        Table { columns: columns.iter().map(|c| c.to_string()).collect(), total: rows.len(), rows }
    }

    #[test]
    fn json_holds_every_value_as_its_text_and_keeps_the_columns_order() {
        let t = table(&["z", "a"], &[&[Some("1"), None], &[Some("he said \"no\"\n"), Some("")]]);
        assert_eq!(rendered(Format::Json, &t, false).unwrap(), r#"[{"z":"1","a":null},{"z":"he said \"no\"\n","a":""}]"#);
        assert_eq!(rendered(Format::Jsonl, &t, true).unwrap(), "{\"z\":\"1\",\"a\":null}\n{\"z\":\"he said \\\"no\\\"\\n\",\"a\":\"\"}");
        assert_eq!(rendered(Format::Json, &table(&["a"], &[]), true).unwrap(), "[]");
        assert_eq!(rendered(Format::Jsonl, &table(&["a"], &[]), true).unwrap(), "");
    }

    #[test]
    fn two_columns_of_one_name_are_no_json_object() {
        let t = table(&["id", "id"], &[&[Some("1"), Some("2")]]);
        for format in [Format::Json, Format::Jsonl] {
            assert_eq!(rendered(format, &t, false).unwrap_err(), "two columns are named id, and a JSON object holds one. Give one an alias.");
        }
    }
}
