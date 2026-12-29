//! Tables of lists and relative times (docs/contracts/cli-output.md,
//! "Lists" and "IDs and times").
use super::Style;
use crate::error::{CliError, Result};
use vsdeploy_domain::Timestamp;

/// One column of a list: its name (also for `--columns`), whether only
/// `wide` shows it by default, and its cell.
pub(crate) struct Column<R> {
    pub(crate) name: &'static str,
    pub(crate) wide: bool,
    pub(crate) cell: fn(&R, &Style<'_>) -> String,
}

/// A text column.
pub(crate) const fn text<R>(name: &'static str, cell: fn(&R, &Style<'_>) -> String) -> Column<R> {
    Column {
        name,
        wide: false,
        cell,
    }
}

/// A column `wide` adds.
pub(crate) const fn wide<R>(name: &'static str, cell: fn(&R, &Style<'_>) -> String) -> Column<R> {
    Column {
        name,
        wide: true,
        cell,
    }
}

/// The rows under their column names, aligned, two spaces apart. `--columns`
/// chooses columns by name in its order; otherwise `text` shows its columns
/// and `wide` all.
pub(crate) fn table<R>(rows: &[R], columns: &[Column<R>], style: &Style<'_>) -> Result<String> {
    let chosen: Vec<&Column<R>> = match style.columns {
        Some(names) => names
            .iter()
            .map(|name| {
                let mut columns = columns.iter();
                columns
                    .find(|column| spelled(column.name) == spelled(name))
                    // The command line was refused for it (`Cli::check`).
                    .ok_or_else(|| CliError::Usage(format!("no column {name}")))
            })
            .collect::<Result<_>>()?,
        None => columns
            .iter()
            .filter(|column| style.wide || !column.wide)
            .collect(),
    };
    let mut lines: Vec<Vec<String>> = vec![chosen.iter().map(|c| c.name.to_owned()).collect()];
    lines.extend(rows.iter().map(|row| {
        chosen
            .iter()
            .map(|column| (column.cell)(row, style))
            .collect()
    }));
    let widths: Vec<usize> = (0..chosen.len())
        .map(|index| {
            lines
                .iter()
                .map(|line| line[index].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let text: Vec<String> = lines
        .iter()
        .map(|line| {
            let cells: Vec<String> = line
                .iter()
                .zip(&widths)
                .map(|(cell, width)| format!("{cell:<width$}"))
                .collect();
            cells.join("  ").trim_end().to_owned()
        })
        .collect();
    Ok(text.join("\n"))
}

/// The names of the columns, as `wide` shows them.
pub(super) fn names<R>(columns: &[Column<R>]) -> Vec<&'static str> {
    columns.iter().map(|column| column.name).collect()
}

/// The first of the `asked` columns a list with the `known` ones lacks.
pub(crate) fn unknown_column<'a>(asked: &'a [String], known: &[&str]) -> Option<&'a str> {
    let has = |name: &str| known.iter().any(|known| spelled(known) == spelled(name));
    asked.iter().map(String::as_str).find(|name| !has(name))
}

/// A column name as `--columns` takes it: case and the separator of its
/// words do not matter, so `in-use`, `IN_USE` and `"IN USE"` are one.
fn spelled(name: &str) -> String {
    name.chars()
        .map(|character| match character {
            ' ' | '_' => '-',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}

/// A missing value.
pub(crate) const NONE: &str = "-";

/// A time as `text` shows it, relative to now ("5 minutes ago"); `wide` as
/// RFC 3339.
pub(crate) fn time(at: Timestamp, style: &Style<'_>) -> String {
    if style.wide {
        // Seconds are precise enough for a person; JSON keeps milliseconds.
        let mut text = at.rfc3339();
        text.replace_range(19..23, "");
        return text;
    }
    let seconds = style.now.unix_millis().saturating_sub(at.unix_millis()) / 1000;
    if seconds < 10 {
        return "just now".to_owned();
    }
    format!("{} ago", span(seconds))
}

/// A duration in whole units: "40s", "5 minutes", "2 hours", "3 days".
pub(crate) fn span(seconds: u64) -> String {
    let unit = |count: u64, name: &str| {
        if count == 1 {
            format!("1 {name}")
        } else {
            format!("{count} {name}s")
        }
    };
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => unit(seconds / 60, "minute"),
        3600..86_400 => unit(seconds / 3600, "hour"),
        _ => unit(seconds / 86_400, "day"),
    }
}

/// How long something took, from start to end, or `-` while it runs.
pub(crate) fn took(from: Timestamp, to: Option<Timestamp>) -> String {
    to.map_or_else(
        || NONE.to_owned(),
        |to| span(to.unix_millis().saturating_sub(from.unix_millis()) / 1000),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_align_and_follow_the_format_or_the_chosen_names() {
        let rows = [("a", "1"), ("bbbb", "22")];
        let columns = [
            text("NAME", |row: &(&str, &str), _| row.0.to_owned()),
            wide("SIZE", |row: &(&str, &str), _| row.1.to_owned()),
        ];
        let style = Style::new(false);
        assert_eq!(table(&rows, &columns, &style).unwrap(), "NAME\na\nbbbb");
        let all = Style::new(true);
        assert_eq!(
            table(&rows, &columns, &all).unwrap(),
            "NAME  SIZE\na     1\nbbbb  22"
        );
        assert_eq!(spelled("IN USE"), spelled("in-use"));
        assert_eq!(spelled("IN USE"), spelled("In_Use"));
        let names = ["sIzE".to_owned()];
        let chosen = style.with_columns(&names);
        assert_eq!(table(&rows, &columns, &chosen).unwrap(), "SIZE\n1\n22");
        let unknown = ["port".to_owned()];
        assert!(table(&rows, &columns, &style.with_columns(&unknown)).is_err());
    }

    #[test]
    fn times_are_relative_in_text_and_absolute_in_wide() {
        let style = Style::new(false).at(Timestamp::from_unix_millis(7_200_000));
        let at = |seconds: u64| {
            time(
                Timestamp::from_unix_millis(7_200_000 - seconds * 1000),
                &style,
            )
        };
        assert_eq!(at(3), "just now");
        assert_eq!(at(40), "40s ago");
        assert_eq!(at(60), "1 minute ago");
        assert_eq!(at(7_199), "1 hour ago");
        assert_eq!(at(7_200), "2 hours ago");
        assert_eq!(span(3 * 86_400), "3 days");
        let wide = Style::new(true);
        assert_eq!(
            time(Timestamp::from_unix_millis(0), &wide),
            "1970-01-01T00:00:00Z"
        );
        assert_eq!(took(Timestamp::from_unix_millis(0), None), "-");
    }
}
