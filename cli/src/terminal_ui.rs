//! Small pieces shared by the CLI's terminal views: short IDs, aligned tables,
//! yes/no questions and numbered pickers.
use anyhow::Result;
use std::io::{BufRead, Write};

/// A choice the person backed out of. `main` prints "Cancelled." and exits
/// successfully, since nothing went wrong.
#[derive(Debug)]
pub(crate) struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// The first 8 characters of an ID, as shown in prompts and messages.
pub(crate) fn short_id(id: impl std::fmt::Display) -> String {
    let id = id.to_string();
    id.get(..8).unwrap_or(&id).to_owned()
}

/// Left-aligned columns separated by two spaces, without trailing spaces.
pub(crate) fn render_table(header: Option<&[&str]>, rows: &[Vec<String>]) -> Vec<String> {
    let header: Option<Vec<String>> =
        header.map(|header| header.iter().map(|cell| (*cell).to_owned()).collect());
    let all: Vec<&Vec<String>> = header.iter().chain(rows).collect();
    let mut widths = vec![0; all.iter().map(|row| row.len()).max().unwrap_or(0)];
    for row in &all {
        for (width, cell) in widths.iter_mut().zip(row.iter()) {
            *width = (*width).max(cell.chars().count());
        }
    }
    all.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .zip(&widths)
                .map(|(cell, width)| format!("{cell:<width$}"))
                .collect();
            cells.join("  ").trim_end().to_owned()
        })
        .collect()
}

/// Ask a yes/no question. An empty answer takes `default`; end of input
/// means no.
pub(crate) fn yes_no(
    question: &str,
    default: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<bool> {
    let choices = if default { "[Y/n]" } else { "[y/N]" };
    write!(output, "{question} {choices} ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        return Ok(false);
    }
    Ok(match answer.trim().to_ascii_lowercase().as_str() {
        "" => default,
        answer => matches!(answer, "y" | "yes"),
    })
}

/// Ask for one of `choices` by number and return its ID. Any other answer
/// cancels.
pub(crate) fn pick(
    prompt: &str,
    choices: &[(String, String)],
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<String> {
    for (index, (_, line)) in choices.iter().enumerate() {
        writeln!(output, "  {}) {line}", index + 1)?;
    }
    write!(output, "{prompt} [1-{}]: ", choices.len())?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    let choice = answer
        .trim()
        .parse::<usize>()
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| choices.get(index))
        .ok_or(Cancelled)?;
    Ok(choice.0.clone())
}

/// Ask for a choice in a terminal, reading stdin and writing to stderr.
pub(crate) fn pick_in_terminal(prompt: &str, choices: &[(String, String)]) -> Result<String> {
    pick(
        prompt,
        choices,
        &mut std::io::stdin().lock(),
        &mut std::io::stderr(),
    )
}

/// Ask a yes/no question in a terminal, reading stdin and writing to stderr.
pub(crate) fn yes_no_in_terminal(question: &str, default: bool) -> Result<bool> {
    yes_no(
        question,
        default,
        &mut std::io::stdin().lock(),
        &mut std::io::stderr(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_align_columns_without_trailing_space() {
        let rows = vec![
            vec!["1a2b3c4d".to_owned(), "running".to_owned(), String::new()],
            vec!["5e6f".to_owned(), "ended".to_owned(), "Pi".to_owned()],
        ];
        assert_eq!(
            render_table(Some(&["ID", "STATE", "NOTES"]), &rows),
            [
                "ID        STATE    NOTES",
                "1a2b3c4d  running",
                "5e6f      ended    Pi"
            ]
        );
        assert_eq!(render_table(None, &rows[1..]), ["5e6f  ended  Pi"]);
    }

    #[test]
    fn yes_no_uses_the_default_for_an_empty_answer() {
        for (answer, default, expected) in [
            ("\n", true, true),
            ("\n", false, false),
            ("y\n", false, true),
            ("YES\n", false, true),
            ("n\n", true, false),
            ("", true, false),
        ] {
            let mut output = Vec::new();
            let result = yes_no("Go?", default, &mut answer.as_bytes(), &mut output);
            assert_eq!(result.unwrap(), expected, "{answer:?} {default}");
            let prompt = if default { "Go? [Y/n] " } else { "Go? [y/N] " };
            assert_eq!(String::from_utf8(output).unwrap(), prompt);
        }
    }

    #[test]
    fn picker_returns_the_numbered_choice_or_cancels() {
        let choices = vec![
            ("a".to_owned(), "aaaaaaaa  Pi".to_owned()),
            ("b".to_owned(), "bbbbbbbb".to_owned()),
        ];
        let mut output = Vec::new();
        assert_eq!(
            pick("Choose", &choices, &mut "2\n".as_bytes(), &mut output).unwrap(),
            "b"
        );
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "  1) aaaaaaaa  Pi\n  2) bbbbbbbb\nChoose [1-2]: "
        );
        for answer in ["", "0", "3", "x\n"] {
            let error = pick("Choose", &choices, &mut answer.as_bytes(), &mut Vec::new());
            assert!(error.unwrap_err().is::<Cancelled>(), "{answer:?}");
        }
    }

    #[test]
    fn short_ids_keep_eight_characters() {
        assert_eq!(short_id("1a2b3c4d-1111"), "1a2b3c4d");
        assert_eq!(short_id("1a2b"), "1a2b");
    }
}
