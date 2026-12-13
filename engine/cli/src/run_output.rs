//! What `reylo run --format` writes of the rows a statement returns, for another program to read:
//! every row, each value as the database's own text, as JSON, JSON lines or CSV. The default, a
//! table of the first rows, is for a person, and `reylo_migrate` writes it.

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
    /// A header line of the columns' names, then a line for each row.
    Csv,
}

pub(crate) fn format_of(name: &str) -> Option<Format> {
    match name {
        "table" => Some(Format::Table),
        "json" => Some(Format::Json),
        "jsonl" => Some(Format::Jsonl),
        "csv" => Some(Format::Csv),
        _ => None,
    }
}

/// One statement's rows in a format other than the table, with no newline after them; `terminal`
/// lays JSON out over lines. Fails where two columns have one name, which a JSON object holds once.
pub(crate) fn rendered(format: Format, table: &Table, terminal: bool) -> Result<String, String> {
    if format == Format::Csv {
        let header = csv_line(table.columns.iter().map(|c| Some(c.as_str())));
        let rows = table.rows.iter().map(|row| csv_line(row.iter().map(Option::as_deref)));
        return Ok(std::iter::once(header).chain(rows).collect::<Vec<_>>().join("\n"));
    }
    if let Some((_, name)) = table.columns.iter().enumerate().find(|(i, name)| table.columns[..*i].contains(name)) {
        return Err(format!("two columns are named {name}, and a JSON object holds one. Give one an alias, or pass --format csv."));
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

/// A line of CSV: a field is quoted where it holds a comma, a quote or a line break, and where it is
/// the empty string, which tells it from null, an empty field, as Postgres's `COPY` does. No line is
/// blank, since CSV readers skip one: a null that is its line's only field is written `""` too.
fn csv_line<'a>(fields: impl Iterator<Item = Option<&'a str>>) -> String {
    let field = |value: Option<&str>| match value {
        None => String::new(),
        Some(text) if text.is_empty() || text.contains([',', '"', '\r', '\n']) => format!("\"{}\"", text.replace('"', "\"\"")),
        Some(text) => text.to_string(),
    };
    let line = fields.map(field).collect::<Vec<_>>().join(",");
    if line.is_empty() {
        "\"\"".to_string()
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(columns: &[&str], rows: &[&[Option<&str>]]) -> Table {
        let rows: Vec<Vec<Option<String>>> = rows.iter().map(|row| row.iter().map(|v| v.map(String::from)).collect()).collect();
        Table { columns: columns.iter().map(|c| c.to_string()).collect(), total: rows.len(), rows }
    }

    #[test]
    fn a_csv_field_is_quoted_only_where_it_must_be_and_null_is_not_the_empty_string() {
        let rows: &[&[Option<&str>]] = &[&[Some("a,b"), Some("say \"hi\"")], &[Some("two\nlines"), Some("")], &[None, Some(" spaced ")]];
        assert_eq!(rendered(Format::Csv, &table(&["x", "y,z"], rows), false).unwrap(), "x,\"y,z\"\n\"a,b\",\"say \"\"hi\"\"\"\n\"two\nlines\",\"\"\n, spaced ");
        assert_eq!(rendered(Format::Csv, &table(&["x"], &[]), false).unwrap(), "x");
        // A row of one column is a line a reader doesn't skip, whatever it holds.
        assert_eq!(rendered(Format::Csv, &table(&["x"], &[&[None], &[Some("")], &[Some("a")]]), false).unwrap(), "x\n\"\"\n\"\"\na");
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
            assert_eq!(rendered(format, &t, false).unwrap_err(), "two columns are named id, and a JSON object holds one. Give one an alias, or pass --format csv.");
        }
        assert_eq!(rendered(Format::Csv, &t, false).unwrap(), "id,id\n1,2");
    }
}
