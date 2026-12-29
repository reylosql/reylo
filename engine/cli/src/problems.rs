//! What a command prints about a place in a `.sql` file, laid out and coloured as `tsc` prints an
//! error: the place and the message, a blank line, then the SQL with its line numbers and `~` under
//! the place. `reylo lint` ends with `tsc`'s count of them too.

use crate::lsp::reading::Lines;
use reylo_engine_core::types::Diagnostic;
use reylo_migrate::terminal::Stream;
use std::ops::Range;

/// One thing to say about a statement: the bytes of its text it is about, and the message.
pub(crate) struct Problem {
    pub place: Range<usize>,
    pub message: String,
    /// A warning; else an error.
    pub warning: bool,
}

/// A statement's diagnostics, which are its errors.
pub(crate) fn errors(sql: &str, diagnostics: &[Diagnostic]) -> Vec<Problem> {
    diagnostics.iter().map(|d| Problem { place: byte_offset(sql, d.start)..byte_offset(sql, d.end), message: d.message.clone(), warning: false }).collect()
}

/// The problems of a run, printed as they are found, and the other lines printed among them: a
/// blank line sets each problem apart, and the lines between two problems stand together.
pub(crate) struct Report {
    stream: Stream,
    last: Option<Printed>,
    found: Vec<Found>,
}

/// A file with problems: the line of its first, and how many of each kind it has.
struct Found {
    file: String,
    line: usize,
    errors: usize,
    warnings: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Printed {
    Problem,
    Line,
}

impl Report {
    pub fn new(stream: Stream) -> Report {
        Report { stream, last: None, found: Vec::new() }
    }

    /// Prints one line that is no problem.
    pub fn line(&mut self, text: &str) {
        if self.last == Some(Printed::Problem) {
            self.write("");
        }
        self.write(text);
        self.last = Some(Printed::Line);
    }

    /// Prints a statement's problems, in the order of their places in its text.
    pub fn problems(&mut self, file: Option<&str>, sql: &str, mut problems: Vec<Problem>) {
        let file = file.unwrap_or("<statement>");
        problems.sort_by_key(|p| p.place.start);
        for problem in &problems {
            if self.last.is_some() {
                self.write("");
            }
            for line in printed(file, sql, problem, self.stream.columns(), |style, text| self.stream.paint(style, text)) {
                self.write(&line);
            }
            self.last = Some(Printed::Problem);
        }
        if let Some(first) = problems.first() {
            let warnings = problems.iter().filter(|p| p.warning).count();
            self.found.push(Found { file: file.to_string(), line: Lines::new(sql).line(sql, first.place.start).0 + 1, errors: problems.len() - warnings, warnings });
        }
    }

    /// Whether a problem was printed.
    pub fn any(&self) -> bool {
        !self.found.is_empty()
    }

    /// Whether a problem is the last thing printed.
    pub fn ends_in_problem(&self) -> bool {
        self.last == Some(Printed::Problem)
    }

    /// Notes that something else was printed on the same terminal since the last line.
    pub fn interrupted(&mut self) {
        self.last = Some(Printed::Line);
    }

    /// Prints the run's last lines, set off from those before them by a blank one.
    pub fn end(&self, lines: &[String]) {
        if self.last.is_some() {
            self.write("");
        }
        for line in lines {
            self.write(line);
        }
    }

    /// The lines a run that found problems ends with, as `tsc` counts its errors: how many there are,
    /// and of several files, each one's beside the line of its first.
    pub fn found(&self) -> Vec<String> {
        let (errors, warnings) = self.found.iter().fold((0, 0), |(e, w), file| (e + file.errors, w + file.warnings));
        let counted = |n: usize, what: &str| (n > 0).then(|| format!("{n} {what}{}", if n == 1 { "" } else { "s" }));
        let found = [counted(errors, "error"), counted(warnings, "warning")].into_iter().flatten().collect::<Vec<_>>().join(" and ");
        let at = |found: &Found| format!("{}{}", found.file, self.stream.paint("gray", &format!(":{}", found.line)));
        match &self.found[..] {
            [] => Vec::new(),
            [file] if errors + warnings == 1 => vec![format!("Found {found} in {}", at(file))],
            [file] => vec![format!("Found {found} in the same file, starting at: {}", at(file))],
            files => {
                // A column for each kind the run found, a file's cell left empty where it has none.
                let row = |cells: [String; 2], file: String| {
                    let shown = [("Errors", errors), ("Warnings", warnings)].into_iter().zip(cells).filter(|((_, n), _)| *n > 0);
                    shown.map(|((heading, _), cell)| format!("{cell:>width$}  ", width = heading.len())).collect::<String>() + &file
                };
                let cell = |n: usize| if n > 0 { n.to_string() } else { String::new() };
                let mut out = vec![format!("Found {found} in {} files.", files.len()), String::new(), row(["Errors".into(), "Warnings".into()], "Files".into())];
                out.extend(files.iter().map(|file| row([cell(file.errors), cell(file.warnings)], at(file))));
                out
            }
        }
    }

