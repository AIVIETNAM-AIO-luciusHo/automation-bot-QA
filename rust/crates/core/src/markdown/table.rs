use std::collections::HashMap;

use super::{
    collect_section, decimal, diagnostic, field, list,
    scan::{unescape_pipes, Line},
    Section,
};
use crate::{Diagnostic, Level, Task};

fn has_pipe(line: &Line) -> bool {
    line.block_syntax().is_some_and(|body| body.contains('|'))
}

fn cells(line: &Line) -> Vec<(&str, &str)> {
    let syntax = line.syntax.trim_start();
    let offset = line.syntax.len() - syntax.len();
    let mut start = offset + usize::from(syntax.starts_with('|'));
    let mut cells = Vec::new();
    let body_start = start;
    for (at, _) in line.syntax[body_start..].match_indices('|') {
        let at = at + body_start;
        if !line.syntax[..at].ends_with('\\') {
            cells.push((&line.text[start..at], &line.syntax[start..at]));
            start = at + 1;
        }
    }
    if !line.syntax[start..].trim().is_empty() || !line.syntax[..start].ends_with('|') {
        cells.push((&line.text[start..], &line.syntax[start..]));
    }
    cells
}

fn valid_id(id: &str) -> bool {
    let suffix = id.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    if suffix.len() == id.len() {
        return false;
    }
    let digits = suffix.strip_prefix('-').unwrap_or(suffix);
    !digits.is_empty() && digits.chars().all(decimal::is_decimal_digit)
}

fn separator(line: &Line) -> bool {
    let cells = cells(line);
    !cells.is_empty()
        && cells.iter().all(|(_, syntax)| {
            let cell = syntax.trim();
            let cell = cell.strip_prefix(':').unwrap_or(cell);
            let cell = cell.strip_suffix(':').unwrap_or(cell);
            !cell.is_empty() && cell.bytes().all(|b| b == b'-')
        })
}

pub(super) fn parse(
    lines: &[Line],
    source_file: &str,
    tasks: &mut Vec<(usize, Task)>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut last_task_table = false;
    for block in lines.chunk_by(|a, b| a.number + 1 == b.number && has_pipe(a) && has_pipe(b)) {
        let first = &block[0];
        if !has_pipe(first) {
            continue;
        }
        let header = cells(first);
        let mut columns = HashMap::new();
        for (index, (_, syntax)) in header.iter().enumerate() {
            if let Some(key) = field(syntax) {
                columns.entry(key).or_insert(index);
            }
        }
        let standard = block.get(1).is_some_and(separator);
        let start = Some(first.number);
        if !columns.contains_key("id") && !columns.contains_key("title") {
            if standard {
                diagnostics.push(diagnostic("NOT_TASK_TABLE", Level::Warning, start));
            } else if last_task_table && header.iter().any(|(text, _)| valid_id(text.trim())) {
                diagnostics.push(diagnostic("ORPHAN_TABLE_ROW", Level::Warning, start));
            }
            continue;
        }
        if !standard {
            diagnostics.push(diagnostic("NOT_STANDARD_TABLE", Level::Error, start));
            continue;
        }
        last_task_table = true;
        let skipped: Vec<_> = header
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                !columns
                    .iter()
                    .any(|(&key, used)| key != "status" && used == index)
            })
            .map(|(_, (text, _))| format!("{:?}", text.trim().chars().take(30).collect::<String>()))
            .collect();
        if !skipped.is_empty() {
            diagnostics.push(Diagnostic {
                code: "UNKNOWN_COLUMN".into(),
                level: Level::Warning,
                line: start,
                message: Some(format!("Bảng bỏ qua cột {}.", skipped.join(", "))),
                task_id: None,
            });
        }
        let (Some(&id_col), Some(&title_col)) = (columns.get("id"), columns.get("title")) else {
            diagnostics.push(diagnostic("MISSING_COLUMN", Level::Error, start));
            continue;
        };
        for row in &block[2..] {
            let cells = cells(row);
            let line = Some(row.number);
            if cells.len() != header.len() {
                diagnostics.push(diagnostic("ROW_MISMATCH", Level::Error, line));
                continue;
            }
            let id = cells[id_col].0.trim();
            if id.is_empty() || !valid_id(id) {
                let code = if id.is_empty() {
                    "MISSING_ID"
                } else {
                    "MALFORMED_ID"
                };
                diagnostics.push(diagnostic(code, Level::Error, line));
                continue;
            }
            let (title, syntax) = cells[title_col];
            let mut section = Section {
                id: id.to_owned(),
                title: unescape_pipes(title, syntax).trim().to_owned(),
                line: row.number,
                ..Section::default()
            };
            for (&key, &index) in &columns {
                let (text, syntax) = cells[index];
                if matches!(key, "id" | "title" | "status") {
                    continue;
                }
                let text = unescape_pipes(text, syntax);
                let syntax = unescape_pipes(syntax, syntax);
                if key == "acceptance" {
                    section.acceptance = list(&text, &syntax);
                } else {
                    section.fields.insert(key, (text, syntax));
                }
            }
            collect_section(Some(section), source_file, tasks, diagnostics);
        }
    }
}
