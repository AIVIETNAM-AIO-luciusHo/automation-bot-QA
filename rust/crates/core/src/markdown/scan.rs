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
    Html,
    InlineComment,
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
                Event::InlineHtml(_) if text[range.clone()].starts_with("<!--") => {
                    bytes[range.start] = Region::InlineComment;
                }
                Event::Html(_) | Event::InlineHtml(_) => bytes[range].fill(Region::Html),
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

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |newline| newline + 1)
}

fn escaped(prefix: &str) -> bool {
    prefix.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

fn remove_comments(text: &mut String, source: &mut Vec<usize>, ranges: Vec<Range<usize>>) {
    let mut projected = String::with_capacity(text.len());
    let mut offsets = Vec::with_capacity(source.len());
    let mut start = 0;
    for range in ranges {
        projected.push_str(&text[start..range.start]);
        offsets.extend_from_slice(&source[start..range.start]);
        // Preserve line boundaries and the source positions of retained bytes.
        for (offset, byte) in text.as_bytes()[range.clone()].iter().enumerate() {
            if *byte == b'\n' {
                projected.push('\n');
                offsets.push(source[range.start + offset]);
            }
        }
        start = range.end;
    }
    projected.push_str(&text[start..]);
    offsets.extend_from_slice(&source[start..]);
    *text = projected;
    *source = offsets;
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
    let mut projected = text.clone();
    // A final newline distinguishes an implicit EOF from a closing fence
    // that consumes the remainder of the final source line.
    projected.push('\n');
    let mut source: Vec<_> = (0..projected.len()).collect();
    let starts: Vec<_> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let number = |at| starts.partition_point(|&start| start <= at);
    let mut bytes = vec![Region::Text; text.len()];
    let mut diagnostics = Vec::new();
    let mut cursor = 0;
    let regions = loop {
        let regions = Regions::parse(&projected);
        let mut comments = Vec::new();
        let mut removed_before_cursor = 0;
        let mut replaced_literal = false;
        while let Some(offset) = projected[cursor..].find("<!--") {
            let start = cursor + offset;
            cursor = start + 4;
            let region = regions.bytes[start];
            if matches!(
                region,
                Region::InlineCode | Region::IndentedCode | Region::FencedCode
            ) {
                continue;
            }
            let prefix = &projected[line_start(&projected, start)..start];
            let rest_of_line = projected[cursor..].split('\n').next().unwrap();
            let inline_close = rest_of_line.find("-->");
            let closes_here = inline_close.is_some();
            if escaped(prefix) || (!prefix.trim().is_empty() && !closes_here) {
                if matches!(region, Region::Html | Region::InlineComment) {
                    // A literal opener under bot rules must not turn later
                    // Markdown into a CommonMark HTML block or inline tag.
                    projected.replace_range(start..start + 1, "!");
                    replaced_literal = true;
                    break;
                }
                continue;
            }

            let close = inline_close
                .or_else(|| {
                    projected[cursor + rest_of_line.len()..]
                        .find("-->")
                        .map(|at| rest_of_line.len() + at)
                })
                .map(|at| cursor + at);
            let end = close.map_or(projected.len() - 1, |at| at + 3);
            let opening_line = Some(number(source[start]));
            if close.is_none() {
                diagnostics.push(diagnostic("UNCLOSED_COMMENT", Level::Error, opening_line));
            }
            if projected[cursor..close.unwrap_or(end)]
                .lines()
                .any(comment_task_data)
            {
                diagnostics.push(diagnostic("COMMENTED_TASK", Level::Warning, opening_line));
            }
            bytes[source[start]..source[end - 1] + 1].fill(Region::Comment);
            comments.push(start..end);
            // Pipe-led lines retain their block syntax. With whitespace on
            // both sides and no adjacent HTML, deleting a plain inline
            // comment leaves the classification of later openers intact.
            if region == Region::InlineComment
                && closes_here
                && prefix.trim_start_matches(' ').starts_with('|')
                && prefix.ends_with(' ')
                && projected.as_bytes().get(end) == Some(&b' ')
                && !prefix.contains('<')
                && !projected[cursor..end - 3].contains(['<', '>', '\'', '"', '`'])
                && !rest_of_line[end - cursor..].contains('<')
            {
                removed_before_cursor += end - start;
                cursor = end;
                continue;
            }
            // Other removals can expose Markdown on the closing line.
            cursor = start;
            break;
        }
        if comments.is_empty() && !replaced_literal {
            break regions;
        }
        if !comments.is_empty() {
            cursor -= removed_before_cursor;
            remove_comments(&mut projected, &mut source, comments);
        }
    };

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
