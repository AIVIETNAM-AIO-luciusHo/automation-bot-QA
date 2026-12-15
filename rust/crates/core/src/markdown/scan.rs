use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};

use super::{comment_task_data, diagnostic};
use crate::{Diagnostic, Level};

#[derive(Clone)]
pub(super) struct Line {
    pub number: usize,
    pub text: String,
    // Inline and indented code is opaque in syntax, at the same byte offsets as text.
    pub syntax: String,
}

impl Line {
    pub fn block_syntax(&self) -> Option<&str> {
        let body = self.syntax.trim_start_matches(' ');
        // A paragraph continuation can retain indentation even though it is
        // not a code block. Bot headings and tables still start at block indent.
        (self.syntax.len() - body.len() < 4 && !body.starts_with('\t')).then_some(body)
    }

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

#[derive(Clone, Copy, PartialEq)]
enum Region {
    Text,
    InlineCode,
    IndentedCode,
    FencedCode,
    Comment,
}

struct Regions {
    bytes: Vec<Region>,
    unclosed_fences: Vec<usize>,
}

impl Regions {
    fn parse(text: &str) -> Self {
        let mut bytes = vec![Region::Text; text.len()];
        let mut unclosed_fences = Vec::new();
        let mut fenced = None;

        // GFM would split a row at pipes before parsing inline code. Bot tables
        // split at visible pipes after code spans have been identified.
        for (event, range) in Parser::new(text).into_offset_iter() {
            match event {
                Event::Code(_) => bytes[range].fill(Region::InlineCode),
                Event::Start(Tag::CodeBlock(CodeBlockKind::Indented)) => {
                    bytes[line_start(text, range.start)..range.end].fill(Region::IndentedCode);
                }
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => {
                    bytes[line_start(text, range.start)..range.end].fill(Region::FencedCode);
                    let opening_end =
                        range.start + text[range.start..].find('\n').unwrap_or(range.len());
                    fenced = Some((range.start, opening_end + 1));
                }
                Event::Text(_) if fenced.is_some() => {
                    if let Some((_, content_end)) = &mut fenced {
                        *content_end = range.end;
                    }
                }
                Event::End(TagEnd::CodeBlock) => {
                    // The closing delimiter belongs to the block range but
                    // emits no Text event. A fence may also end with its
                    // list or blockquote, before the document ends.
                    if let Some((start, content_end)) = fenced.take() {
                        let explicit_close =
                            range.end > content_end && text.as_bytes()[range.end - 1] != b'\n';
                        if !explicit_close && text[range.end..].trim().is_empty() {
                            unclosed_fences.push(start);
                        }
                    }
                }
                _ => {}
            }
        }
        Self {
            bytes,
            unclosed_fences,
        }
    }
}

pub(crate) fn code_mask(text: &str) -> Vec<bool> {
    Regions::parse(text)
        .bytes
        .into_iter()
        .map(|region| {
            matches!(
                region,
                Region::InlineCode | Region::IndentedCode | Region::FencedCode
            )
        })
        .collect()
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |newline| newline + 1)
}

fn escaped(prefix: &str) -> bool {
    prefix.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

fn code_ranges(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    Parser::new(text)
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Code(_) | Event::Start(Tag::CodeBlock(_)) => Some(range),
            _ => None,
        })
}

fn fence_marker(line: &str) -> Option<(u8, usize, &str)> {
    let body = line.trim_start_matches(' ');
    if line.len() - body.len() >= 4 {
        return None;
    }
    let marker = *body.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let count = body.bytes().take_while(|&byte| byte == marker).count();
    (count >= 3).then(|| (marker, count, &body[count..]))
}