    fn write(&self, line: &str) {
        match self.stream {
            Stream::Stdout => println!("{line}"),
            Stream::Stderr => eprintln!("{line}"),
        }
    }
}

/// The lines of one problem in `sql`. A line ends at `\n`, `\r\n` or a lone `\r`, as the language
/// server counts them, and the column counts characters. A place on five lines or more shows its
/// first two and its last two, and a line wider than `columns` is cut around the marks, which would
/// fall under other words once the terminal wrapped it.
fn printed(file: &str, sql: &str, problem: &Problem, columns: Option<usize>, paint: impl Fn(&str, &str) -> String) -> Vec<String> {
    let lines = Lines::new(sql);
    // A place that ends in blank space, as a whole file's does, is marked to its last word.
    let start = problem.place.start;
    let end = start + sql[start..problem.place.end.max(start)].trim_end().len();
    let ((first, range), (last, _)) = (lines.line(sql, start), lines.line(sql, end));
    let column = sql[range.start..start].chars().count();
    let (tone, kind) = if problem.warning { ("bright yellow", "warning") } else { ("bright red", "error") };
    let place = [paint("bright cyan", file), paint("bright yellow", &(first + 1).to_string()), paint("bright yellow", &(column + 1).to_string())].join(":");
    let mut out = vec![format!("{place} - {}{}{}", paint(tone, kind), paint("gray", ": "), problem.message), String::new()];
    let long = last - first >= 4;
    let gutter = (last + 1).to_string().len().max(if long { 3 } else { 0 });
    let room = columns.map(|columns| columns.saturating_sub(gutter + 1).max(20));
    for n in first..=last {
        if long && (first + 2..last - 1).contains(&n) {
            if n == first + 2 {
                out.push(paint("inverse", &format!("{:>gutter$}", "...")));
            }
            continue;
        }
        let range = lines.range(sql, n);
        // A tab is one space, so that the marks line up whatever the terminal's tabs are.
        let mut text: Vec<char> = sql[range.clone()].trim_end().chars().map(|c| if c == '\t' { ' ' } else { c }).collect();
        let from = if n == first { column } else { 0 };
        let to = if n < last { text.len() } else { sql[range.start..end].chars().count() };
        let mut marks = from..if start == end { from + 1 } else { to };
        // A place may be past the line's last word, as where a statement ends too soon.
        text.resize(text.len().max(marks.end), ' ');
        if let Some(room) = room.filter(|room| text.len() > *room) {
            let shown = window(text.len(), &marks, room);
            marks = marks.start - shown.start..marks.end.min(shown.end) - shown.start;
            let cut = (shown.start > 0, shown.end < text.len());
            text = text[shown].to_vec();
            if cut.0 {
                text[0] = '…';
            }
            if cut.1 {
                text[room - 1] = '…';
            }
        }
        let marked = format!("{}{}", " ".repeat(marks.start), "~".repeat(marks.len()));
        out.push(format!("{} {}", paint("inverse", &format!("{:>gutter$}", n + 1)), text.iter().collect::<String>()).trim_end().to_string());
        out.push(format!("{} {}", paint("inverse", &" ".repeat(gutter)), paint(tone, &marked)).trim_end().to_string());
    }
    out
}

/// The `room` characters shown of a line of `len`: those around its marks, with a character to
/// spare on each side for the `…` of a cut.
fn window(len: usize, marks: &Range<usize>, room: usize) -> Range<usize> {
    let beside = (room.saturating_sub(marks.len()) / 2).max(1);
    let start = marks.start.saturating_sub(beside).min(len - room);
    start..start + room
}

/// The UTF-8 byte offset of a UTF-16 offset into `text`, as a diagnostic counts its place: the
/// inverse of [`reylo_engine_core::api::utf16_offset`], clamped to the text's end.
fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if units >= utf16 {
            return byte;
        }
        units += c.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines printed of the first `marked` in `sql`, without colour.
    fn at(sql: &str, marked: &str, columns: Option<usize>) -> Vec<String> {
        let start = sql.find(marked).unwrap();
        lines(sql, start..start + marked.len(), columns)
    }

    fn lines(sql: &str, place: Range<usize>, columns: Option<usize>) -> Vec<String> {
        printed("q.sql", sql, &Problem { place, message: "here".into(), warning: false }, columns, |_, text| text.to_string())
    }

