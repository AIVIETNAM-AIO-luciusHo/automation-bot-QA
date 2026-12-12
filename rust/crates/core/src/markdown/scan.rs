use std::collections::HashMap;

use super::{comment_task_data, diagnostic, heading};
use crate::{Diagnostic, Level};

#[derive(Clone)]
pub(super) struct Line {
    pub number: usize,
    pub text: String,
    // Inline and indented code is opaque in syntax, at the same byte offsets as text.
    pub syntax: String,
}

impl Line {
    fn push(&mut self, text: &str, code: bool) {
        self.text.push_str(text);
        if code {
            self.syntax.extend(std::iter::repeat_n('\0', text.len()));
        } else {
            self.syntax.push_str(text);
        }
    }
}

// Split the original text at delimiters visible in the scanner's byte-aligned syntax.
pub(super) fn split_visible<'a>(
    text: &'a str,
    syntax: &'a str,
    delimiter: impl Fn(char) -> bool + 'a,
) -> impl Iterator<Item = &'a str> {
    let mut start = 0;
    syntax
        .match_indices(delimiter)
        .chain(std::iter::once((text.len(), "")))
        .map(move |(end, separator)| {
            let part = &text[start..end];
            start = end + separator.len();
            part
        })
}

pub(super) fn unescape_pipes(text: &str, syntax: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut start = 0;
    for (at, _) in syntax.match_indices(r"\|") {
        result.push_str(&text[start..at]);
        start = at + 1;
    }
    result.push_str(&text[start..]);
    result
}

fn indent(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    (line.len() - rest.len() < 4 && !rest.starts_with('\t')).then_some(rest)
}

fn fence(line: &str) -> Option<(u8, usize, &str)> {
    let byte = *line.as_bytes().first()?;
    let length = line.bytes().take_while(|c| *c == byte).count();
    (matches!(byte, b'`' | b'~') && length >= 3).then(|| (byte, length, &line[length..]))
}

fn opener(line: &str) -> Option<(u8, usize)> {
    let (byte, length, info) = fence(line)?;
    (byte != b'`' || !info.contains('`')).then_some((byte, length))
}

fn escaped(line: &str, at: usize) -> bool {
    line.as_bytes()[..at]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count()
        % 2
        == 1
}

fn paragraph_boundary(line: &str) -> bool {
    if line.trim().is_empty() {
        return true;
    }
    let Some(line) = indent(line) else {
        return false;
    };
    let marker = line.chars().next().unwrap_or_default();
    let underline = matches!(marker, '-' | '=')
        && line
            .trim_end_matches([' ', '\t'])
            .chars()
            .all(|c| c == marker);
    let thematic_break = matches!(marker, '-' | '*' | '_')
        && line.chars().filter(|c| *c == marker).count() >= 3
        && line.chars().all(|c| c == marker || matches!(c, ' ' | '\t'));
    let numbered_item = line.strip_prefix('1').is_some_and(|tail| {
        tail.strip_prefix(['.', ')'])
            .is_some_and(|body| body.starts_with([' ', '\t']))
    });
    underline
        || thematic_break
        || numbered_item
        || opener(line).is_some()
        || heading(line).is_some_and(|(_, has_space, _)| has_space)
        || line.starts_with('>')
        || line
            .strip_prefix(['-', '+', '*'])
            .is_some_and(|tail| tail.starts_with([' ', '\t']))
}