pub(super) fn scan(text: &str) -> (Vec<Line>, Vec<Diagnostic>) {
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n")
        .replace(
            [
                '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
            ],
            "\n",
        );
    let starts: Vec<_> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let number = |at| starts.partition_point(|&start| start <= at);
    let mut bytes = vec![Region::Text; text.len()];
    let mut diagnostics = Vec::new();
    let mut projected = String::with_capacity(text.len() + 1);
    let mut source = Vec::with_capacity(text.len() + 1);
    let mut codes = code_ranges(&text).peekable();
    let mut closes = text.match_indices("-->").map(|(at, _)| at).peekable();
    let mut covered = 0;
    let mut exposed_fence = None;
    let mut fence_end = 0;

    for (row, line) in text.split_inclusive('\n').enumerate() {
        let start = starts[row];
        let line_end = start + line.len();
        let output_start = projected.len();
        if let Some((marker, count)) = exposed_fence {
            if fence_marker(line).is_some_and(|(byte, len, tail)| {
                byte == marker && len >= count && tail.trim_matches([' ', '\t', '\n']).is_empty()
            }) {
                exposed_fence = None;
                fence_end = line_end;
            }
            projected.push_str(line);
            source.extend(start..line_end);
            continue;
        }
        let mut cursor = start.max(covered.min(line_end));
        let mut changed = cursor != start;
        let mut has_text = false;
        for (offset, _) in line.match_indices("<!--") {
            let at = start + offset;
            if at < cursor {
                continue;
            }
            let prefix = &text[cursor..at];
            projected.push_str(prefix);
            source.extend(cursor..at);
            cursor = at;
            has_text |= !prefix.trim().is_empty();

            while codes.peek().is_some_and(|range| range.end <= at) {
                codes.next();
            }
            let original_code = codes.peek().is_some_and(|range| {
                range.contains(&at)
                    && range.start >= fence_end
                    && bytes[range.start] != Region::Comment
            });
            let visible = &projected[output_start..];
            let in_code = if changed && (visible.contains('`') || fence_marker(visible).is_some()) {
                // Only the line joined by a removal can expose a new opener.
                let local = format!("{visible}{}", &text[at..line_end]);
                code_ranges(&local).any(|range| range.contains(&visible.len()))
                    || (original_code && codes.peek().unwrap().start < start)
            } else {
                original_code
            };
            if in_code {
                continue;
            }
            while closes.peek().is_some_and(|&close| close < at + 4) {
                closes.next();
            }
            let close = closes.peek().copied();
            if escaped(visible) || (has_text && close.is_none_or(|close| close >= line_end)) {
                // Keep literal openers from changing the projected Markdown's HTML blocks.
                projected.push('!');
                source.push(at);
                cursor += 1;
                changed = true;
                continue;
            }

            let end = close.map_or(text.len(), |at| at + 3);
            let opening_line = Some(row + 1);
            if close.is_none() {
                diagnostics.push(diagnostic("UNCLOSED_COMMENT", Level::Error, opening_line));
            }
            if text[at + 4..close.unwrap_or(end)]
                .lines()
                .any(comment_task_data)
            {
                diagnostics.push(diagnostic("COMMENTED_TASK", Level::Warning, opening_line));
            }
            bytes[at..end].fill(Region::Comment);
            covered = end;
            cursor = end.min(line_end);
            changed = true;
        }
        projected.push_str(&text[cursor..line_end]);
        source.extend(cursor..line_end);
        if cursor == line_end && line.ends_with('\n') {
            projected.push('\n');
            source.push(line_end - 1);
        }

        if changed {
            let visible = projected[output_start..].trim_end_matches('\n');
            if let Some((marker, count, tail)) = fence_marker(visible) {
                if marker != b'`' || !tail.contains('`') {
                    exposed_fence = Some((marker, count));
                }
            }
        }
    }
    // A final newline distinguishes an implicit EOF from a closing fence.
    projected.push('\n');
    source.push(text.len());
    let regions = Regions::parse(&projected);

    for start in regions.unclosed_fences {
        diagnostics.push(diagnostic(
            "UNCLOSED_FENCE",
            Level::Error,
            Some(number(source[start])),
        ));
    }
    for (at, region) in source
        .into_iter()
        .zip(regions.bytes)
        .take_while(|(at, _)| *at < text.len())
    {
        if bytes[at] != Region::Comment {
            bytes[at] = region;
        }
    }

    let mut lines = Vec::new();
    for (row, raw) in text.split_terminator('\n').enumerate() {
        let start = starts[row];
        let mask = &bytes[start..start + raw.len()];
        if mask.contains(&Region::FencedCode)
            || (raw.is_empty() && bytes.get(start) == Some(&Region::FencedCode))
        {
            continue;
        }
        let mut line = Line {
            number: row + 1,
            text: String::new(),
            syntax: String::new(),
        };
        for (at, ch) in raw.char_indices() {
            let region = mask[at];
            if region != Region::Comment {
                line.push(
                    &raw[at..at + ch.len_utf8()],
                    matches!(region, Region::InlineCode | Region::IndentedCode),
                );
            }
        }
        let touched_comment = mask.contains(&Region::Comment)
            || bytes.get(start + raw.len()) == Some(&Region::Comment);
        if !touched_comment || !line.text.trim().is_empty() {
            lines.push(line);
        }
    }
    (lines, diagnostics)
}