    #[test]
    fn a_problem_is_printed_at_its_line_whatever_ends_one() {
        for sql in ["select 1\nfrom t\nwhere x", "select 1\r\nfrom t\r\nwhere x", "select 1\rfrom t\rwhere x"] {
            assert_eq!(at(sql, "x", None), ["q.sql:3:7 - error: here", "", "3 where x", "        ~"], "{sql:?}");
            assert_eq!(at(sql, "from", None), ["q.sql:2:1 - error: here", "", "2 from t", "  ~~~~"], "{sql:?}");
        }
        // A place at a line's end, or of no length, is marked there.
        assert_eq!(lines("select 1\r\nx", 8..9, None), ["q.sql:1:9 - error: here", "", "1 select 1", "          ~"]);
        assert_eq!(lines("select\n", 6..6, None), ["q.sql:1:7 - error: here", "", "1 select", "        ~"]);
        assert_eq!(lines("", 0..0, None), ["q.sql:1:1 - error: here", "", "1", "  ~"]);
        // A tab is one space, on the line as in the marks.
        assert_eq!(at("select id,\n\t\tnmae,\temail", "nmae", None), ["q.sql:2:3 - error: here", "", "2   nmae, email", "    ~~~~"]);
    }

    #[test]
    fn a_place_on_several_lines_shows_its_first_two_and_its_last_two() {
        let sql = "select (\n  a\n\n  b) as c\nfrom t\n";
        assert_eq!(at(sql, "(\n  a\n\n  b)", None), ["q.sql:1:8 - error: here", "", "1 select (", "         ~", "2   a", "  ~~~", "3", "", "4   b) as c", "  ~~~~"]);
        // A whole file, to its last word.
        let sql = "a\nb\nc\nd\ne\n";
        assert_eq!(at(sql, sql, None), ["q.sql:1:1 - error: here", "", "  1 a", "    ~", "  2 b", "    ~", "...", "  4 d", "    ~", "  5 e", "    ~"]);
    }

    #[test]
    fn a_line_wider_than_the_terminal_is_cut_around_its_marks() {
        let sql = "select id, email, created_at from users where emial = 1 and created_at > 2 order by id";
        assert_eq!(at(sql, "emial", None)[2..], [format!("1 {sql}"), format!("  {}~~~~~", " ".repeat(46))]);
        assert_eq!(at(sql, "emial", Some(40))[2..], ["1 …om users where emial = 1 and created…", "                  ~~~~~"]);
        assert_eq!(at(sql, "id", Some(40))[2..], ["1 select id, email, created_at from use…", "         ~~"]);
        assert_eq!(lines(sql, sql.len()..sql.len(), Some(40))[2..], ["1 …l = 1 and created_at > 2 order by id", &format!("  {}~", " ".repeat(37))]);
        // Marks wider than the terminal fill it.
        assert_eq!(at(sql, sql, Some(40))[2..], ["1 select id, email, created_at from use…", &format!("  {}", "~".repeat(38))]);
        // No line comes out wider than the terminal, wherever the marks are.
        for start in 0..sql.len() {
            for columns in [22, 40, 80, 87] {
                let shown = lines(sql, start..(start + 7).min(sql.len()), Some(columns));
                assert!(shown[2..].iter().all(|line| line.chars().count() <= columns), "{shown:?}");
                let first = shown[2].chars().nth(shown[3].find('~').unwrap()).unwrap();
                assert_eq!(first, sql[start..].chars().next().unwrap(), "{shown:?}");
            }
        }
    }

    #[test]
    fn a_run_ends_with_a_count_of_each_kind() {
        let found = |files: &[(&str, usize, usize, usize)]| {
            let mut report = Report::new(Stream::Stdout);
            report.found = files.iter().map(|&(file, line, errors, warnings)| Found { file: file.into(), line, errors, warnings }).collect();
            report.found()
        };
        assert_eq!(found(&[("a.sql", 3, 1, 0)]), ["Found 1 error in a.sql:3"]);
        assert_eq!(found(&[("a.sql", 3, 0, 1)]), ["Found 1 warning in a.sql:3"]);
        assert_eq!(found(&[("a.sql", 3, 0, 2)]), ["Found 2 warnings in the same file, starting at: a.sql:3"]);
        assert_eq!(found(&[("a.sql", 3, 1, 0), ("b.sql", 1, 1, 0)]), ["Found 2 errors in 2 files.", "", "Errors  Files", "     1  a.sql:3", "     1  b.sql:1"]);
        assert_eq!(found(&[("a.sql", 3, 0, 12), ("b.sql", 1, 1, 0)]), ["Found 1 error and 12 warnings in 2 files.", "", "Errors  Warnings  Files", "              12  a.sql:3", "     1            b.sql:1"]);
    }
}