pub(super) fn scan(text: &str) -> (Vec<Line>, Vec<Diagnostic>) {
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let rows: Vec<_> = text
        .split_terminator([
            '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .collect();

    // Index exact-length backtick runs within each paragraph for bounded lookahead.
    // Backslashes can escape an opener, but have no special meaning inside code.
    let mut ticks: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    let mut block_ends = vec![rows.len(); rows.len()];
    let mut block_end = rows.len();
    for (row, line) in rows.iter().enumerate().rev() {
        block_ends[row] = block_end;
        if paragraph_boundary(line) {
            block_end = row;
        }
    }
    for (row, line) in rows.iter().enumerate() {
        let mut at = 0;
        while let Some(start) = line[at..].find('`') {
            at += start;
            let length = line[at..].bytes().take_while(|&b| b == b'`').count();
            ticks.entry(length).or_default().push((row, at));
            at += length;
        }
    }

    let mut lines = Vec::new();
    let mut diagnostics = Vec::new();
    let mut open_fence: Option<(u8, usize, usize)> = None;
    let mut inline_end = None;
    let mut comment: Option<(usize, bool)> = None;

    for (row, raw) in rows.into_iter().enumerate() {
        let number = row + 1;
        if let Some((byte, length, _)) = open_fence {
            if indent(raw).and_then(fence).is_some_and(|(b, n, tail)| {
                b == byte && n >= length && tail.trim_matches([' ', '\t']).is_empty()
            }) {
                open_fence = None;
            }
            continue;
        }
        let mut line = Line {
            number,
            text: String::new(),
            syntax: String::new(),
        };
        if comment.is_none() && inline_end.is_none() {
            let Some(rest) = indent(raw) else {
                line.push(raw, true);
                lines.push(line);
                continue;
            };
            if let Some((byte, length)) = opener(rest) {
                open_fence = Some((byte, length, number));
                continue;
            }
        }

        let mut at = 0;
        let mut removed_comment = false;
        let last_comment_end = raw.rfind("-->");
        while at < raw.len() || comment.is_some() {
            if let Some((start, has_task)) = &mut comment {
                removed_comment = true;
                let Some(end) = raw[at..].find("-->") else {
                    *has_task = *has_task || comment_task_data(&raw[at..]);
                    break;
                };
                if *has_task || comment_task_data(&raw[at..at + end]) {
                    diagnostics.push(diagnostic("COMMENTED_TASK", Level::Warning, Some(*start)));
                }
                comment = None;
                at += end + 3;
                let tail = &raw[at..];
                if let Some(rest) = indent(tail) {
                    let spaces = line.syntax.len() + tail.len() - rest.len();
                    if spaces < 4 && line.syntax.bytes().all(|b| b == b' ') {
                        if let Some((byte, length)) = opener(rest) {
                            open_fence = Some((byte, length, number));
                            break;
                        }
                    }
                }
            } else if let Some((end_row, end_at)) = inline_end {
                if row < end_row {
                    line.push(&raw[at..], true);
                    break;
                }
                line.push(&raw[at..end_at], true);
                at = end_at;
                inline_end = None;
            } else if raw[at..].starts_with("<!--")
                && !escaped(raw, at)
                && (line.syntax.trim().is_empty()
                    || last_comment_end.is_some_and(|end| end >= at + 4))
            {
                comment = Some((number, false));
                at += 4;
            } else if raw[at..].starts_with('`') {
                if escaped(raw, at) {
                    line.push("`", false);
                    at += 1;
                    continue;
                }
                let length = raw[at..].bytes().take_while(|&b| b == b'`').count();
                if let Some(runs) = ticks.get(&length) {
                    let next = runs.partition_point(|&pos| pos < (row, at + length));
                    if let Some(&(end_row, end_at)) = runs.get(next) {
                        // A comment may have exposed an ATX heading on this line.
                        let in_heading = indent(&line.syntax).is_some_and(|prefix| {
                            let body = prefix.trim_start_matches('#');
                            (1..=6).contains(&(prefix.len() - body.len()))
                                && body.starts_with(char::is_whitespace)
                        });
                        if end_row == row || (!in_heading && end_row < block_ends[row]) {
                            inline_end = Some((end_row, end_at + length));
                            continue;
                        }
                    }
                }
                line.push(&raw[at..at + length], false);
                at += length;
            } else {
                let end = raw[at..].find(['<', '`']).map_or(raw.len(), |n| at + n);
                let end = if end == at { at + 1 } else { end };
                line.push(&raw[at..end], false);
                at = end;
            }
        }
        if !removed_comment || !line.text.trim().is_empty() {
            lines.push(line);
        }
    }
    if let Some((_, _, start)) = open_fence {
        diagnostics.push(diagnostic("UNCLOSED_FENCE", Level::Error, Some(start)));
    }
    if let Some((start, has_task)) = comment {
        diagnostics.push(diagnostic("UNCLOSED_COMMENT", Level::Error, Some(start)));
        if has_task {
            diagnostics.push(diagnostic("COMMENTED_TASK", Level::Warning, Some(start)));
        }
    }
    (lines, diagnostics)
}
